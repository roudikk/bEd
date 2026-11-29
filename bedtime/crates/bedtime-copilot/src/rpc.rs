//! JSON-RPC 2.0 over a child's stdio, framed as language servers frame it
//! (`Content-Length`, a blank line, the JSON). Two small threads do the
//! blocking: one reads and hands each message over a channel, one writes
//! what's queued, so the app never waits on the server. A third keeps the
//! end of its stderr, for saying why it stopped.
//!
//! bedtime-code has its own transport for language servers, but it's
//! private to the server backend there (and shaped around its launch
//! policy: rust-analyzer's paths, kotlin-lsp's heap); Copilot needs only a
//! connection, so this is one, small enough to read in a sitting.
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
};

/// The largest message either side may send.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// How much of the server's stderr is kept.
const STDERR_KEPT: usize = 16 * 1024;

/// What the server sent.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// The answer to one of our requests.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// The server asks something of us: it waits for `respond`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    /// The connection ended: the server exited, or sent something that
    /// isn't JSON-RPC.
    Closed(String),
}

/// An error answer.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

/// The code a cancelled request is answered with.
pub const REQUEST_CANCELLED: i64 = -32800;

/// `value` framed for the wire.
/// `BED_COPILOT_TRACE=1`: each message to (`->`) and from (`<-`) the
/// server on stderr, with the time since the first, cut to 300 characters.
fn trace(way: &str, value: Value) -> Value {
    static ON: std::sync::OnceLock<Option<std::time::Instant>> = std::sync::OnceLock::new();
    if let Some(start) = ON.get_or_init(|| std::env::var_os("BED_COPILOT_TRACE").map(|_| std::time::Instant::now())) {
        let text = value.to_string();
        let cut: String = text.chars().take(300).collect();
        eprintln!("copilot {:>9.3}s {way} {} {cut}", start.elapsed().as_secs_f64(), text.len());
    }
    value
}

pub fn encode(value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(value).expect("JSON values serialize");
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(&body);
    frame
}

/// Read one framed message; `None` at the end of the stream.
pub fn read_frame(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            // Stray blank lines between frames.
            continue;
        }
        if let Some((key, value)) = header.split_once(':')
            && key.trim().eq_ignore_ascii_case("Content-Length")
        {
            let n: usize = value
                .trim()
                .parse()
                .map_err(|_| invalid("a Content-Length that isn't a number"))?;
            if n > MAX_FRAME {
                return Err(invalid("a message over 16 MiB"));
            }
            length = Some(n);
        }
    }
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| invalid(&format!("a message that isn't JSON: {e}")))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("The server sent {what}"))
}

