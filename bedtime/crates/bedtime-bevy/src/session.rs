//! One run of a game: building it, running it, and the link to its agent.
use crate::project::{self, Game, Project};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Building { compiled: u32, current: String },
    Starting,
    Running,
    Exited(Option<i32>),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
    Info,
    Debug,
    Trace,
    Plain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Build,
    Game,
    Editor,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub level: Level,
    pub source: Source,
    /// Where a compiler message points: file, line and column (from 1).
    pub location: Option<(PathBuf, u32, u32)>,
    pub at: Instant,
}

impl Line {
    pub fn editor(text: impl Into<String>, level: Level) -> Self {
        Self {
            text: text.into(),
            level,
            source: Source::Editor,
            location: None,
            at: Instant::now(),
        }
    }
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub matrices: [f32; 32],
    pub rgba: Vec<u8>,
}

/// What a reply to a request is for.
#[derive(Clone, Debug)]
pub enum Pending {
    Pick {
        add: bool,
    },
    Select,
    Types,
    Resources,
    Resource(String),
    Focus,
    /// Where the game's camera is, for the Scene view's first look.
    GameCamera,
    SceneSaved(PathBuf),
    /// An entity's Transform, to write where it's spawned.
    WriteTransform {
        name: String,
        key: String,
    },
    /// A removal or deletion's trash id, for the undo step `key`.
    Trashed {
        key: u64,
    },
    /// What a restore brought back, for the undo step `key`.
    Restored {
        key: u64,
    },
    Ignore,
}

enum BuildEvent {
    Line(Line),
    Compiling(String),
    Executable(PathBuf),
    Finished(bool),
}

pub struct Session {
    pub game: Game,
    pub project: Project,
    pub phase: Phase,
    pub with_agent: bool,
    pub embedded: bool,
    pub started: Instant,
    build: Option<Child>,
    build_events: Option<Mutex<Receiver<BuildEvent>>>,
    executable: Option<PathBuf>,
    lock: Option<(PathBuf, Vec<u8>)>,
    child: Option<Child>,
    lines_tx: Sender<Line>,
    lines: Mutex<Receiver<Line>>,
    listener: Option<TcpListener>,
    stream: Arc<Mutex<Option<TcpStream>>>,
    incoming_tx: Sender<Value>,
    incoming: Mutex<Receiver<Value>>,
    pub frames: [Arc<Mutex<Option<Frame>>>; 2],
    next_id: u64,
    pending: Vec<(u64, Pending)>,
    pub connected: bool,
}

impl Session {
    /// Builds `game`, then runs it. With the agent unless the project's Bevy
    /// isn't one it supports (then the game runs on its own, in its window).
    pub fn start(project: Project, game: Game, embedded: bool, release: bool) -> Self {
        let (lines_tx, lines) = mpsc::channel();
        let (incoming_tx, incoming) = mpsc::channel();
        let with_agent = project.supported();
        let mut session = Self {
            game,
            project,
            phase: Phase::Building {
                compiled: 0,
                current: String::new(),
            },
            with_agent,
            embedded: embedded && with_agent,
            started: Instant::now(),
            build: None,
            build_events: None,
            executable: None,
            lock: None,
            child: None,
            lines_tx,
            lines: Mutex::new(lines),
            listener: None,
            stream: Arc::new(Mutex::new(None)),
            incoming_tx,
            incoming: Mutex::new(incoming),
            frames: Default::default(),
            next_id: 1,
            pending: Vec::new(),
            connected: false,
        };
        if !with_agent {
            session.say(
                format!(
                    "This project uses Bevy {}; bEd's editor works with Bevy {}.x. The game runs, without the editor's views.",
                    session.project.bevy_version,
                    project::AGENT_BEVY
                ),
                Level::Warning,
            );
        }
        session.build(release);
        session
    }

    fn say(&self, text: impl Into<String>, level: Level) {
        let _ = self.lines_tx.send(Line::editor(text, level));
    }

