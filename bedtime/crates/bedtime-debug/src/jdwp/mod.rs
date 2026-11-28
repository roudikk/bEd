//! Debugging a JVM program (Kotlin's, Java's) over JDWP, the wire protocol
//! a JVM's debug agent speaks: the program is started (by Gradle) with the
//! agent listening on a port and waiting, bEd connects, sets its
//! breakpoints, and lets it run.
//!
//! A breakpoint is in a file; the JVM knows classes. When a class compiled
//! from a file with breakpoints loads (a ClassPrepare event, asked for by
//! the file's name), each breakpoint's line is found in its methods' line
//! tables and a breakpoint set there; classes loaded already are looked at
//! when the breakpoint is set. Kotlin's file facades (`MainKt`), inner
//! classes and lambdas are all classes of their file's name.
//!
//! - `wire`: packets and values
//! - `events`: what the JVM reports
//! - `vm`: the commands, as calls
//! - `values`: variables shown as IntelliJ shows them, and watches
//! - `locations`: source lines and code, files and classes
//! - `expressions`: watch paths and breakpoint conditions
pub mod events;
pub mod expressions;
pub mod locations;
mod values;
mod vm;
pub mod wire;

use crate::session::{
    BreakpointSet, Command, Event, Frame, Input, LineBreakpoint, Link, Output, Thread, Variable,
};
use events::JvmEvent;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{BufRead, BufReader, Read},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};
use wire::{IdSizes, Location, Packet};

/// The program to start and debug: a command (Gradle, with its debug agent
/// on `port`) and where the project's sources are.
#[derive(Clone, Debug)]
pub struct JvmLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub port: u16,
    pub sources: PathBuf,
}

/// The agent option a JVM is started with to wait for bEd on `port`.
pub fn agent_option(port: u16) -> String {
    format!("-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:{port}")
}

/// A port nothing listens on now.
pub fn free_port() -> Option<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    listener.local_addr().ok().map(|address| address.port())
}

/// Classes steps don't stop in: IntelliJ's "Do not step into" defaults
/// (the JDK's, test frameworks'), and Kotlin's library, Gradle's test
/// worker and JetBrains' runtime.
const STEP_FILTERS: &[&str] = &[
    "java.*", "javax.*", "jdk.*", "sun.*", "com.sun.*", "kotlin.*", "kotlinx.*", "org.jetbrains.*",
    "com.jetbrains.*", "junit.*", "org.junit.*", "org.gradle.*", "worker.org.gradle.*",
];

/// Start a session: the program, then (once its agent listens) the
/// debugger, with `breakpoints`.
pub fn start(launch: JvmLaunch, breakpoints: BreakpointSet) -> Link {
    let (input, inputs) = channel::<Input<Packet>>();
    let (events, received) = channel();
    let link = Link::new(input.clone(), received);
    std::thread::Builder::new()
        .name("JDWP session".into())
        .spawn(move || {
            let result = run(launch, breakpoints, input, inputs, events.clone());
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

/// Pass a stream's lines on as output.
fn forward(stream: impl Read + Send + 'static, kind: Output, events: Sender<Event>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
            let text = String::from_utf8_lossy(&line).into_owned();
            if events.send(Event::Output(kind, text)).is_err() {
                return;
            }
            line.clear();
        }
    });
}

