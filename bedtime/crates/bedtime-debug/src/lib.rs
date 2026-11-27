//! Debugging, as IntelliJ does it: breakpoints in the editor's gutter (kept
//! with the workspace), Debug beside every Run (the gutter's run marks, the
//! run targets, Shift+F9), and a Debug window of threads, frames,
//! variables, watches and the program's console, with Resume, Pause, Stop,
//! the steps, Run to Cursor and Mute Breakpoints. While the program is
//! suspended the editor shows its line in blue, its variables' values at
//! the ends of lines, and a word's value under the pointer.
//!
//! Two backends do the debugging, each on a thread of its own:
//! - `dap`: Rust (and other native code), built with Cargo and run under
//!   lldb-dap, the Debug Adapter Protocol's LLDB
//! - `jdwp`: Kotlin and Java, a Gradle run or test task whose JVM waits for
//!   bEd on a port, spoken to in JDWP
//!
//! `session` is what they share: the commands they take and the events
//! they send back. `breakpoints` keeps the breakpoints, `launch` says what
//! a session starts, `window` is the Debug window, and `lines` gives the
//! editor what it shows (`bedtime_code::debugging`).
pub mod breakpoints;
pub mod dap;
pub mod jdwp;
pub mod launch;
mod lines;
pub mod session;
mod window;

use bedtime_code::{
    EditorPanel,
    debugging::{BreakpointRequest, DebugLines, DebugRequest},
    runnables::{Runnable, RunnableKind},
};
use bedtime_document::TextBuffer;
use bedtime_gradle::{
    RunTargets,
    project::{RunTarget, TargetKind},
};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, DocumentReference,
    Handler, Notification, OnWorkspaceClose, PathOptions, Placement,
    persistence::{PersistenceAppExt as _, PersistenceDirectory, WorkbenchStore},
    settings::SettingsAppExt as _,
};
use bevy::{ecs::message::MessageCursor, prelude::*};
use breakpoints::Breakpoints;
use session::{BreakpointSet, Command, Event, Frame, Link, Output, Thread, Variable};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Instant,
};

pub use window::{BreakpointsPanel, DebugPanel};

bedtime_workbench::settings! {
    "Debugger" {
        /// lldb-dap, for Rust and native programs: found on the PATH or in
        /// LLVM's folder when empty.
        pub LldbDapPath: String {
            default: String::new(),
            key: "debug.lldb_dap",
            label: "lldb-dap",
            description: "The lldb-dap program that debugs Rust and native code. Empty looks on the PATH, then in LLVM's install folder.",
            apply: |world, path| world.resource_mut::<DebugSettings>().lldb_dap = path.clone(),
        }
    }
}

#[derive(Resource, Default)]
pub struct DebugSettings {
    pub lldb_dap: String,
}

macro_rules! action {
    ($name:ident, $key:literal, $label:literal, $doc:literal) => {
        #[doc = $doc]
        pub struct $name;
        impl Action for $name {
            const KEY: &'static str = $key;
            const LABEL: &'static str = $label;
        }
    };
}

action!(Debug, "debug.debug", "Debug", "Debug what was debugged last, the selected run target, or the file's main.");
action!(ToggleBreakpoint, "debug.toggle_breakpoint", "Toggle Line Breakpoint", "Set or remove a breakpoint at the caret's line.");
action!(ViewBreakpoints, "debug.view_breakpoints", "View Breakpoints…", "The Breakpoints window: every breakpoint, to enable, edit or go to.");
action!(Resume, "debug.resume", "Resume Program", "Run on from where the program is suspended.");
action!(Pause, "debug.pause", "Pause Program", "Suspend the running program.");
action!(StopDebugging, "debug.stop", "Stop", "End the program being debugged.");
action!(StepOver, "debug.step_over", "Step Over", "Run to the next line, over calls.");
action!(StepInto, "debug.step_into", "Step Into", "Run into the call on this line.");
action!(StepOut, "debug.step_out", "Step Out", "Run until this function returns.");
action!(RunToCursor, "debug.run_to_cursor", "Run to Cursor", "Run until the program reaches the caret's line.");
action!(MuteBreakpoints, "debug.mute_breakpoints", "Mute Breakpoints", "Stop at no breakpoint (or at them again).");

