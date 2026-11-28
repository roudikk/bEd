//! A debugging session as the app sees it, whatever debugs the program:
//! commands go to its backend (lldb-dap, a JVM over JDWP) on a thread of
//! its own, and events come back. The backend does the talking; the app
//! keeps what it said (`Session`) for the Debug window and the editor.
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, Sender, TryRecvError},
};

/// A breakpoint as a backend is given it: a line (from 0) and the condition
/// it stops on, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineBreakpoint {
    pub line: usize,
    pub condition: Option<String>,
    /// A logpoint's message (`{expression}`s filled in): printed, and the
    /// program goes on without stopping.
    pub log: Option<String>,
}

/// Every file's breakpoints (enabled, not muted), as the backend is to have
/// them.
pub type BreakpointSet = Vec<(PathBuf, Vec<LineBreakpoint>)>;

/// What the app asks of a backend.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// The breakpoints are now these (all of them, every file's).
    Breakpoints(BreakpointSet),
    Resume,
    Pause,
    StepOver,
    StepInto,
    StepOut,
    /// Resume until the program reaches `line` (from 0) of `file`.
    RunTo { file: PathBuf, line: usize },
    /// A thread's frames (answered with `Event::Frames`).
    Frames { thread: u64 },
    /// A frame's variables (`Event::Locals`).
    Locals { frame: u64 },
    /// A variable's members (`Event::Children`).
    Children { reference: u64 },
    /// An expression's value in a frame (`Event::Evaluated`).
    Evaluate {
        id: u64,
        expression: String,
        frame: Option<u64>,
    },
    /// End the program and the session.
    Stop,
}

/// Where output came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Stdout,
    Stderr,
    /// The debugger's own word: "Connected to the target VM".
    Debugger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: u64,
    pub name: String,
    /// "Running", "Waiting"…, as the backend says.
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: u64,
    /// The function or method: `main`, `Point.distance`.
    pub name: String,
    /// Where it is, as IntelliJ's frames list says it: `Main.kt:12` and the
    /// class (`MainKt (com.example)`), or a Rust file and line.
    pub location: String,
    /// Its source file, when it's one on this computer.
    pub file: Option<PathBuf>,
    /// The line, from 0.
    pub line: Option<usize>,
}

/// A variable, a member of one, or a watch's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    /// Its type, as the program's language writes it.
    pub kind: String,
    /// Its members' reference (`Command::Children`), 0 when it has none.
    pub reference: u64,
}

impl Variable {
    pub fn leaf(name: impl Into<String>, value: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            kind: kind.into(),
            reference: 0,
        }
    }
}

/// What a backend tells the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Output(Output, String),
    /// The program is running (launched, attached, resumed).
    Running,
    /// It stopped: why ("breakpoint", "step", "pause"), the thread that did,
    /// and the threads there are.
    Stopped {
        reason: String,
        thread: u64,
        threads: Vec<Thread>,
    },
    Frames {
        thread: u64,
        frames: Vec<Frame>,
    },
    Locals {
        frame: u64,
        variables: Vec<Variable>,
    },
    Children {
        reference: u64,
        variables: Vec<Variable>,
    },
    Evaluated {
        id: u64,
        result: Result<Variable, String>,
    },
    /// Breakpoints the backend couldn't place: no code on their line.
    Unverified(Vec<(PathBuf, usize)>),
    /// The session is over: the program's exit code, or why it ended.
    Finished {
        code: Option<i64>,
        error: Option<String>,
    },
}

/// What goes into a backend's thread: the app's commands, and what its
/// readers took off the wire.
pub enum Input<W> {
    Command(Command),
    Wire(W),
    /// The wire closed.
    Closed(Option<String>),
}

/// The app's end of a backend: send commands, take events.
pub struct Link {
    pub(crate) commands: Box<dyn Fn(Command) -> bool + Send + Sync>,
    pub(crate) events: std::sync::Mutex<Receiver<Event>>,
}

impl Link {
    pub fn new<W: Send + 'static>(input: Sender<Input<W>>, events: Receiver<Event>) -> Self {
        let input = std::sync::Mutex::new(input);
        Self {
            commands: Box::new(move |command| {
                input
                    .lock()
                    .is_ok_and(|input| input.send(Input::Command(command)).is_ok())
            }),
            events: std::sync::Mutex::new(events),
        }
    }

    /// Send `command`; false once the backend has ended.
    pub fn send(&self, command: Command) -> bool {
        (self.commands)(command)
    }

    /// The next event, if one has come; `Err` once the backend has ended.
    pub fn try_event(&self) -> Result<Option<Event>, ()> {
        let Ok(events) = self.events.lock() else {
            return Err(());
        };
        match events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        }
    }
}