/// End `child` and what it started (Gradle's daemon keeps running; the
/// program it started is ended by the VM's Exit first).
pub fn end_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("taskkill");
        bedtime_host::hide_console(&mut command);
        let _ = command
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run(
    launch: JvmLaunch,
    breakpoints: BreakpointSet,
    input: Sender<Input<Packet>>,
    inputs: Receiver<Input<Packet>>,
    events: Sender<Event>,
) -> Result<Option<i64>, String> {
    let say = |text: String| {
        let _ = events.send(Event::Output(Output::Debugger, text));
    };
    say(format!("{} {}\n", launch.program, launch.args.join(" ")));
    let mut command = std::process::Command::new(&launch.program);
    bedtime_host::hide_console(&mut command);
    command
        .args(&launch.args)
        .current_dir(&launch.cwd)
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("{} couldn't start: {error}", launch.program))?;
    if let Some(stdout) = child.stdout.take() {
        forward(stdout, Output::Stdout, events.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        forward(stderr, Output::Stderr, events.clone());
    }
    // Until the program's agent listens (the build may take a while).
    let address: SocketAddr = ([127, 0, 0, 1], launch.port).into();
    let stream = loop {
        if let Ok(Some(status)) = child.try_wait() {
            return match status.code() {
                Some(0) => Ok(Some(0)),
                code => Err(format!(
                    "The run ended before the program started (exit code {})",
                    code.map_or("unknown".to_owned(), |c| c.to_string())
                )),
            };
        }
        while let Ok(Input::Command(command)) = inputs.try_recv() {
            if command == Command::Stop {
                end_tree(&mut child);
                return Ok(None);
            }
        }
        if let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(500))
            && wire::handshake(&mut stream).is_ok()
        {
            break stream;
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    stream.set_nodelay(true).ok();
    let mut reader = stream.try_clone().map_err(|error| error.to_string())?;
    std::thread::spawn(move || {
        loop {
            match wire::read_packet(&mut reader) {
                Ok(packet) => {
                    if input.send(Input::Wire(packet)).is_err() {
                        return;
                    }
                }
                Err(_) => {
                    let _ = input.send(Input::Closed(None));
                    return;
                }
            }
        }
    });
    let mut jvm = Jvm {
        stream,
        sizes: IdSizes::default(),
        next_id: 0,
        inputs,
        backlog: VecDeque::new(),
        events: events.clone(),
        depth: 0,
        cache: Cache::default(),
        sources: locations::Sources::new(launch.sources.clone()),
        breakpoints: HashMap::new(),
        prepare_requests: HashMap::new(),
        placed: HashMap::new(),
        classes: Vec::new(),
        step: None,
        run_to: None,
        thread: None,
        by_event: false,
        frames: HashMap::new(),
        next_frame: 0,
        refs: Vec::new(),
        started: false,
    };
    let result = jvm.session(launch.port, breakpoints);
    // The program, if it's still running, and the build that ran it.
    let _ = jvm.exit(1);
    let deadline = Instant::now() + Duration::from_secs(5);
    let code = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status.code().map(i64::from);
        }
        if Instant::now() >= deadline || result.as_ref().is_ok_and(|stopped| *stopped) {
            end_tree(&mut child);
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    result.map(|_| code)
}

/// What doesn't change while the VM runs.
#[derive(Default)]
pub(crate) struct Cache {
    signatures: HashMap<u64, String>,
    source_names: HashMap<u64, Option<String>>,
    methods: HashMap<u64, Vec<vm::Method>>,
    fields: HashMap<u64, Vec<vm::Field>>,
    superclasses: HashMap<u64, Option<u64>>,
    supertypes: HashMap<u64, HashSet<String>>,
    line_tables: HashMap<(u64, u64), Option<locations::LineTable>>,
    variable_tables: HashMap<(u64, u64), Option<Vec<vm::Local>>>,
    by_signature: HashMap<String, Option<u64>>,
}

/// What a variable's members are, by its reference (its index, from 1).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Members {
    Fields(u64),
    Array(u64),
    Collection(u64),
    Map(u64),
}

/// A breakpoint placed in the VM: its file and line, and its condition.
#[derive(Clone, Debug)]
struct Placed {
    file: PathBuf,
    line: usize,
    condition: Option<String>,
    /// A logpoint's message.
    log: Option<String>,
}

pub(crate) struct Jvm {
    stream: TcpStream,
    sizes: IdSizes,
    next_id: u32,
    inputs: Receiver<Input<Packet>>,
    /// What came while a reply was awaited.
    backlog: VecDeque<Input<Packet>>,
    events: Sender<Event>,
    /// Events handled inside a call (a class loaded while code ran).
    depth: u8,
    cache: Cache,
    sources: locations::Sources,
    breakpoints: HashMap<PathBuf, Vec<LineBreakpoint>>,
    /// Each file's ClassPrepare request.
    prepare_requests: HashMap<PathBuf, i32>,
    /// The VM's breakpoint requests: what each is for.
    placed: HashMap<i32, Placed>,
    /// Classes known loaded: tag, id, signature.
    classes: Vec<(u8, u64, String)>,
    step: Option<i32>,
    run_to: Option<i32>,
    /// The thread stopped in, and whether an event stopped it (code can run
    /// in it then: `toString()`).
    thread: Option<u64>,
    by_event: bool,
    /// Frames shown, by the handle bEd gives them: their thread and depth.
    /// (A frame's own id goes stale when code runs in its thread, as
    /// `toString()` does: it's asked for again each time.)
    frames: HashMap<u64, (u64, usize)>,
    next_frame: u64,
    refs: Vec<Members>,
    started: bool,
}