/// What a message is: a response (to a numeric id of ours), a request, or a
/// notification. Nothing for what's none of those.
pub fn classify(value: Value) -> Option<Incoming> {
    let method = value.get("method").and_then(Value::as_str).map(str::to_owned);
    let id = value.get("id").cloned().filter(|id| !id.is_null());
    match (method, id) {
        (Some(method), Some(id)) => Some(Incoming::Request {
            id,
            method,
            params: value.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(method), None) => Some(Incoming::Notification {
            method,
            params: value.get("params").cloned().unwrap_or(Value::Null),
        }),
        (None, Some(id)) => {
            let id = id.as_u64()?;
            let result = match value.get("error") {
                Some(error) => Err(RpcError {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("The server failed")
                        .to_owned(),
                }),
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

/// A connection to a server: requests and notifications out, what it sends
/// in. Dropping it ends the server.
pub struct Connection {
    out: mpsc::Sender<Vec<u8>>,
    incoming: Mutex<mpsc::Receiver<Incoming>>,
    next_id: u64,
    child: Option<Child>,
    stderr: Arc<Mutex<VecDeque<u8>>>,
}

impl Connection {
    /// Talk over `reader` and `writer` (a server in a test, say). `wake` is
    /// called whenever something arrives, so the app updates for it.
    pub fn over(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (out, frames) = mpsc::channel::<Vec<u8>>();
        let (sender, incoming) = mpsc::channel();
        std::thread::Builder::new()
            .name("copilot-write".into())
            .spawn(move || {
                let mut writer = writer;
                for frame in frames {
                    if writer.write_all(&frame).and_then(|()| writer.flush()).is_err() {
                        break;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("copilot-read".into())
            .spawn(move || {
                let mut reader = BufReader::with_capacity(64 * 1024, reader);
                loop {
                    let message = match read_frame(&mut reader) {
                        Ok(Some(value)) => match classify(trace("<-", value)) {
                            Some(message) => message,
                            None => continue,
                        },
                        Ok(None) => Incoming::Closed("The server exited".into()),
                        Err(error) => Incoming::Closed(error.to_string()),
                    };
                    let closed = matches!(message, Incoming::Closed(_));
                    if sender.send(message).is_err() {
                        break;
                    }
                    wake();
                    if closed {
                        break;
                    }
                }
            })?;
        Ok(Self {
            out,
            incoming: Mutex::new(incoming),
            next_id: 1,
            child: None,
            stderr: Arc::default(),
        })
    }

    /// Start `command` and talk over its stdio.
    pub fn spawn(mut command: Command, wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window flashing up for it.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let program = command.get_program().to_string_lossy().into_owned();
        let mut child = command
            .spawn()
            .map_err(|error| format!("{program} couldn't start: {error}"))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            return Err(format!("{program} has no stdio"));
        };
        let mut connection = Self::over(stdout, stdin, wake).map_err(|e| e.to_string())?;
        let kept = connection.stderr.clone();
        let _ = std::thread::Builder::new()
            .name("copilot-stderr".into())
            .spawn(move || {
                let mut stderr = stderr;
                let mut bytes = [0; 4096];
                while let Ok(n) = stderr.read(&mut bytes) {
                    if n == 0 {
                        break;
                    }
                    let mut kept = kept.lock().unwrap();
                    kept.extend(&bytes[..n]);
                    while kept.len() > STDERR_KEPT {
                        kept.pop_front();
                    }
                }
            });
        connection.child = Some(child);
        Ok(connection)
    }

    fn send(&self, message: &Value) {
        let message = trace("->", message.clone());
        // A closed server says so through `Closed`.
        let _ = self.out.send(encode(&message));
    }

    /// Ask `method`; the answer comes as a `Response` with the id returned.
    pub fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Answer the server's request `id`.
    pub fn respond(&mut self, id: Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    /// Tell the server we no longer want the answer to `id`.
    pub fn cancel(&mut self, id: u64) {
        self.notify("$/cancelRequest", json!({ "id": id }));
    }

    /// The next message the server sent, if there is one.
    pub fn try_recv(&self) -> Option<Incoming> {
        match self.incoming.lock().unwrap().try_recv() {
            Ok(message) => Some(message),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Incoming::Closed("The connection closed".into()))
            }
        }
    }

    /// The last lines the server wrote to stderr.
    pub fn stderr_tail(&self, lines: usize) -> String {
        let bytes: Vec<u8> = self.stderr.lock().unwrap().iter().copied().collect();
        let text = String::from_utf8_lossy(&bytes);
        let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // Politely, then not: a server that's stopped answering
            // shouldn't outlive us.
            let _ = self.out.send(encode(&json!({"jsonrpc": "2.0", "method": "exit"})));
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_split_anywhere() {
        let message = json!({"jsonrpc": "2.0", "id": 3, "method": "x", "params": {"text": "héllo"}});
        let frame = encode(&message);
        assert!(frame.starts_with(b"Content-Length: "));
        let mut reader = BufReader::new(&frame[..]);
        assert_eq!(read_frame(&mut reader).unwrap(), Some(message));
        assert_eq!(read_frame(&mut reader).unwrap(), None, "then the end");
        let mut bad = BufReader::new(&b"Content-Length: lots\r\n\r\n{}"[..]);
        assert!(read_frame(&mut bad).is_err());
    }

    #[test]
    fn messages_are_responses_requests_or_notifications() {
        assert_eq!(
            classify(json!({"jsonrpc": "2.0", "id": 7, "result": {"a": 1}})),
            Some(Incoming::Response {
                id: 7,
                result: Ok(json!({"a": 1}))
            })
        );
        assert_eq!(
            classify(json!({"jsonrpc": "2.0", "id": 8, "error": {"code": -32800, "message": "cancelled"}})),
            Some(Incoming::Response {
                id: 8,
                result: Err(RpcError {
                    code: REQUEST_CANCELLED,
                    message: "cancelled".into()
                })
            })
        );
        assert!(matches!(
            classify(json!({"jsonrpc": "2.0", "id": "a", "method": "workspace/configuration", "params": {}})),
            Some(Incoming::Request { method, .. }) if method == "workspace/configuration"
        ));
        assert!(matches!(
            classify(json!({"jsonrpc": "2.0", "method": "didChangeStatus", "params": {"kind": "Normal"}})),
            Some(Incoming::Notification { method, .. }) if method == "didChangeStatus"
        ));
        assert_eq!(classify(json!({"jsonrpc": "2.0"})), None);
    }

    #[test]
    fn a_connection_sends_requests_and_receives_answers() {
        let (server_reads, client_writes) = std::io::pipe().unwrap();
        let (client_reads, mut server_writes) = std::io::pipe().unwrap();
        let mut connection = Connection::over(client_reads, client_writes, || {}).unwrap();
        let id = connection.request("initialize", json!({}));
        let mut reader = BufReader::new(server_reads);
        let asked = read_frame(&mut reader).unwrap().unwrap();
        assert_eq!(asked["method"], "initialize");
        assert_eq!(asked["id"], id);
        server_writes
            .write_all(&encode(&json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}})))
            .unwrap();
        drop(server_writes);
        let mut got = Vec::new();
        for _ in 0..200 {
            if let Some(message) = connection.try_recv() {
                let closed = matches!(message, Incoming::Closed(_));
                got.push(message);
                if closed {
                    break;
                }
            } else {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert_eq!(
            got[0],
            Incoming::Response {
                id,
                result: Ok(json!({"ok": true}))
            }
        );
        assert!(matches!(got.last(), Some(Incoming::Closed(_))));
    }
}
