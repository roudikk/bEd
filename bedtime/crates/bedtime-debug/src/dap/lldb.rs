//! Debugging a native program (Rust's) with lldb-dap: built first (a
//! `Prepare` step, Cargo's), then launched under the adapter, which is told
//! the breakpoints and asked for threads, frames and variables when the
//! program stops.
//!
//! lldb-dap is looked for at the setting's path, on `PATH`, then where LLVM
//! installs it. LLVM's Windows build loads Python (3.11 for LLVM 18 to 22)
//! and won't start without it; when that Python isn't on `PATH`, the one
//! Android Studio's NDK support ships with lldb is used.
//!
//! Where lldb-dap itself can't run (LLVM 22's crashes on start on Windows,
//! handing a C `FILE` from one C runtime to another), lldb does: bEd's own
//! adapter (`lldb_adapter.py`, the part of the protocol bEd speaks) runs in
//! lldb's Python and serves over a socket bEd listens on. lldb-dap is tried
//! first, once per run of the app.
use super::{Decoder, encode};
use crate::session::{
    BreakpointSet, Command, Event, Frame, Input, LineBreakpoint, Link, Output, Thread, Variable,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    path::{Path, PathBuf},
    net::TcpListener,
    process::{Child, Stdio},
    sync::mpsc::{Receiver, Sender, channel},
    time::Duration,
};

/// A debug adapter, and what it needs to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub program: PathBuf,
    /// Its arguments; `{port}` is the port bEd listens on, for one that
    /// connects (`connects`).
    pub args: Vec<String>,
    /// Set for it: `PATH` with its Python's folder, `PYTHONHOME`.
    pub env: Vec<(String, String)>,
    /// It connects to bEd (on `{port}`) rather than speaking over its stdin
    /// and stdout.
    pub connects: bool,
}

/// bEd's adapter, run in lldb's Python.
const ADAPTER_SCRIPT: &str = include_str!("lldb_adapter.py");

/// lldb-dap's file name here.
fn adapter_name() -> &'static str {
    if cfg!(windows) { "lldb-dap.exe" } else { "lldb-dap" }
}

/// Where lldb-dap is: `configured` (a setting) if it's there, else on
/// `path` (the `PATH` variable), else LLVM's install folder.
pub fn find_adapter(configured: Option<&Path>, path: Option<&str>) -> Option<PathBuf> {
    if let Some(configured) = configured.filter(|file| file.is_file()) {
        return Some(configured.to_owned());
    }
    let on_path = path.into_iter().flat_map(std::env::split_paths).map(|folder| folder.join(adapter_name()));
    let installed: Vec<PathBuf> = if cfg!(windows) {
        ["ProgramFiles", "ProgramW6432"]
            .iter()
            .filter_map(|var| std::env::var_os(var))
            .map(|folder| PathBuf::from(folder).join("LLVM").join("bin").join(adapter_name()))
            .chain([PathBuf::from(r"C:\Program Files\LLVM\bin").join(adapter_name())])
            .collect()
    } else {
        ["/opt/homebrew/opt/llvm/bin", "/usr/local/opt/llvm/bin", "/usr/bin", "/usr/local/bin"]
            .iter()
            .map(|folder| Path::new(folder).join(adapter_name()))
            .collect()
    };
    on_path.chain(installed).find(|file| file.is_file())
}

/// The Python DLL lldb's library was built against (`python311.dll`), read
/// from the library itself.
pub fn python_dll(library: &[u8]) -> Option<String> {
    let needle = b"python3";
    library.windows(needle.len()).enumerate().find_map(|(at, window)| {
        if !window.eq_ignore_ascii_case(needle) {
            return None;
        }
        let rest = &library[at + needle.len()..];
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || rest.len() < digits + 4 || !rest[digits..digits + 4].eq_ignore_ascii_case(b".dll") {
            return None;
        }
        let name = &library[at..at + needle.len() + digits + 4];
        Some(String::from_utf8_lossy(name).to_lowercase())
    })
}