impl Jvm {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn say(&self, text: impl Into<String>) {
        self.emit(Event::Output(Output::Debugger, text.into()));
    }

    /// The session, connected: whether it was stopped (rather than the
    /// program ending).
    fn session(&mut self, port: u16, breakpoints: BreakpointSet) -> Result<bool, String> {
        self.sizes = self.id_sizes()?;
        let version = self.version().unwrap_or_default();
        self.say(format!(
            "Connected to the target VM, address: '127.0.0.1:{port}', transport: 'socket' ({version})\n"
        ));
        self.classes = self.all_classes()?;
        self.set_breakpoints(breakpoints)?;
        loop {
            let input = match self.backlog.pop_front() {
                Some(input) => input,
                None => match self.inputs.recv() {
                    Ok(input) => input,
                    Err(_) => return Ok(false),
                },
            };
            match input {
                Input::Wire(Packet::Command { set: 64, command: 100, data, .. }) => {
                    if self.handle_events(&data) {
                        return Ok(false);
                    }
                }
                Input::Wire(_) => {}
                Input::Closed(_) => {
                    self.say("Disconnected from the target VM\n");
                    return Ok(false);
                }
                Input::Command(Command::Stop) => return Ok(true),
                Input::Command(command) => {
                    if let Err(error) = self.command(command) {
                        self.say(format!("{error}\n"));
                    }
                }
            }
        }
    }

    /// Whether a composite event is only classes loaded.
    fn only_class_prepares(&self, data: &[u8]) -> bool {
        events::parse(data, self.sizes).is_ok_and(|(_, events)| {
            !events.is_empty() && events.iter().all(|e| matches!(e, JvmEvent::ClassPrepare { .. }))
        })
    }

    /// Handle a composite event: true when the VM has died.
    fn handle_events(&mut self, data: &[u8]) -> bool {
        let Ok((policy, list)) = events::parse(data, self.sizes) else {
            return false;
        };
        let mut stop: Option<(u64, String)> = None;
        let mut prepared_in = None;
        for event in list {
            match event {
                JvmEvent::VmStart { .. } => {}
                JvmEvent::VmDeath => {
                    self.say("Disconnected from the target VM\n");
                    return true;
                }
                JvmEvent::ClassPrepare {
                    thread,
                    class,
                    signature,
                    ..
                } => {
                    prepared_in = Some(thread);
                    let tag = if signature.starts_with('[') { 3 } else { 1 };
                    if !self.classes.iter().any(|(_, id, _)| *id == class) {
                        self.classes.push((tag, class, signature.clone()));
                    }
                    let files: Vec<PathBuf> = self.breakpoints.keys().cloned().collect();
                    for file in files {
                        if self.class_is_of(class, &signature, &file) {
                            let _ = self.place_in_class(&file, tag, class);
                        }
                    }
                }
                JvmEvent::Breakpoint { request, thread, .. } => {
                    if Some(request) == self.run_to {
                        let _ = self.clear_events(events::BREAKPOINT, request);
                        self.run_to = None;
                        stop = Some((thread, "Run to Cursor".into()));
                    } else if let Some(placed) = self.placed.get(&request).cloned() {
                        let hit = match &placed.condition {
                            Some(condition) => self.condition_holds(thread, condition, &placed),
                            None => true,
                        };
                        if hit && let Some(log) = &placed.log {
                            // A logpoint: its message, and on.
                            let text = self.log_message(thread, log);
                            self.say(format!("{text}\n"));
                        } else if hit && stop.is_none() {
                            stop = Some((thread, "Breakpoint".into()));
                        }
                    }
                }
                JvmEvent::Step { thread, .. } => {
                    stop = Some((thread, "Step".into()));
                }
                JvmEvent::Exception { thread, .. } => {
                    stop = Some((thread, "Exception".into()));
                }
                JvmEvent::Thread { .. } | JvmEvent::ClassUnload => {}
            }
        }
        if let Some((thread, reason)) = stop {
            if let Some(step) = self.step.take() {
                let _ = self.clear_events(events::SINGLE_STEP, step);
            }
            if let Some(run_to) = self.run_to.take() {
                let _ = self.clear_events(events::BREAKPOINT, run_to);
            }
            self.thread = Some(thread);
            self.by_event = true;
            if let Err(error) = self.stopped(thread, reason) {
                self.say(format!("{error}\n"));
            }
            return false;
        }
        // Nothing to stop for: on with it.
        let result = match (policy, prepared_in) {
            (vm::SUSPEND_THREAD, Some(thread)) => self.resume_thread(thread),
            (0, _) => Ok(()),
            _ => self.resume_all(),
        };
        if !self.started {
            self.started = true;
            self.emit(Event::Running);
        }
        if let Err(error) = result {
            self.say(format!("{error}\n"));
        }
        false
    }