    fn build(&mut self, release: bool) {
        let facade = if self.with_agent {
            match project::facade(&self.project) {
                Ok(dir) => Some(dir),
                Err(error) => {
                    self.say(
                        format!("Couldn't prepare Bevy with bEd's agent: {error}"),
                        Level::Error,
                    );
                    self.with_agent = false;
                    self.embedded = false;
                    None
                }
            }
        } else {
            None
        };
        // Patching rewrites Cargo.lock: it's put back after the build.
        let lock_path = self.project.root.join("Cargo.lock");
        self.lock = std::fs::read(&lock_path)
            .ok()
            .map(|bytes| (lock_path, bytes));
        let mut command =
            project::build_command(&self.project, &self.game, facade.as_deref(), release);
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        hide_console(&mut command);
        self.say(format!("Building {}…", self.game.label()), Level::Info);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.phase = Phase::Failed(format!("couldn't run cargo: {error}"));
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let bin = self.game.bin.clone();
        let out_tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                match message["reason"].as_str() {
                    Some("compiler-message") => {
                        if let Some(line) = diagnostic(&message["message"]) {
                            let _ = out_tx.send(BuildEvent::Line(line));
                        }
                    }
                    Some("compiler-artifact") => {
                        if message["target"]["name"] == bin.as_str()
                            && let Some(exe) = message["executable"].as_str()
                        {
                            let _ = out_tx.send(BuildEvent::Executable(PathBuf::from(exe)));
                        }
                    }
                    Some("build-finished") => {
                        let _ = out_tx.send(BuildEvent::Finished(
                            message["success"].as_bool().unwrap_or(false),
                        ));
                    }
                    _ => {}
                }
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if let Some(rest) = trimmed
                    .strip_prefix("Compiling ")
                    .or_else(|| trimmed.strip_prefix("Checking "))
                {
                    let _ = tx.send(BuildEvent::Compiling(rest.to_string()));
                } else if trimmed.starts_with("error") || trimmed.starts_with("warning: ") {
                    let _ = tx.send(BuildEvent::Line(Line {
                        text: line.clone(),
                        level: if trimmed.starts_with("error") {
                            Level::Error
                        } else {
                            Level::Warning
                        },
                        source: Source::Build,
                        location: None,
                        at: Instant::now(),
                    }));
                }
            }
        });
        self.build = Some(child);
        self.build_events = Some(Mutex::new(rx));
    }

    fn restore_lock(&mut self) {
        if let Some((path, bytes)) = self.lock.take()
            && std::fs::read(&path).ok().as_deref() != Some(&bytes[..])
        {
            let _ = std::fs::write(&path, bytes);
        }
    }

    fn launch(&mut self) {
        let Some(executable) = self.executable.clone() else {
            self.phase = Phase::Failed("the build made no executable".into());
            return;
        };
        let mut command = Command::new(&executable);
        // As `cargo run` from the workspace would: its folder as the working
        // directory (where games keep settings and saves), and cargo's `[env]`.
        command
            .current_dir(&self.project.root)
            .env("CARGO_MANIFEST_DIR", &self.game.dir)
            .env("NO_COLOR", "1")
            .env("RUST_BACKTRACE", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        for (name, value, force) in crate::project::cargo_env(&self.project.root) {
            if force || std::env::var_os(&name).is_none() {
                command.env(name, value);
            }
        }
        hide_console(&mut command);
        if self.with_agent {
            let listener = match TcpListener::bind(("127.0.0.1", 0)) {
                Ok(listener) => listener,
                Err(error) => {
                    self.phase = Phase::Failed(format!("couldn't listen for the game: {error}"));
                    return;
                }
            };
            let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
            let _ = listener.set_nonblocking(true);
            command.env("BED_EDITOR_PORT", port.to_string()).env(
                "BED_EDITOR_GAME_VIEW",
                if self.embedded { "embedded" } else { "window" },
            );
            self.listener = Some(listener);
        }
        match command.spawn() {
            Ok(mut child) => {
                for (pipe, is_err) in [
                    (
                        child
                            .stdout
                            .take()
                            .map(|s| Box::new(s) as Box<dyn Read + Send>),
                        false,
                    ),
                    (
                        child
                            .stderr
                            .take()
                            .map(|s| Box::new(s) as Box<dyn Read + Send>),
                        true,
                    ),
                ] {
                    let Some(pipe) = pipe else { continue };
                    let tx = self.lines_tx.clone();
                    std::thread::spawn(move || {
                        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                            let level = log_level(&line, is_err);
                            let _ = tx.send(Line {
                                text: line,
                                level,
                                source: Source::Game,
                                location: None,
                                at: Instant::now(),
                            });
                        }
                    });
                }
                self.say(format!("Running {}", executable.display()), Level::Info);
                self.child = Some(child);
                self.phase = if self.with_agent {
                    Phase::Starting
                } else {
                    Phase::Running
                };
                self.started = Instant::now();
            }
            Err(error) => {
                self.phase = Phase::Failed(format!("couldn't start the game: {error}"));
            }
        }
    }

    /// Advances the build and the run, and gathers what came in. Returns the
    /// new console lines and the agent's messages.
    pub fn poll(&mut self) -> (Vec<Line>, Vec<Value>) {
        if let Some(events) = &self.build_events {
            let events: Vec<BuildEvent> = events.lock().unwrap().try_iter().collect();
            for event in events {
                match event {
                    BuildEvent::Line(line) => {
                        let _ = self.lines_tx.send(line);
                    }
                    BuildEvent::Compiling(what) => {
                        if let Phase::Building { compiled, current } = &mut self.phase {
                            *compiled += 1;
                            *current = what;
                        }
                    }
                    BuildEvent::Executable(path) => self.executable = Some(path),
                    BuildEvent::Finished(ok) => {
                        self.build_events = None;
                        if let Some(mut build) = self.build.take() {
                            let _ = build.wait();
                        }
                        self.restore_lock();
                        if ok {
                            self.launch();
                        } else {
                            self.phase = Phase::Failed("the build failed".into());
                        }
                        break;
                    }
                }
            }
        }
        // A build that died without saying so.
        if let Some(build) = &mut self.build
            && let Ok(Some(status)) = build.try_wait()
            && !status.success()
            && self.build_events.as_ref().is_some_and(|_| true)
        {
            // Let its last events drain first.
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(listener) = &self.listener
            && let Ok((stream, _)) = listener.accept()
        {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_nodelay(true);
            if let Ok(reader) = stream.try_clone() {
                let tx = self.incoming_tx.clone();
                let frames = self.frames.clone();
                std::thread::spawn(move || read_agent(reader, tx, frames));
            }
            *self.stream.lock().unwrap() = Some(stream);
            self.listener = None;
            self.connected = true;
        }
        if let Some(child) = &mut self.child
            && let Ok(Some(status)) = child.try_wait()
        {
            self.phase = Phase::Exited(status.code());
            self.child = None;
            self.connected = false;
            *self.stream.lock().unwrap() = None;
            let text = match status.code() {
                Some(0) => "The game exited.".to_string(),
                Some(code) => format!("The game exited with code {code}."),
                None => "The game was stopped.".to_string(),
            };
            self.say(
                text,
                if status.success() {
                    Level::Info
                } else {
                    Level::Warning
                },
            );
        }
        let lines: Vec<Line> = self.lines.lock().unwrap().try_iter().collect();
        let messages: Vec<Value> = self.incoming.lock().unwrap().try_iter().collect();
        if !messages.is_empty() && self.phase == Phase::Starting {
            self.phase = Phase::Running;
        }
        (lines, messages)
    }

    pub fn is_live(&self) -> bool {
        matches!(
            self.phase,
            Phase::Building { .. } | Phase::Starting | Phase::Running
        )
    }

    /// Sends a message to the agent.
    pub fn send(&self, message: Value) {
        let mut guard = self.stream.lock().unwrap();
        let Some(stream) = guard.as_mut() else {
            return;
        };
        let payload = message.to_string();
        let mut packet = Vec::with_capacity(payload.len() + 5);
        packet.extend_from_slice(&((payload.len() + 1) as u32).to_le_bytes());
        packet.push(0);
        packet.extend_from_slice(payload.as_bytes());
        if stream.write_all(&packet).is_err() {
            *guard = None;
        }
    }

    /// Sends a request whose reply `pending` says what to do with.
    pub fn request(&mut self, mut message: Value, pending: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        message["id"] = json!(id);
        self.pending.push((id, pending));
        if self.pending.len() > 256 {
            self.pending.remove(0);
        }
        self.send(message);
    }

    pub fn take_pending(&mut self, id: u64) -> Option<Pending> {
        let index = self.pending.iter().position(|(i, _)| *i == id)?;
        Some(self.pending.remove(index).1)
    }

    pub fn stop(&mut self) {
        if let Some(mut build) = self.build.take() {
            let _ = build.kill();
            let _ = build.wait();
            self.build_events = None;
            self.restore_lock();
        }
        if let Some(mut child) = self.child.take() {
            self.send(json!({"t": "exit"}));
            let deadline = Instant::now() + Duration::from_millis(300);
            loop {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            self.phase = Phase::Exited(None);
        }
        if matches!(self.phase, Phase::Building { .. } | Phase::Starting) {
            self.phase = Phase::Exited(None);
        }
        *self.stream.lock().unwrap() = None;
        self.connected = false;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// No console window for a command (bEd has none of its own on Windows,
/// so each console program would get one).
#[cfg(windows)]
pub(crate) fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console(_: &mut Command) {}

fn read_agent(mut stream: TcpStream, tx: Sender<Value>, frames: [Arc<Mutex<Option<Frame>>>; 2]) {
    let mut header = [0u8; 4];
    loop {
        if stream.read_exact(&mut header).is_err() {
            return;
        }
        let len = u32::from_le_bytes(header) as usize;
        if len == 0 || len > 512 * 1024 * 1024 {
            return;
        }
        let mut body = vec![0u8; len];
        if stream.read_exact(&mut body).is_err() {
            return;
        }
        match body[0] {
            0 => {
                if let Ok(value) = serde_json::from_slice::<Value>(&body[1..])
                    && tx.send(value).is_err()
                {
                    return;
                }
            }
            1 if body.len() >= 1 + 1 + 8 + 128 => {
                let view = body[1] as usize;
                let width = u32::from_le_bytes(body[2..6].try_into().unwrap());
                let height = u32::from_le_bytes(body[6..10].try_into().unwrap());
                let mut matrices = [0f32; 32];
                for (i, m) in matrices.iter_mut().enumerate() {
                    let at = 10 + i * 4;
                    *m = f32::from_le_bytes(body[at..at + 4].try_into().unwrap());
                }
                let start = 10 + 128;
                let rgba = body.split_off(start);
                if rgba.len() == (width * height * 4) as usize && view < 2 {
                    *frames[view].lock().unwrap() = Some(Frame {
                        width,
                        height,
                        matrices,
                        rgba,
                    });
                }
            }
            _ => {}
        }
    }
}

fn diagnostic(message: &Value) -> Option<Line> {
    let level = match message["level"].as_str()? {
        "error" | "error: internal compiler error" => Level::Error,
        "warning" => Level::Warning,
        _ => return None,
    };
    let text = message["rendered"].as_str()?.trim_end().to_string();
    let location = message["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|s| s["is_primary"] == true))
        .map(|span| {
            (
                PathBuf::from(span["file_name"].as_str().unwrap_or("")),
                span["line_start"].as_u64().unwrap_or(1) as u32,
                span["column_start"].as_u64().unwrap_or(1) as u32,
            )
        });
    Some(Line {
        text,
        level,
        source: Source::Build,
        location,
        at: Instant::now(),
    })
}

/// A log line's level, from Bevy's (tracing's) format: `… INFO target: …`.
fn log_level(line: &str, _stderr: bool) -> Level {
    let head: String = line.chars().take(48).collect();
    if head.contains("ERROR") || line.starts_with("thread '") && line.contains("panicked") {
        Level::Error
    } else if head.contains(" WARN") || head.starts_with("WARN") {
        Level::Warning
    } else if head.contains(" INFO") || head.starts_with("INFO") {
        Level::Info
    } else if head.contains("DEBUG") {
        Level::Debug
    } else if head.contains("TRACE") {
        Level::Trace
    } else {
        Level::Plain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_levels() {
        assert_eq!(
            log_level("2026-12-01T10:00:00.000Z  INFO bevy_render: GPU", false),
            Level::Info
        );
        assert_eq!(
            log_level("2026-12-01T10:00:00.000Z  WARN bevy_asset: missing", false),
            Level::Warning
        );
        assert_eq!(
            log_level("2026-12-01T10:00:00.000Z ERROR game: oops", false),
            Level::Error
        );
        assert_eq!(
            log_level("thread 'main' panicked at src/main.rs:3:5:", true),
            Level::Error
        );
        assert_eq!(log_level("hello", false), Level::Plain);
    }

    #[test]
    fn diagnostics_keep_their_location() {
        let message = json!({
            "level": "error",
            "rendered": "error[E0425]: cannot find value `x`\n",
            "spans": [{"is_primary": true, "file_name": "src/main.rs", "line_start": 4, "column_start": 9}]
        });
        let line = diagnostic(&message).unwrap();
        assert_eq!(line.level, Level::Error);
        assert_eq!(line.location, Some((PathBuf::from("src/main.rs"), 4, 9)));
    }
}