/// What lldb-dap at `program` needs set to start: on Windows, a folder with
/// its Python DLL on `PATH` (and that Python's home) when `PATH` has none.
pub fn adapter(program: PathBuf) -> Adapter {
    let mut env = Vec::new();
    if cfg!(windows)
        && let Some(folder) = program.parent()
        && let Ok(library) = std::fs::read(folder.join("liblldb.dll"))
        && let Some(dll) = python_dll(&library)
    {
        let path = std::env::var("PATH").unwrap_or_default();
        let on_path = std::env::split_paths(&path).any(|folder| folder.join(&dll).is_file())
            || folder.join(&dll).is_file();
        if !on_path && let Some((bin, home)) = python_beside_lldb(&dll) {
            env.push(("PATH".to_owned(), format!("{};{path}", bin.display())));
            env.push(("PYTHONHOME".to_owned(), home.display().to_string()));
        }
    }
    Adapter {
        program,
        args: Vec::new(),
        env,
        connects: false,
    }
}

/// Whether lldb-dap at `adapter` answers an `initialize` (asked once per
/// run of the app for each).
pub fn answers(adapter: &Adapter) -> bool {
    use std::sync::{Mutex, OnceLock};
    static KNOWN: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Default::default);
    if let Some(answer) = known.lock().ok().and_then(|known| known.get(&adapter.program).copied()) {
        return answer;
    }
    let answer = (|| {
        let mut command = std::process::Command::new(&adapter.program);
        bedtime_host::hide_console(&mut command);
        let mut child = command
            .envs(adapter.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let message = json!({"seq": 1, "type": "request", "command": "initialize",
            "arguments": {"adapterID": "lldb-dap", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path"}});
        child.stdin.as_mut()?.write_all(&encode(&message)).ok()?;
        let mut stdout = child.stdout.take()?;
        let (sender, received) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 64];
            let _ = sender.send(stdout.read(&mut buffer).is_ok_and(|read| read > 0));
        });
        let answered = received.recv_timeout(Duration::from_secs(10)).unwrap_or(false);
        let _ = child.kill();
        let _ = child.wait();
        Some(answered)
    })()
    .unwrap_or(false);
    if let Ok(mut known) = known.lock() {
        known.insert(adapter.program.clone(), answer);
    }
    answer
}

/// lldb running bEd's adapter: the lldb beside lldb-dap `adapter`, its
/// script written to `cache`.
pub fn lldb_with_script(adapter: &Adapter, cache: &Path) -> Result<Adapter, String> {
    let name = if cfg!(windows) { "lldb.exe" } else { "lldb" };
    let lldb = adapter
        .program
        .parent()
        .map(|folder| folder.join(name))
        .filter(|lldb| lldb.is_file())
        .ok_or("lldb-dap doesn't start here, and there's no lldb beside it")?;
    std::fs::create_dir_all(cache).map_err(|error| format!("{}: {error}", cache.display()))?;
    let script = cache.join("bed_lldb_adapter.py");
    if std::fs::read_to_string(&script).ok().as_deref() != Some(ADAPTER_SCRIPT) {
        std::fs::write(&script, ADAPTER_SCRIPT).map_err(|error| format!("{}: {error}", script.display()))?;
    }
    let command = format!(
        "script import sys; sys.path.insert(0, r'{}'); import bed_lldb_adapter; bed_lldb_adapter.serve(lldb.debugger, {{port}})",
        cache.display()
    );
    Ok(Adapter {
        program: lldb,
        args: vec!["--no-lldbinit".into(), "-b".into(), "-o".into(), command],
        env: adapter.env.clone(),
        connects: true,
    })
}

/// A Python DLL named `dll` with its standard library, as another lldb
/// ships it: Android Studio's (its NDK plugin's). Its folder and home.
fn python_beside_lldb(dll: &str) -> Option<(PathBuf, PathBuf)> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let programs = [local.join("Programs"), PathBuf::from(r"C:\Program Files")];
    programs
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|studio| {
            studio
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("Android Studio"))
        })
        .map(|studio| studio.join(r"plugins\android-ndk\resources\lldb"))
        .find(|lldb| lldb.join("bin").join(dll).is_file() && lldb.join("lib").join("os.py").is_file())
        .map(|lldb| (lldb.join("bin"), lldb))
}