    /// Whether `class` was compiled from `file`.
    fn class_is_of(&mut self, class: u64, signature: &str, file: &Path) -> bool {
        let Some(file_name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return false;
        };
        let package = self.sources.package(file);
        if locations::package_of_signature(signature) != package {
            return false;
        }
        self.source_name(class)
            .ok()
            .flatten()
            .is_some_and(|source| locations::class_of_file(signature, &source, &file_name, &package))
    }

    /// Put `file`'s breakpoints in `class`: at each line's code in each of
    /// its methods. The lines placed.
    fn place_in_class(&mut self, file: &Path, tag: u8, class: u64) -> Result<Vec<usize>, String> {
        let lines = self.breakpoints.get(file).cloned().unwrap_or_default();
        let methods = self.methods(class)?;
        let mut placed_lines = Vec::new();
        for method in methods {
            let Some(table) = self.line_table(class, method.id)? else {
                continue;
            };
            for breakpoint in &lines {
                let Some(index) = locations::index_of_line(&table, breakpoint.line as i32 + 1) else {
                    continue;
                };
                let location = Location {
                    tag,
                    class,
                    method: method.id,
                    index,
                };
                let request = self.request_events(events::BREAKPOINT, vm::SUSPEND_ALL, location_only(self.sizes, &location))?;
                self.placed.insert(
                    request,
                    Placed {
                        file: file.to_owned(),
                        line: breakpoint.line,
                        condition: breakpoint.condition.clone(),
                        log: breakpoint.log.clone(),
                    },
                );
                placed_lines.push(breakpoint.line);
            }
        }
        Ok(placed_lines)
    }

    /// The breakpoints are now `set`: each changed file's are cleared and
    /// placed again, in its loaded classes and the ones to come.
    fn set_breakpoints(&mut self, set: BreakpointSet) -> Result<(), String> {
        let next: HashMap<PathBuf, Vec<LineBreakpoint>> = set.into_iter().collect();
        let mut files: Vec<PathBuf> = self.breakpoints.keys().cloned().collect();
        files.extend(next.keys().filter(|file| !self.breakpoints.contains_key(*file)).cloned());
        let mut unverified = Vec::new();
        let mut refreshed = false;
        for file in files {
            let lines = next.get(&file).cloned().unwrap_or_default();
            if self.breakpoints.get(&file) == Some(&lines) {
                continue;
            }
            // Off with the file's old ones.
            let old: Vec<i32> = self
                .placed
                .iter()
                .filter(|(_, placed)| placed.file == file)
                .map(|(id, _)| *id)
                .collect();
            for id in old {
                self.placed.remove(&id);
                let _ = self.clear_events(events::BREAKPOINT, id);
            }
            if lines.is_empty() {
                self.breakpoints.remove(&file);
                if let Some(id) = self.prepare_requests.remove(&file) {
                    let _ = self.clear_events(events::CLASS_PREPARE, id);
                }
                continue;
            }
            self.breakpoints.insert(file.clone(), lines.clone());
            if !self.prepare_requests.contains_key(&file) {
                let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut modifiers = wire::Writer::new(self.sizes);
                // SourceNameMatch.
                modifiers.u8(12).string(&name);
                let id = self.request_events(events::CLASS_PREPARE, vm::SUSPEND_THREAD, (1, modifiers.bytes))?;
                self.prepare_requests.insert(file.clone(), id);
                // Classes loaded since they were listed.
                if !refreshed && self.started {
                    self.classes = self.all_classes()?;
                    refreshed = true;
                }
            }
            let package = self.sources.package(&file);
            let prefix = match package.is_empty() {
                true => "L".to_owned(),
                false => format!("L{}/", package.replace('.', "/")),
            };
            let candidates: Vec<(u8, u64, String)> = self
                .classes
                .iter()
                .filter(|(_, _, signature)| {
                    signature.starts_with(&prefix) && !signature[prefix.len()..].contains('/')
                })
                .cloned()
                .collect();
            let mut found_class = false;
            let mut placed = HashSet::new();
            for (tag, class, signature) in candidates {
                if self.class_is_of(class, &signature, &file) {
                    found_class = true;
                    placed.extend(self.place_in_class(&file, tag, class)?);
                }
            }
            if found_class {
                unverified.extend(
                    lines
                        .iter()
                        .filter(|breakpoint| !placed.contains(&breakpoint.line))
                        .map(|breakpoint| (file.clone(), breakpoint.line)),
                );
            }
        }
        self.emit(Event::Unverified(unverified));
        Ok(())
    }

