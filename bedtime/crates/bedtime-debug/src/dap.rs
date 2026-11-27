//! The Debug Adapter Protocol, as a client: JSON messages over a debug
//! adapter's stdin and stdout, each after a `Content-Length` header, as a
//! language server's are. `Decoder` takes bytes as they come and gives back
//! whole messages; `encode` frames one.
//!
//! The adapter bEd runs is lldb-dap (`lldb`), for Rust and other native
//! programs.
pub mod lldb;

use serde_json::Value;

/// A message, framed.
pub fn encode(message: &Value) -> Vec<u8> {
    let body = message.to_string();
    let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Messages from a stream of bytes, however they're split.
#[derive(Default)]
pub struct Decoder {
    buffer: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next whole message, if one has come: `Err` for one that isn't
    /// JSON (it's dropped, and reading goes on after it).
    pub fn next(&mut self) -> Option<Result<Value, String>> {
        let end = self.buffer.windows(4).position(|window| window == b"\r\n\r\n")?;
        let header = String::from_utf8_lossy(&self.buffer[..end]).into_owned();
        let length = header.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        });
        let Some(length) = length else {
            // A header without a length: skip it.
            self.buffer.drain(..end + 4);
            return Some(Err(format!("A message without a length: {header}")));
        };
        let start = end + 4;
        if self.buffer.len() < start + length {
            return None;
        }
        let body: Vec<u8> = self.buffer.drain(..start + length).skip(start).collect();
        Some(serde_json::from_slice(&body).map_err(|error| error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_message_is_its_length_then_its_json() {
        let bytes = encode(&json!({"seq": 1}));
        assert_eq!(bytes, b"Content-Length: 9\r\n\r\n{\"seq\":1}");
    }

    #[test]
    fn messages_come_back_however_the_bytes_are_split() {
        let mut stream = encode(&json!({"type": "event", "event": "initialized"}));
        stream.extend(encode(&json!({"type": "response", "success": true, "body": {"text": "é"}})));
        let mut decoder = Decoder::default();
        let mut messages = Vec::new();
        for chunk in stream.chunks(5) {
            decoder.push(chunk);
            while let Some(message) = decoder.next() {
                messages.push(message.unwrap());
            }
        }
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["event"], "initialized");
        assert_eq!(messages[1]["body"]["text"], "é");
    }

    #[test]
    fn headers_are_read_in_any_case_and_order() {
        let mut decoder = Decoder::default();
        decoder.push(b"Content-Type: application/json\r\ncontent-length: 2\r\n\r\n{}");
        assert_eq!(decoder.next().unwrap().unwrap(), json!({}));
        assert!(decoder.next().is_none());
    }
}