/// What a session debugs, to debug it again.
#[derive(Clone, Debug)]
pub enum Target {
    /// A Rust `main` or test.
    Cargo { file: PathBuf, runnable: Runnable },
    /// A Gradle run target, or a test as one.
    Gradle(RunTarget),
}

impl Target {
    fn title(&self) -> String {
        match self {
            Target::Cargo { file, runnable } => match &runnable.kind {
                RunnableKind::Main => launch::package_of(file).map_or_else(|| "main".to_owned(), |(_, name)| name),
                RunnableKind::Test { name, .. } | RunnableKind::Tests { class: name } => {
                    name.rsplit("::").next().unwrap_or(name).to_owned()
                }
            },
            Target::Gradle(target) => target.label.clone(),
        }
    }
}

/// Where a session is.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Building, launching, waiting for the program.
    Starting,
    Running,
    Suspended { reason: String },
    Finished { code: Option<i64>, error: Option<String> },
}

/// A debug session: its backend, and what it has said.
pub struct Session {
    pub title: String,
    pub target: Target,
    link: Link,
    pub state: State,
    pub threads: Vec<Thread>,
    /// The thread shown, and its frames; the frame shown.
    pub thread: Option<u64>,
    pub frames: Vec<Frame>,
    pub frame: usize,
    /// The shown frame's variables (and the frame they're of).
    pub locals: Vec<Variable>,
    locals_of: Option<u64>,
    /// Members asked for, by reference.
    pub children: HashMap<u64, Vec<Variable>>,
    requested: HashSet<u64>,
    /// Variables expanded, by their path of names: kept as the program
    /// steps, as IntelliJ keeps them.
    pub expanded: HashSet<Vec<String>>,
    /// The watches' values (by expression), and the evaluations awaited.
    pub watched: HashMap<String, Result<Variable, String>>,
    evaluating: HashMap<u64, String>,
    next_evaluation: u64,
    pub console: Vec<(Output, String)>,
    /// The breakpoints the backend has.
    sent: BreakpointSet,
    pub unverified: Vec<(PathBuf, usize)>,
    /// Show the execution line when the frames come.
    jump: bool,
    pub started: Instant,
    pub panel: Option<Entity>,
}