    /// Stopped in `thread`: the threads, its frames, the top frame's
    /// variables.
    fn stopped(&mut self, thread: u64, reason: String) -> Result<(), String> {
        self.refs.clear();
        let mut threads = Vec::new();
        for id in self.all_threads()? {
            let name = self.thread_name(id).unwrap_or_else(|_| "thread".into());
            let state = match self.thread_status(id) {
                Ok((1, _)) => "RUNNING",
                Ok((2, _)) => "SLEEPING",
                Ok((3, _)) => "MONITOR",
                Ok((4, _)) => "WAIT",
                Ok((0, _)) => "ZOMBIE",
                _ => "",
            };
            threads.push(Thread {
                id,
                name,
                state: state.to_owned(),
            });
        }
        // As IntelliJ lists them: the stopped thread first, then by name.
        threads.sort_by_key(|t| (t.id != thread, t.name.to_lowercase()));
        self.emit(Event::Stopped {
            reason,
            thread,
            threads,
        });
        let frames = self.frames_of(thread)?;
        let top = frames.first().map(|frame| frame.id);
        self.emit(Event::Frames { thread, frames });
        if let Some(frame) = top {
            let variables = self.locals(frame).unwrap_or_else(|error| vec![Variable::leaf("", error, "")]);
            self.emit(Event::Locals { frame, variables });
        }
        Ok(())
    }

    /// A handle for the frame `depth` deep in `thread`.
    pub(super) fn frame_handle(&mut self, thread: u64, depth: usize) -> u64 {
        self.next_frame += 1;
        self.frames.insert(self.next_frame, (thread, depth));
        self.next_frame
    }

    /// Frame `handle` now: its thread, its id and its location.
    pub(super) fn frame(&mut self, handle: u64) -> Result<(u64, u64, Location), String> {
        let (thread, depth) = *self.frames.get(&handle).ok_or("That frame is gone")?;
        let (id, location) = *self.thread_frames(thread)?.get(depth).ok_or("That frame is gone")?;
        Ok((thread, id, location))
    }

    fn frames_of(&mut self, thread: u64) -> Result<Vec<Frame>, String> {
        let mut frames = Vec::new();
        for (depth, (_, location)) in self.thread_frames(thread)?.into_iter().enumerate() {
            let id = self.frame_handle(thread, depth);
            let signature = self.signature(location.class)?;
            let (_, simple) = locations::class_name(&signature);
            let package = locations::package_of_signature(&signature);
            let method = self
                .methods(location.class)?
                .into_iter()
                .find(|method| method.id == location.method)
                .map(|method| method.name)
                .unwrap_or_else(|| "?".into());
            let line = self
                .line_table(location.class, location.method)?
                .and_then(|table| locations::line_of_index(&table, location.index))
                .filter(|line| *line > 0);
            let source = self.source_name(location.class)?;
            let file = source.as_deref().and_then(|source| self.sources.file_of(&signature, source));
            let package = if package.is_empty() { String::new() } else { format!(" ({package})") };
            frames.push(Frame {
                id,
                name: match line {
                    Some(line) => format!("{method}:{line}"),
                    None => method,
                },
                location: format!("{simple}{package}"),
                file,
                line: line.map(|line| line as usize - 1),
            });
        }
        Ok(frames)
    }