/// What to debug, once built: the program, its arguments and folder.
#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// lldb commands run first (step-avoid settings, formatters).
    pub init_commands: Vec<String>,
}

/// Builds the program (say, with Cargo), saying what it does; the program
/// to launch, or why there's none.
pub type Prepare = Box<dyn FnOnce(&dyn Fn(Output, String)) -> Result<Program, String> + Send>;

/// Start a session: `prepare`, then the program under `adapter`, with
/// `breakpoints` set before it runs.
pub fn start(adapter: Adapter, prepare: Prepare, breakpoints: BreakpointSet) -> Link {
    let (input, inputs) = channel::<Input<Value>>();
    let (events, received) = channel();
    let link = Link::new(input.clone(), received);
    std::thread::Builder::new()
        .name("lldb-dap session".into())
        .spawn(move || {
            let say = {
                let events = events.clone();
                move |kind: Output, text: String| {
                    let _ = events.send(Event::Output(kind, text));
                }
            };
            let program = match prepare(&say) {
                Ok(program) => program,
                Err(error) => {
                    let _ = events.send(Event::Finished {
                        code: None,
                        error: Some(error),
                    });
                    return;
                }
            };
            let result = Session::spawn(&adapter, input, inputs, events.clone())
                .and_then(|mut session| {
                    let result = session.run(&program, breakpoints);
                    session.end();
                    result
                });
            let _ = events.send(match result {
                Ok(code) => Event::Finished { code, error: None },
                Err(error) => Event::Finished {
                    code: None,
                    error: Some(error),
                },
            });
        })
        .expect("a thread for the debug session");
    link
}

struct Session {
    child: Child,
    writer: Box<dyn Write + Send>,
    inputs: Receiver<Input<Value>>,
    /// What came while a reply was awaited, to handle next.
    backlog: VecDeque<Input<Value>>,
    events: Sender<Event>,
    seq: i64,
    /// The thread the program last stopped in.
    thread: Option<i64>,
    /// Files given breakpoints, and theirs (to clear a file's, and to put
    /// them back after Run to Cursor).
    breakpoints: HashMap<PathBuf, Vec<LineBreakpoint>>,
    /// Run to Cursor's file, whose own breakpoints go back at the next stop.
    run_to: Option<PathBuf>,
    exit_code: Option<i64>,
    /// The launch request: its failure ends the session.
    launch_seq: Option<i64>,
}