/// A session let go of (another started, the app quitting) ends its
/// program: a debugger left behind would hold it suspended. It's given a
/// moment to.
impl Drop for Session {
    fn drop(&mut self) {
        if !self.is_live() || !self.link.send(Command::Stop) {
            return;
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while Instant::now() < deadline {
            match self.link.try_event() {
                Ok(Some(Event::Finished { .. })) | Err(()) => return,
                Ok(_) => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

impl Session {
    fn new(title: String, target: Target, link: Link, sent: BreakpointSet) -> Self {
        Self {
            title,
            target,
            link,
            state: State::Starting,
            threads: Vec::new(),
            thread: None,
            frames: Vec::new(),
            frame: 0,
            locals: Vec::new(),
            locals_of: None,
            children: HashMap::new(),
            requested: HashSet::new(),
            expanded: HashSet::new(),
            watched: HashMap::new(),
            evaluating: HashMap::new(),
            next_evaluation: 0,
            console: Vec::new(),
            sent,
            unverified: Vec::new(),
            jump: false,
            started: Instant::now(),
            panel: None,
        }
    }

    pub fn send(&self, command: Command) {
        self.link.send(command);
    }

    pub fn is_suspended(&self) -> bool {
        matches!(self.state, State::Suspended { .. })
    }

    pub fn is_live(&self) -> bool {
        !matches!(self.state, State::Finished { .. })
    }

    /// The frame shown.
    pub fn current_frame(&self) -> Option<&Frame> {
        self.frames.get(self.frame)
    }

    fn print(&mut self, kind: Output, text: String) {
        // Windows's line ends are a line end.
        let text = text.replace("\r\n", "\n");
        match self.console.last_mut() {
            Some((last, buffer)) if *last == kind && !buffer.ends_with('\n') => buffer.push_str(&text),
            _ => self.console.push((kind, text)),
        }
        // A long run's output: its last 20 000 pieces.
        if self.console.len() > 20_000 {
            self.console.drain(..self.console.len() - 20_000);
        }
    }

    /// Show frame `index`: its variables, and the watches there.
    pub fn select_frame(&mut self, index: usize, watches: &[String]) {
        self.frame = index;
        if let Some(frame) = self.frames.get(index).map(|f| f.id) {
            if self.locals_of != Some(frame) {
                self.locals.clear();
                self.children.clear();
                self.requested.clear();
                self.send(Command::Locals { frame });
            }
            self.evaluate(watches);
        }
    }

    /// Show thread `thread`'s frames.
    pub fn select_thread(&mut self, thread: u64) {
        if self.thread != Some(thread) {
            self.thread = Some(thread);
            self.frames.clear();
            self.locals.clear();
            self.locals_of = None;
            self.send(Command::Frames { thread });
        }
    }

    /// Ask for the watches' values in the frame shown.
    fn evaluate(&mut self, watches: &[String]) {
        let frame = self.current_frame().map(|f| f.id);
        for expression in watches {
            self.next_evaluation += 1;
            let id = self.next_evaluation;
            self.evaluating.insert(id, expression.clone());
            self.send(Command::Evaluate {
                id,
                expression: expression.clone(),
                frame,
            });
        }
    }

    /// Ask for a variable's members, once.
    pub fn request_children(&mut self, reference: u64) {
        if reference != 0 && !self.children.contains_key(&reference) && self.requested.insert(reference) {
            self.send(Command::Children { reference });
        }
    }

    fn apply(&mut self, event: Event, watches: &[String]) {
        match event {
            Event::Output(kind, text) => self.print(kind, text),
            Event::Running => {
                self.state = State::Running;
                self.frames.clear();
                self.locals.clear();
                self.locals_of = None;
                self.children.clear();
                self.requested.clear();
            }
            Event::Stopped {
                reason,
                thread,
                threads,
            } => {
                self.state = State::Suspended { reason };
                self.thread = Some(thread);
                self.threads = threads;
                self.frames.clear();
                self.jump = true;
            }
            Event::Frames { thread, frames } => {
                if self.thread == Some(thread) {
                    self.frames = frames;
                    self.frame = 0;
                    self.evaluate(watches);
                }
            }
            Event::Locals { frame, variables } => {
                if self.current_frame().is_none_or(|f| f.id == frame) {
                    self.locals = variables;
                    self.locals_of = Some(frame);
                    self.children.clear();
                    self.requested.clear();
                }
            }
            Event::Children { reference, variables } => {
                self.children.insert(reference, variables);
            }
            Event::Evaluated { id, result } => {
                if let Some(expression) = self.evaluating.remove(&id) {
                    self.watched.insert(expression, result);
                }
            }
            Event::Unverified(list) => self.unverified = list,
            Event::Finished { code, error } => {
                let text = match (&error, code) {
                    (Some(error), _) => format!("\n{error}\n"),
                    (None, Some(code)) => format!("\nProcess finished with exit code {code}\n"),
                    (None, None) => "\nProcess finished\n".to_owned(),
                };
                self.print(Output::Debugger, text);
                self.state = State::Finished { code, error };
                self.frames.clear();
                self.locals.clear();
            }
        }
    }
}

/// The debugger: its session, the watches, what was debugged last.
#[derive(Resource, Default)]
pub struct Debugger {
    pub session: Option<Session>,
    pub watches: Vec<String>,
    pub last: Option<Target>,
}

impl Debugger {
    /// The session, while it's live.
    pub fn live(&self) -> Option<&Session> {
        self.session.as_ref().filter(|s| s.is_live())
    }

    pub fn is_suspended(&self) -> bool {
        self.live().is_some_and(Session::is_suspended)
    }
}

/// The editor last focused: where Run to Cursor and Toggle Breakpoint look
/// when the Debug window has the focus.
#[derive(Resource, Default)]
struct LastEditor(Option<Entity>);

pub struct DebugPlugin;

impl Plugin for DebugPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Breakpoints>()
            .init_resource::<breakpoints::Anchors>()
            .init_resource::<Debugger>()
            .init_resource::<DebugSettings>()
            .init_resource::<LastEditor>()
            .init_resource::<window::DebugIcons>()
            .insert_resource(DebugLines {
                extensions: vec!["rs", "kt", "java"],
                ..default()
            })
            .register_type::<DebugPanel>()
            .register_type::<BreakpointsPanel>()
            .add_message::<BreakpointRequest>()
            .add_message::<DebugRequest>()
            .persist::<Breakpoints, WorkbenchStore>()
            .register_setting::<LldbDapPath>()
            .add_action_handler::<Debug>(Handler::new(debug_action))
            .add_action_handler::<ToggleBreakpoint>(
                Handler::new(toggle_at_caret).available_when(|world, _| caret(world).is_some()),
            )
            .add_action_handler::<ViewBreakpoints>(Handler::new(|world, _| {
                window::show_breakpoints(world);
                Ok(())
            }))
            .add_action_handler::<Resume>(
                Handler::new(|world, _| send(world, Command::Resume))
                    .available_when(|world, _| world.resource::<Debugger>().is_suspended()),
            )
            .add_action_handler::<Pause>(Handler::new(|world, _| send(world, Command::Pause)).available_when(
                |world, _| {
                    world
                        .resource::<Debugger>()
                        .live()
                        .is_some_and(|s| s.state == State::Running)
                },
            ))
            .add_action_handler::<StopDebugging>(
                Handler::new(|world, _| {
                    stop(world);
                    Ok(())
                })
                .available_when(|world, _| world.resource::<Debugger>().live().is_some()),
            )
            .add_action_handler::<StepOver>(
                Handler::new(|world, _| send(world, Command::StepOver))
                    .available_when(|world, _| world.resource::<Debugger>().is_suspended()),
            )
            .add_action_handler::<StepInto>(
                Handler::new(|world, _| send(world, Command::StepInto))
                    .available_when(|world, _| world.resource::<Debugger>().is_suspended()),
            )
            .add_action_handler::<StepOut>(
                Handler::new(|world, _| send(world, Command::StepOut))
                    .available_when(|world, _| world.resource::<Debugger>().is_suspended()),
            )
            .add_action_handler::<RunToCursor>(
                Handler::new(run_to_cursor)
                    .available_when(|world, _| world.resource::<Debugger>().is_suspended() && caret(world).is_some()),
            )
            .add_action_handler::<MuteBreakpoints>(Handler::new(|world, _| {
                let mut breakpoints = world.resource_mut::<Breakpoints>();
                breakpoints.muted = !breakpoints.muted;
                Ok(())
            }))
            .add_systems(
                Update,
                (
                    follow_focus,
                    breakpoints::requests,
                    breakpoints::follow_edits,
                    debug_requests,
                    poll,
                    sync_breakpoints,
                    lines::feed,
                )
                    .chain(),
            )
            .add_systems(OnWorkspaceClose, forget);
        bedtime_workbench::status::StatusAppExt::add_global_status(app, status_item);
    }
}

/// The workspace closed: its session ends, its breakpoints go with it.
fn forget(world: &mut World) {
    stop(world);
    world.insert_resource(Breakpoints::default());
}

/// Send `command` to the session.
fn send(world: &mut World, command: Command) -> ActionResult {
    let debugger = world.resource::<Debugger>();
    let session = debugger.live().ok_or("Nothing is being debugged")?;
    session.send(command);
    Ok(())
}

/// End the session's program.
pub fn stop(world: &mut World) {
    if let Some(session) = world.resource::<Debugger>().live() {
        session.send(Command::Stop);
    }
}

/// Remember which editor had the focus last.
fn follow_focus(world: &mut World) {
    let layouts = world.bedtime().layouts();
    let focused = layouts.active().and_then(|layout| layouts.focused_panel(layout));
    if let Some(panel) = focused
        && world.get::<EditorPanel>(panel).is_some()
        && world.resource::<LastEditor>().0 != Some(panel)
    {
        world.resource_mut::<LastEditor>().0 = Some(panel);
    }
}

/// The caret's file and line (from 0), in the focused editor or the one
/// focused last.
fn caret(world: &World) -> Option<(PathBuf, usize)> {
    let layouts = world.bedtime().layouts();
    let focused = layouts.active().and_then(|layout| layouts.focused_panel(layout));
    let panel = focused
        .filter(|panel| world.get::<EditorPanel>(*panel).is_some())
        .or(world.resource::<LastEditor>().0)?;
    let editor = world.get::<EditorPanel>(panel)?;
    let document = world.get::<DocumentReference>(panel)?.document();
    let workbench = world.bedtime();
    let file = workbench.document_file(document)?;
    let handle = workbench.cast_document::<TextBuffer>(document).ok()?;
    let text = workbench.read_document(handle).ok()?;
    let head = editor.view.selection().head().min(text.len());
    Some((file, text.line_of(head)))
}

fn toggle_at_caret(world: &mut World, _: ActionInvocation) -> ActionResult {
    let (file, line) = caret(world).ok_or("No editor")?;
    world.resource_mut::<Breakpoints>().toggle(&file, line);
    Ok(())
}

fn run_to_cursor(world: &mut World, _: ActionInvocation) -> ActionResult {
    let (file, line) = caret(world).ok_or("No editor")?;
    send(world, Command::RunTo {
        file: bedtime_host::plain_path(&file),
        line,
    })
}

/// Shift+F9: debug again what was debugged last; else the selected run
/// target; else the focused file's `main` (or its first test).
fn debug_action(world: &mut World, _: ActionInvocation) -> ActionResult {
    if let Some(target) = world.resource::<Debugger>().last.clone() {
        return start(world, target).map_err(Into::into);
    }
    if world.resource::<RunTargets>().is_gradle()
        && let Some(target) = bedtime_gradle::last_target(world)
            .or_else(|| {
                world
                    .resource::<RunTargets>()
                    .targets
                    .iter()
                    .find(|t| t.unavailable.is_none() && matches!(t.kind, TargetKind::Desktop | TargetKind::Jvm))
            })
            .cloned()
    {
        return start(world, Target::Gradle(target)).map_err(Into::into);
    }
    let (file, _) = caret(world).ok_or("Nothing to debug: open a file with a main or tests")?;
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let language = match file.extension().and_then(|e| e.to_str()) {
        Some("rs") => "rust",
        Some("java") => "java",
        _ => "kotlin",
    };
    let found = bedtime_code::runnables::find(language, &text);
    let runnable = found
        .iter()
        .find(|r| r.kind == RunnableKind::Main)
        .or(found.first())
        .cloned()
        .ok_or("This file has no main or tests to debug")?;
    debug_runnable(world, file, runnable).map_err(Into::into)
}

/// The gutter's Debug.
fn debug_requests(world: &mut World, mut cursor: Local<MessageCursor<DebugRequest>>) {
    let requests: Vec<DebugRequest> = cursor
        .read(world.resource::<Messages<DebugRequest>>())
        .cloned()
        .collect();
    for request in requests {
        if let Err(error) = debug_runnable(world, request.file, request.runnable) {
            world
                .bedtime_mut()
                .notify(Notification::warning(format!("Debug: {error}")));
        }
    }
}

/// Debug what the gutter offers in `file`: Cargo's for Rust, Gradle's for
/// Kotlin and Java in a Gradle build.
fn debug_runnable(world: &mut World, file: PathBuf, runnable: Runnable) -> Result<(), String> {
    let file = bedtime_host::plain_path(&file);
    if file.extension().is_some_and(|e| e == "rs") {
        return start(world, Target::Cargo { file, runnable });
    }
    let root = world
        .resource::<RunTargets>()
        .root()
        .map(Path::to_owned)
        .ok_or("Kotlin and Java debug in a Gradle build: open the build's folder")?;
    let module = bedtime_gradle::testing::module_folder(&root, &file).ok_or("It isn't in one of the build's modules")?;
    let path = bedtime_gradle::testing::gradle_path(&root, &module);
    let target = match &runnable.kind {
        RunnableKind::Main => world
            .resource::<RunTargets>()
            .targets
            .iter()
            .filter(|target| {
                target
                    .task
                    .as_deref()
                    .is_some_and(|task| task.rsplit_once(':').map(|(p, _)| p) == Some(path.as_str()))
            })
            .find(|target| matches!(target.kind, TargetKind::Desktop | TargetKind::Jvm))
            .cloned()
            .ok_or_else(|| format!("{} has no run task for its main", if path.is_empty() { ":" } else { &path }))?,
        RunnableKind::Test { class, name } => {
            let filter = format!("{}.{name}", class.clone().unwrap_or_default());
            bedtime_gradle::testing::test_target(&root, &file, &filter, name)?
        }
        RunnableKind::Tests { class } => {
            let simple = class.rsplit(['.', '$']).next().unwrap_or(class).to_owned();
            bedtime_gradle::testing::test_target(&root, &file, class, &simple)?
        }
    };
    start(world, Target::Gradle(target))
}

/// Where bEd keeps the debugger's scripts.
fn cache(world: &World) -> PathBuf {
    world
        .get_resource::<PersistenceDirectory>()
        .and_then(|directory| directory.join("cache"))
        .map(|cache| cache.join("debug"))
        .unwrap_or_else(|| std::env::temp_dir().join("bedtime-debug"))
}

/// Debug `target`: the session before it ends, a new one starts, and the
/// Debug window shows it.
pub fn start(world: &mut World, target: Target) -> Result<(), String> {
    stop(world);
    let set = world.resource::<Breakpoints>().set();
    let title = target.title();
    let link = match &target {
        Target::Cargo { file, runnable } => {
            let configured = world.resource::<DebugSettings>().lldb_dap.clone();
            let configured = Some(PathBuf::from(configured)).filter(|p| !p.as_os_str().is_empty());
            let adapter = launch::adapter(configured.as_deref(), &cache(world))?;
            let (_, prepare) = launch::cargo(file, runnable)?;
            dap::lldb::start(adapter, prepare, set.clone())
        }
        Target::Gradle(run_target) => {
            let root = world
                .resource::<RunTargets>()
                .root()
                .map(Path::to_owned)
                .ok_or("Not a Gradle build")?;
            let launch = launch::gradle(&root, run_target, &cache(world))?;
            jdwp::start(launch, set.clone())
        }
    };
    let panel = world.resource::<Debugger>().session.as_ref().and_then(|s| s.panel);
    let mut session = Session::new(title, target.clone(), link, set);
    session.panel = panel;
    let mut debugger = world.resource_mut::<Debugger>();
    // The last one ends on its own time, not the app's.
    if let Some(old) = debugger.session.replace(session) {
        std::thread::spawn(move || drop(old));
    }
    debugger.last = Some(target);
    window::show(world);
    Ok(())
}

/// What the backend said since last time; the editor to the execution line
/// when the program stops.
fn poll(world: &mut World) {
    let mut jump: Option<(PathBuf, usize)> = None;
    let mut finished = None;
    {
        let mut debugger = world.resource_mut::<Debugger>();
        let watches = debugger.watches.clone();
        let Some(session) = debugger.session.as_mut() else {
            return;
        };
        let mut count = 0;
        loop {
            match session.link.try_event() {
                Ok(Some(event)) => {
                    let ends = matches!(event, Event::Finished { .. });
                    session.apply(event, &watches);
                    if ends {
                        finished = Some(session.title.clone());
                    }
                    count += 1;
                    if count > 2000 {
                        break;
                    }
                }
                Ok(None) => break,
                Err(()) => {
                    if session.is_live() {
                        session.apply(
                            Event::Finished {
                                code: None,
                                error: Some("The debugger ended".into()),
                            },
                            &watches,
                        );
                    }
                    break;
                }
            }
        }
        if session.jump && !session.frames.is_empty() {
            session.jump = false;
            jump = session
                .frames
                .iter()
                .find_map(|frame| Some((frame.file.clone()?, frame.line?)));
        }
    }
    if let Some((file, line)) = jump {
        show_line(world, &file, line);
    }
    if let Some(title) = finished {
        let _ = title;
    }
}

/// Show `line` of `file` in an editor (not over the Debug window).
pub(crate) fn show_line(world: &mut World, file: &Path, line: usize) {
    let editor_area = {
        let mut query = world.query_filtered::<&bedtime_ui::layouts::InArea, With<EditorPanel>>();
        query.iter(world).next().map(|area| area.0)
    };
    // With no editor open: the largest area that isn't the debugger's own.
    let debugger_areas: Vec<Entity> = {
        let mut query = world.query_filtered::<&bedtime_ui::layouts::InArea, Or<(With<DebugPanel>, With<BreakpointsPanel>)>>();
        query.iter(world).map(|area| area.0).collect()
    };
    let other_area = || {
        let layouts = world.bedtime().layouts();
        let layout = layouts.active()?;
        let areas = world.get::<bedtime_ui::layouts::LayoutAreas>(layout)?.entities().to_vec();
        areas
            .into_iter()
            .filter(|area| !debugger_areas.contains(area))
            .filter_map(|area| {
                let rect = world.get::<bedtime_ui::layouts::Area>(area)?.rect();
                let size = (rect.max[0] - rect.min[0]) as i64 * (rect.max[1] - rect.min[1]) as i64;
                Some((area, size))
            })
            .max_by_key(|(_, size)| *size)
            .map(|(area, _)| area)
    };
    let place = editor_area.or_else(other_area).map_or(Placement::Largest, Placement::In);
    let options = PathOptions {
        line: Some((line as u32, 0)),
        place: Some(place),
        keep_focus: true,
        ..default()
    };
    let _ = world.bedtime_mut().open_path(file, options);
}

/// The backend's breakpoints follow the workspace's.
fn sync_breakpoints(world: &mut World) {
    let set = world.resource::<Breakpoints>().set();
    let mut debugger = world.resource_mut::<Debugger>();
    let Some(session) = debugger.session.as_mut().filter(|s| s.is_live()) else {
        return;
    };
    if session.sent != set {
        session.sent = set.clone();
        session.send(Command::Breakpoints(set));
    }
}

/// In the status bar while debugging: what, and where it's suspended.
fn status_item(world: &World, status: &mut bedtime_workbench::status::GlobalStatus) {
    let Some(session) = world.resource::<Debugger>().live() else {
        return;
    };
    let text = match &session.state {
        State::Starting => format!("Debug {}: starting…", session.title),
        State::Running => format!("Debug {}: running", session.title),
        State::Suspended { .. } => match session.current_frame() {
            Some(frame) if !frame.location.is_empty() => {
                format!("Debug {}: suspended at {}, {}", session.title, frame.name, frame.location)
            }
            _ => format!("Debug {}: suspended", session.title),
        },
        State::Finished { .. } => return,
    };
    status.icon(bedtime_ui::BuiltinIcon::Debug).text(text);
    if session.is_suspended() {
        status.tone(bedtime_workbench::status::Tone::Warning);
    }
}