    /// Step `depth` (0 into, 1 over, 2 out) by a line, in the thread stopped
    /// in.
    fn step(&mut self, depth: i32) -> Result<(), String> {
        let thread = self.thread.ok_or("Not stopped")?;
        let mut modifiers = wire::Writer::new(self.sizes);
        // Step: the thread, by line, `depth`.
        modifiers.u8(10).object(thread).i32(1).i32(depth);
        for filter in STEP_FILTERS {
            // ClassExclude.
            modifiers.u8(6).string(filter);
        }
        let count = 1 + STEP_FILTERS.len() as i32;
        let request = self.request_events(events::SINGLE_STEP, vm::SUSPEND_ALL, (count, modifiers.bytes))?;
        self.step = Some(request);
        self.resume()
    }

    fn resume(&mut self) -> Result<(), String> {
        self.refs.clear();
        self.frames.clear();
        self.thread = None;
        self.by_event = false;
        self.emit(Event::Running);
        self.resume_all().map_err(Into::into)
    }

    fn command(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Breakpoints(set) => self.set_breakpoints(set),
            Command::Resume => self.resume(),
            Command::Pause => {
                self.suspend_all()?;
                let threads = self.all_threads()?;
                let mut main = None;
                for thread in &threads {
                    if self.thread_name(*thread).is_ok_and(|name| name == "main" || name.starts_with("AWT-EventQueue")) {
                        main = main.or(Some(*thread));
                    }
                }
                let Some(thread) = main.or(threads.first().copied()) else {
                    return Ok(());
                };
                self.thread = Some(thread);
                self.by_event = false;
                self.stopped(thread, "Paused".into())
            }
            Command::StepOver => self.step(1),
            Command::StepInto => self.step(0),
            Command::StepOut => self.step(2),
            Command::RunTo { file, line } => {
                let mut placed = None;
                let classes = self.classes.clone();
                'classes: for (tag, class, signature) in classes {
                    if !self.class_is_of(class, &signature, &file) {
                        continue;
                    }
                    for method in self.methods(class)? {
                        if let Some(table) = self.line_table(class, method.id)?
                            && let Some(index) = locations::index_of_line(&table, line as i32 + 1)
                        {
                            placed = Some(Location {
                                tag,
                                class,
                                method: method.id,
                                index,
                            });
                            break 'classes;
                        }
                    }
                }
                let location = placed.ok_or("There's no code to run to on that line")?;
                let mut modifiers = location_only(self.sizes, &location);
                // Count 1: once.
                modifiers.0 += 1;
                let mut count = wire::Writer::new(self.sizes);
                count.u8(1).i32(1);
                modifiers.1.extend(count.bytes);
                self.run_to = Some(self.request_events(events::BREAKPOINT, vm::SUSPEND_ALL, modifiers)?);
                self.resume()
            }
            Command::Frames { thread } => {
                let frames = self.frames_of(thread)?;
                self.emit(Event::Frames { thread, frames });
                Ok(())
            }
            Command::Locals { frame } => {
                let variables = self.locals(frame)?;
                self.emit(Event::Locals { frame, variables });
                Ok(())
            }
            Command::Children { reference } => {
                let variables = self.children(reference)?;
                self.emit(Event::Children { reference, variables });
                Ok(())
            }
            Command::Evaluate { id, expression, frame } => {
                let result = match frame {
                    Some(frame) => self.evaluate(frame, &expression),
                    None => Err("Not stopped".into()),
                };
                self.emit(Event::Evaluated { id, result });
                Ok(())
            }
            Command::Stop => Ok(()),
        }
    }
}

/// A LocationOnly modifier: its count (1) and bytes.
fn location_only(sizes: IdSizes, location: &Location) -> (i32, Vec<u8>) {
    let mut writer = wire::Writer::new(sizes);
    writer.u8(7).location(location);
    (1, writer.bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_agent_waits_on_the_port_given() {
        assert_eq!(
            super::agent_option(5005),
            "-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:5005"
        );
        assert!(super::free_port().is_some());
    }
}