impl Session {
    fn spawn(
        adapter: &Adapter,
        input: Sender<Input<Value>>,
        inputs: Receiver<Input<Value>>,
        events: Sender<Event>,
    ) -> Result<Self, String> {
        // An adapter that connects: to a port of bEd's.
        let listener = match adapter.connects {
            true => Some(TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?),
            false => None,
        };
        let port = listener
            .as_ref()
            .and_then(|listener| listener.local_addr().ok())
            .map_or(0, |address| address.port());
        let args: Vec<String> = adapter.args.iter().map(|arg| arg.replace("{port}", &port.to_string())).collect();
        let mut command = std::process::Command::new(&adapter.program);
        bedtime_host::hide_console(&mut command);
        command
            .args(&args)
            .envs(adapter.env.iter().map(|(k, v)| (k, v)))
            .stdin(if adapter.connects { Stdio::null() } else { Stdio::piped() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("The debugger couldn't start ({}): {error}", adapter.program.display()))?;
        let stdout = child.stdout.take().ok_or("The debugger has no output")?;
        let stderr = child.stderr.take();
        let (writer, mut reader): (Box<dyn Write + Send>, Box<dyn Read + Send>) = match listener {
            Some(listener) => {
                // Its own output is the debugger's word.
                forward_text(stdout, events.clone());
                listener.set_nonblocking(true).map_err(|error| error.to_string())?;
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                let stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) if std::time::Instant::now() < deadline && child.try_wait().ok().flatten().is_none() => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Err(_) => {
                            let _ = child.kill();
                            return Err("lldb didn't start bEd's adapter".into());
                        }
                    }
                };
                stream.set_nonblocking(false).map_err(|error| error.to_string())?;
                stream.set_nodelay(true).ok();
                let reader = stream.try_clone().map_err(|error| error.to_string())?;
                (Box::new(stream), Box::new(reader))
            }
            None => {
                let stdin = child.stdin.take().ok_or("lldb-dap has no input")?;
                (Box::new(stdin), Box::new(stdout))
            }
        };
        std::thread::spawn(move || {
            let mut decoder = Decoder::default();
            let mut buffer = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => {
                        let _ = input.send(Input::Closed(None));
                        return;
                    }
                    Ok(read) => {
                        decoder.push(&buffer[..read]);
                        while let Some(message) = decoder.next() {
                            if let Ok(message) = message
                                && input.send(Input::Wire(message)).is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            }
        });
        if let Some(stderr) = stderr {
            forward_text(stderr, events.clone());
        }
        Ok(Self {
            child,
            writer,
            inputs,
            backlog: VecDeque::new(),
            events,
            seq: 0,
            thread: None,
            breakpoints: HashMap::new(),
            run_to: None,
            exit_code: None,
            launch_seq: None,
        })
    }

    fn send(&mut self, command: &str, arguments: Value) -> Result<i64, String> {
        self.seq += 1;
        let message = json!({
            "seq": self.seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        });
        self.writer
            .write_all(&encode(&message))
            .and_then(|_| self.writer.flush())
            .map_err(|error| format!("lldb-dap stopped listening: {error}"))?;
        Ok(self.seq)
    }

    /// Send a request and wait for its response's body; what comes
    /// meanwhile waits in the backlog.
    fn request(&mut self, command: &str, arguments: Value) -> Result<Value, String> {
        let seq = self.send(command, arguments)?;
        loop {
            let input = self
                .inputs
                .recv_timeout(Duration::from_secs(60))
                .map_err(|_| format!("lldb-dap didn't answer {command}"))?;
            match input {
                Input::Wire(message)
                    if message["type"] == "response" && message["request_seq"].as_i64() == Some(seq) =>
                {
                    if message["success"].as_bool() == Some(true) {
                        return Ok(message.get("body").cloned().unwrap_or(Value::Null));
                    }
                    let error = message["body"]["error"]["format"]
                        .as_str()
                        .or(message["message"].as_str())
                        .unwrap_or("it failed");
                    return Err(format!("{command}: {error}"));
                }
                Input::Closed(error) => {
                    self.backlog.push_back(Input::Closed(error));
                    return Err("lldb-dap ended".into());
                }
                other => self.backlog.push_back(other),
            }
        }
    }

    fn next(&mut self) -> Option<Input<Value>> {
        self.backlog.pop_front().or_else(|| self.inputs.recv().ok())
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// The session: launch, then events and commands until it ends. The
    /// program's exit code.
    fn run(&mut self, program: &Program, breakpoints: BreakpointSet) -> Result<Option<i64>, String> {
        self.request(
            "initialize",
            json!({
                "clientID": "bed",
                "clientName": "bEd",
                "adapterID": "lldb-dap",
                "pathFormat": "path",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
            }),
        )?;
        self.emit(Event::Output(
            Output::Debugger,
            format!("Launching {}\n", program.path.display()),
        ));
        // lldb-dap answers launch only after configurationDone: not waited
        // for here.
        let launch = self.send(
            "launch",
            json!({
                "program": program.path,
                "args": program.args,
                "cwd": program.cwd,
                "stopOnEntry": false,
                "initCommands": program.init_commands,
            }),
        )?;
        self.launch_seq = Some(launch);
        // Breakpoints once it's ready for them.
        loop {
            match self.next() {
                Some(Input::Wire(message)) if message["event"] == "initialized" => break,
                Some(Input::Wire(message)) => {
                    if let Some(end) = self.handle_message(message)? {
                        return Ok(end);
                    }
                }
                Some(Input::Command(command)) => {
                    if let Command::Stop = command {
                        return Ok(None);
                    }
                }
                Some(Input::Closed(error)) => {
                    return Err(error.unwrap_or_else(|| "lldb-dap ended before the program started".into()));
                }
                None => return Err("lldb-dap ended before the program started".into()),
            }
        }
        self.set_breakpoints(breakpoints)?;
        let _ = self.request("setExceptionBreakpoints", json!({ "filters": [] }));
        self.request("configurationDone", json!({}))?;
        self.emit(Event::Running);
        while let Some(input) = self.next() {
            let end = match input {
                Input::Wire(message) => self.handle_message(message)?,
                Input::Command(command) => self.handle_command(command)?,
                Input::Closed(_) => Some(self.exit_code),
            };
            if let Some(code) = end {
                return Ok(code);
            }
        }
        Ok(self.exit_code)
    }

    /// An event (or a response not waited for). Some when the session ends.
    fn handle_message(&mut self, message: Value) -> Result<Option<Option<i64>>, String> {
        if message["type"] == "response" {
            if message["request_seq"].as_i64() == self.launch_seq && message["success"] != true {
                let error = message["body"]["error"]["format"]
                    .as_str()
                    .or(message["message"].as_str())
                    .unwrap_or("the program couldn't be launched");
                return Err(format!("Launch: {error}"));
            }
            return Ok(None);
        }
        if message["type"] == "request" {
            // A reverse request (runInTerminal): not supported.
            let seq = self.seq + 1;
            self.seq = seq;
            let reply = json!({
                "seq": seq, "type": "response", "request_seq": message["seq"],
                "command": message["command"], "success": false,
            });
            let _ = self.writer.write_all(&encode(&reply));
            return Ok(None);
        }
        let body = &message["body"];
        match message["event"].as_str().unwrap_or_default() {
            "output" => {
                let kind = match body["category"].as_str() {
                    Some("stdout") => Output::Stdout,
                    Some("stderr") => Output::Stderr,
                    _ => Output::Debugger,
                };
                if let Some(text) = body["output"].as_str() {
                    self.emit(Event::Output(kind, text.to_owned()));
                }
            }
            "stopped" => {
                let thread = body["threadId"].as_i64().or(self.thread).unwrap_or(0);
                let reason = body["reason"].as_str().unwrap_or("pause").to_owned();
                self.stopped(thread, reason)?;
            }
            "continued" => self.emit(Event::Running),
            "exited" => self.exit_code = body["exitCode"].as_i64(),
            "terminated" => return Ok(Some(self.exit_code)),
            _ => {}
        }
        Ok(None)
    }

    /// Stopped in `thread`: the threads, its frames, the top frame's
    /// variables.
    fn stopped(&mut self, thread: i64, reason: String) -> Result<(), String> {
        self.thread = Some(thread);
        if let Some(file) = self.run_to.take() {
            let own = self.breakpoints.get(&file).cloned().unwrap_or_default();
            self.set_file_breakpoints(&file, &own)?;
        }
        let threads = self
            .request("threads", json!({}))?
            .get("threads")
            .and_then(Value::as_array)
            .map(|threads| {
                threads
                    .iter()
                    .map(|t| Thread {
                        id: t["id"].as_i64().unwrap_or(0) as u64,
                        name: t["name"].as_str().unwrap_or("thread").to_owned(),
                        state: String::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.emit(Event::Stopped {
            reason,
            thread: thread as u64,
            threads,
        });
        let frames = self.frames(thread)?;
        let top = frames.first().map(|frame| frame.id);
        self.emit(Event::Frames {
            thread: thread as u64,
            frames,
        });
        if let Some(frame) = top {
            let variables = self.locals(frame)?;
            self.emit(Event::Locals { frame, variables });
        }
        Ok(())
    }

    fn frames(&mut self, thread: i64) -> Result<Vec<Frame>, String> {
        let body = self.request(
            "stackTrace",
            json!({ "threadId": thread, "startFrame": 0, "levels": 100 }),
        )?;
        Ok(body["stackFrames"]
            .as_array()
            .map(|frames| frames.iter().map(frame).collect())
            .unwrap_or_default())
    }

    fn locals(&mut self, frame: u64) -> Result<Vec<Variable>, String> {
        let scopes = self.request("scopes", json!({ "frameId": frame }))?;
        let reference = scopes["scopes"].as_array().and_then(|scopes| {
            scopes
                .iter()
                .find(|scope| scope["presentationHint"] == "locals" || scope["name"] == "Locals")
                .or_else(|| scopes.first())
                .and_then(|scope| scope["variablesReference"].as_i64())
        });
        match reference {
            Some(reference) if reference > 0 => self.variables(reference),
            _ => Ok(Vec::new()),
        }
    }

    fn variables(&mut self, reference: i64) -> Result<Vec<Variable>, String> {
        let body = self.request("variables", json!({ "variablesReference": reference }))?;
        Ok(body["variables"]
            .as_array()
            .map(|variables| variables.iter().map(variable).collect())
            .unwrap_or_default())
    }

    fn set_breakpoints(&mut self, set: BreakpointSet) -> Result<(), String> {
        let mut files: Vec<PathBuf> = self.breakpoints.keys().cloned().collect();
        let mut next = HashMap::new();
        for (file, lines) in set {
            if !files.contains(&file) {
                files.push(file.clone());
            }
            next.insert(file, lines);
        }
        let mut unverified = Vec::new();
        for file in files {
            let lines = next.get(&file).cloned().unwrap_or_default();
            if self.breakpoints.get(&file) == Some(&lines) {
                continue;
            }
            unverified.extend(
                self.set_file_breakpoints(&file, &lines)?
                    .into_iter()
                    .map(|line| (file.clone(), line)),
            );
        }
        self.breakpoints = next;
        self.emit(Event::Unverified(unverified));
        Ok(())
    }

    /// Give lldb `file`'s breakpoints; the lines it couldn't place.
    fn set_file_breakpoints(&mut self, file: &Path, lines: &[LineBreakpoint]) -> Result<Vec<usize>, String> {
        let breakpoints: Vec<Value> = lines
            .iter()
            .map(|breakpoint| {
                let mut value = json!({ "line": breakpoint.line + 1 });
                if let Some(condition) = &breakpoint.condition {
                    value["condition"] = json!(condition);
                }
                // lldb-dap prints it, `{expression}`s filled in, and goes on.
                if let Some(log) = &breakpoint.log {
                    value["logMessage"] = json!(format!("{log}\n"));
                }
                value
            })
            .collect();
        let body = self.request(
            "setBreakpoints",
            json!({
                "source": { "path": file, "name": file.file_name().map(|n| n.to_string_lossy().into_owned()) },
                "breakpoints": breakpoints,
            }),
        )?;
        let verified = body["breakpoints"].as_array().cloned().unwrap_or_default();
        Ok(lines
            .iter()
            .zip(verified.iter().map(|b| b["verified"].as_bool().unwrap_or(true)))
            .filter(|(_, verified)| !verified)
            .map(|(breakpoint, _)| breakpoint.line)
            .collect())
    }

    fn handle_command(&mut self, command: Command) -> Result<Option<Option<i64>>, String> {
        let thread = self.thread.unwrap_or(0);
        let result = match command {
            Command::Breakpoints(set) => self.set_breakpoints(set),
            Command::Resume => self.go("continue", thread),
            Command::Pause => self.request("pause", json!({ "threadId": thread })).map(|_| ()),
            Command::StepOver => self.go("next", thread),
            Command::StepInto => self.go("stepIn", thread),
            Command::StepOut => self.go("stepOut", thread),
            Command::RunTo { file, line } => {
                let mut lines = self.breakpoints.get(&file).cloned().unwrap_or_default();
                lines.push(LineBreakpoint { line, condition: None, log: None });
                self.set_file_breakpoints(&file, &lines)?;
                self.run_to = Some(file);
                self.go("continue", thread)
            }
            Command::Frames { thread } => self.frames(thread as i64).map(|frames| {
                self.emit(Event::Frames { thread, frames });
            }),
            Command::Locals { frame } => self.locals(frame).map(|variables| {
                self.emit(Event::Locals { frame, variables });
            }),
            Command::Children { reference } => self.variables(reference as i64).map(|variables| {
                self.emit(Event::Children { reference, variables });
            }),
            Command::Evaluate { id, expression, frame } => {
                let mut arguments = json!({ "expression": expression, "context": "watch" });
                if let Some(frame) = frame {
                    arguments["frameId"] = json!(frame);
                }
                let result = self.request("evaluate", arguments).map(|body| Variable {
                    name: expression.clone(),
                    value: body["result"].as_str().unwrap_or_default().to_owned(),
                    kind: body["type"].as_str().unwrap_or_default().to_owned(),
                    reference: body["variablesReference"].as_u64().unwrap_or(0),
                });
                let result = result.map_err(|error| {
                    error.trim_start_matches("evaluate: ").to_owned()
                });
                self.emit(Event::Evaluated { id, result });
                Ok(())
            }
            Command::Stop => {
                let _ = self.request("disconnect", json!({ "terminateDebuggee": true }));
                return Ok(Some(self.exit_code));
            }
        };
        if let Err(error) = result {
            self.emit(Event::Output(Output::Debugger, format!("{error}\n")));
        }
        Ok(None)
    }

    /// Continue or step `thread`: running, until it stops again.
    fn go(&mut self, how: &str, thread: i64) -> Result<(), String> {
        self.emit(Event::Running);
        self.request(how, json!({ "threadId": thread })).map(|_| ())
    }

    /// Stop lldb-dap, if it hasn't.
    fn end(&mut self) {
        for _ in 0..20 {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Pass what a stream says on as the debugger's output, line by line.
fn forward_text(stream: impl Read + Send + 'static, events: Sender<Event>) {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let reader = std::io::BufReader::new(stream);
        for line in reader.lines().map_while(Result::ok) {
            if !line.trim().is_empty() && !line.starts_with("(lldb)") && events.send(Event::Output(Output::Debugger, format!("{line}\n"))).is_err() {
                return;
            }
        }
    });
}

/// A DAP stack frame.
fn frame(value: &Value) -> Frame {
    let path = value["source"]["path"].as_str().map(PathBuf::from);
    let line = value["line"].as_u64().filter(|line| *line > 0).map(|line| line as usize - 1);
    let file_name = path
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    let location = match (&file_name, line) {
        (Some(name), Some(line)) => format!("{name}:{}", line + 1),
        _ => String::new(),
    };
    Frame {
        id: value["id"].as_u64().unwrap_or(0),
        name: value["name"].as_str().unwrap_or("?").to_owned(),
        location,
        file: path.filter(|path| path.is_file()),
        line,
    }
}

/// A DAP variable.
fn variable(value: &Value) -> Variable {
    Variable {
        name: value["name"].as_str().unwrap_or_default().to_owned(),
        value: value["value"].as_str().unwrap_or_default().to_owned(),
        kind: value["type"].as_str().unwrap_or_default().to_owned(),
        reference: value["variablesReference"].as_u64().unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lldb_says_which_python_it_needs() {
        let library = b"\0\0KERNEL32.dll\0python311.dll\0\0";
        assert_eq!(python_dll(library).as_deref(), Some("python311.dll"));
        assert_eq!(python_dll(b"python3 is great"), None);
    }

    #[test]
    fn frames_and_variables_are_read_from_dap() {
        let value = serde_json::json!({
            "id": 1001, "name": "sample::main", "line": 18,
            "source": { "path": "/nowhere/src/main.rs" }
        });
        let frame = frame(&value);
        assert_eq!(frame.line, Some(17));
        assert_eq!(frame.location, "main.rs:18");
        // Not on this computer: no file to show.
        assert_eq!(frame.file, None);
        let value = serde_json::json!({ "name": "sum", "value": "10", "type": "int", "variablesReference": 0 });
        assert_eq!(variable(&value), Variable::leaf("sum", "10", "int"));
    }
}
