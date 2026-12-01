//! One nonblocking stdio owner. No detached pipe threads; idle I/O waits are at
//! most 100 ms even when a descendant holds a pipe or stdin is blocked.
//! On Windows, anonymous pipes cannot be polled, so small pipe threads feed one
//! channel that the owner waits on with the same 100 ms bound.
use crate::lsp::{Launch, MAX_FRAME_BYTES};
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};
#[cfg(unix)]
use std::{
    os::fd::{AsRawFd, RawFd},
    os::unix::{net::UnixStream, process::CommandExt},
};

const IO_BUDGET: usize = 256 * 1024;
const MAX_HEADER: usize = 64 * 1024;
pub(crate) const MAX_WRITE_BYTES: usize = 32 * 1024 * 1024;

/// Wakes the transport's owner when a command is queued.
#[cfg(unix)]
pub(crate) type Wake = UnixStream;

#[cfg(unix)]
pub(crate) fn wake_pair() -> io::Result<(Wake, Wake)> {
    let (wake, worker) = UnixStream::pair()?;
    wake.set_nonblocking(true)?;
    Ok((wake, worker))
}

/// Resolve `program` like the shell would, including rustup's usual home.
fn resolve_program(launch: &Launch) -> std::path::PathBuf {
    let mut program = std::path::PathBuf::from(&launch.config.program);
    // GUI launch environments often omit Cargo's bin directory. Preserve
    // rustup's dispatch filename; canonicalizing this proxy changes behavior.
    if launch.config.program == "rust-analyzer" {
        let path = launch
            .config
            .environment
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        let file = format!("rust-analyzer{}", std::env::consts::EXE_SUFFIX);
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        if !std::env::split_paths(&path).any(|p| p.join(&file).is_file())
            && let Some(home) = home
        {
            let candidate = std::path::PathBuf::from(home)
                .join(".cargo/bin")
                .join(&file);
            if candidate.is_file() {
                program = candidate;
            }
        }
    }
    program
}

/// The server's arguments, with `${cache}` as a folder of its own for this
/// server and root that outlives it: indexes there make the next start quick
/// (kotlin-lsp re-imports a Gradle build from scratch without one).
fn arguments(launch: &Launch) -> Vec<String> {
    if !launch
        .config
        .arguments
        .iter()
        .any(|a| a.contains("${cache}"))
    {
        return launch.config.arguments.clone();
    }
    let cache = free_folder(server_cache(&launch.config.name, &launch.root));
    let cache = cache.to_string_lossy().into_owned();
    launch
        .config
        .arguments
        .iter()
        .map(|a| a.replace("${cache}", &cache))
        .collect()
}

/// More of the environment for JetBrains' kotlin-lsp: a heap for the size
/// of the computer (its launcher's own is 2 GiB, which a large Gradle build
/// fills, slowing every answer), through its launcher's user VM options file
/// (`_VM_OPTIONS`, its `envVarBaseName` being empty). Not when one's set.
fn jvm_environment(launch: &Launch) -> Vec<(String, String)> {
    let jetbrains = launch.config.name == "kotlin-lsp"
        || launch.config.arguments.iter().any(|a| a.starts_with("--system-path"));
    if !jetbrains {
        return Vec::new();
    }
    let mut environment = Vec::new();
    // Its Gradle import runs on JAVA_HOME: the JDK the build asks for its
    // daemon, or the build logic it compiles is for another Java than the
    // build's own runs use (and they fail to load it, compiling it again).
    if let Some(jdk) = bedtime_host::build_jdk(&launch.root, &bedtime_host::Host::current()) {
        environment.push(("JAVA_HOME".to_owned(), jdk.to_string_lossy().into_owned()));
    }
    if launch.config.environment.contains_key("_VM_OPTIONS")
        || std::env::var_os("_VM_OPTIONS").is_some()
    {
        return environment;
    }
    let heap = bedtime_host::language_server_heap(bedtime_host::physical_memory());
    let file = server_cache(&launch.config.name, &launch.root).with_extension("vmoptions");
    // Its launcher runs it with Java assertions on (`-ea`) and two JIT
    // threads: a completion list then takes 1.9 s on a large Kotlin
    // Multiplatform build where it takes 0.2 s without (as IntelliJ runs).
    let compilers = std::thread::available_parallelism().map_or(4, |n| n.get() / 2).clamp(2, 8);
    let text = format!("-Xmx{heap}m
-da
-XX:CICompilerCount={compilers}
");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str())
        && std::fs::write(&file, &text).is_err()
    {
        return environment;
    }
    environment.push(("_VM_OPTIONS".to_owned(), file.to_string_lossy().into_owned()));
    environment
}

/// `folder`, or when another instance of the server has it (a second
/// window on the same folder, or one still exiting) `folder-2`, `folder-3`…:
/// kotlin-lsp refuses an instance folder whose `.app.lock` is held.
fn free_folder(folder: std::path::PathBuf) -> std::path::PathBuf {
    let free = |folder: &std::path::Path| {
        let _ = std::fs::create_dir_all(folder);
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join(".app.lock"))
        {
            // Unlocked again when the file closes.
            Ok(file) => file.try_lock().is_ok(),
            Err(_) => false,
        }
    };
    if free(&folder) {
        return folder;
    }
    let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    (2..10)
        .map(|n| folder.with_file_name(format!("{name}-{n}")))
        .find(|candidate| free(candidate))
        .unwrap_or(folder)
}

/// `<cache>/bed/servers/<server>/<root's name>-<hash of root>`.
pub(crate) fn server_cache(server: &str, root: &std::path::Path) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    let name: String = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let server: String = server
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    cache_directory()
        .join("servers")
        .join(server)
        .join(format!("{name}-{:016x}", hasher.finish()))
}

/// Where bEd keeps what it can rebuild: the platform's cache folder.
pub(crate) fn cache_directory() -> std::path::PathBuf {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        std::env::home_dir().map(|home| home.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("bed")
}

fn validate(launch: &Launch) -> Result<(), String> {
    launch.config.validate()?;
    if !launch.root.is_absolute() {
        return Err("Language server root must be absolute".into());
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) struct Transport {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    error: ChildStderr,
    wake: UnixStream,
    received: Inbox,
    writes: VecDeque<Vec<u8>>,
    written: usize,
    queued: usize,
    pub stderr: VecDeque<u8>,
    pub stderr_revision: u64,
}
#[cfg(unix)]
fn nonblocking(fd: RawFd) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}
#[cfg(unix)]
impl Transport {
    pub fn start(launch: &Launch, wake: UnixStream) -> Result<Self, String> {
        validate(launch)?;
        let program = resolve_program(launch);
        let mut child = Command::new(program)
            .args(arguments(launch))
            .envs(&launch.config.environment)
            .envs(jvm_environment(launch))
            .current_dir(&launch.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("{}: {e}", launch.config.program))?;
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let error = child.stderr.take().unwrap();
        let transport = Self {
            child,
            input,
            output,
            error,
            wake,
            received: Inbox::default(),
            writes: VecDeque::new(),
            written: 0,
            queued: 0,
            stderr: VecDeque::new(),
            stderr_revision: 0,
        };
        for fd in [
            transport.input.as_raw_fd(),
            transport.output.as_raw_fd(),
            transport.error.as_raw_fd(),
            transport.wake.as_raw_fd(),
        ] {
            nonblocking(fd)?;
        }
        Ok(transport)
    }
    pub fn send(&mut self, value: Value) -> Result<(), String> {
        let body = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        trace("->", &body);
        if body.len() > MAX_FRAME_BYTES {
            return Err("Encoded LSP message exceeds 16 MiB".into());
        }
        let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        frame.extend_from_slice(&body);
        if self.queued + frame.len() > MAX_WRITE_BYTES {
            return Err("Language server write backlog exceeds 32 MiB".into());
        }
        self.queued += frame.len();
        self.writes.push_back(frame);
        Ok(())
    }
    pub fn has_writes(&self) -> bool {
        !self.writes.is_empty()
    }
    pub fn process_id(&self) -> u32 {
        self.child.id()
    }
    pub fn exited(&self) -> Result<bool, String> {
        // Keep the leader's PID reserved until Drop has stopped the group.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        } < 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(unsafe { info.si_pid() } != 0)
    }
    pub fn pump(&mut self, timeout: Duration) -> Result<Vec<Value>, String> {
        let mut messages = Vec::new();
        while messages.len() < 64 {
            let Some(value) = decode(&mut self.received)? else {
                break;
            };
            messages.push(value);
        }
        let mut polls = [
            libc::pollfd {
                fd: self.wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.output.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.error.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.input.as_raw_fd(),
                events: if self.has_writes() { libc::POLLOUT } else { 0 },
                revents: 0,
            },
        ];
        let wait = if !messages.is_empty() {
            0
        } else {
            timeout.as_millis().min(100) as i32
        };
        let result = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as _, wait) };
        if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut bytes = [0; 8192];
        // Drain wake bytes and stderr with bounded work even for a noisy server.
        for _ in 0..32 {
            match self.wake.read(&mut bytes) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        for _ in 0..32 {
            match self.error.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    self.stderr.extend(&bytes[..n]);
                    self.stderr_revision = self.stderr_revision.wrapping_add(1);
                    while self.stderr.len() > 64 * 1024 {
                        self.stderr.pop_front();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        let mut used = 0;
        while let Some(frame) = self.writes.front() {
            let end = frame.len().min(self.written + IO_BUDGET - used);
            match self.input.write(&frame[self.written..end]) {
                Ok(0) => return Err("Language server stdin closed".into()),
                Ok(n) => {
                    self.written += n;
                    used += n;
                    if self.written == frame.len() {
                        self.queued -= frame.len();
                        self.writes.pop_front();
                        self.written = 0;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
            if used >= IO_BUDGET {
                break;
            }
        }
        // Decode after each read so several valid frames cannot overflow the
        // single-frame bound merely because they arrived together.
        for _ in 0..32 {
            match self.output.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => self.received.extend_from_slice(&bytes[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
            while messages.len() < 64 {
                let Some(value) = decode(&mut self.received)? else {
                    break;
                };
                messages.push(value);
            }
            if messages.len() >= 64 {
                break;
            }
        }
        while messages.len() < 64 {
            let Some(value) = decode(&mut self.received)? else {
                break;
            };
            messages.push(value);
        }
        Ok(messages)
    }
    pub fn stop(&mut self) {
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if self.exited().unwrap_or(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
#[cfg(unix)]
impl Drop for Transport {
    fn drop(&mut self) {
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}
#[cfg(windows)]
pub(crate) enum Signal {
    Wake,
    Output(Vec<u8>),
    Error(Vec<u8>),
    Written(io::Result<()>),
}

/// One end of a wake pair. The handle's end writes; the worker's end also
/// carries the receiver that every pipe thread reports to.
#[cfg(windows)]
pub(crate) struct Wake {
    sender: std::sync::mpsc::Sender<Signal>,
    receiver: Option<std::sync::mpsc::Receiver<Signal>>,
}

#[cfg(windows)]
impl Write for Wake {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.sender.send(Signal::Wake);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) fn wake_pair() -> io::Result<(Wake, Wake)> {
    let (sender, receiver) = std::sync::mpsc::channel();
    Ok((
        Wake {
            sender: sender.clone(),
            receiver: None,
        },
        Wake {
            sender,
            receiver: Some(receiver),
        },
    ))
}

#[cfg(windows)]
pub(crate) struct Transport {
    child: Child,
    signals: std::sync::mpsc::Receiver<Signal>,
    input: Option<std::sync::mpsc::Sender<Vec<u8>>>,
    /// Frames handed to the writer thread and not yet confirmed.
    in_flight: usize,
    received: Inbox,
    writes: VecDeque<Vec<u8>>,
    queued: usize,
    pub stderr: VecDeque<u8>,
    pub stderr_revision: u64,
}

#[cfg(windows)]
fn pipe_reader(
    mut pipe: impl Read + Send + 'static,
    sender: std::sync::mpsc::Sender<Signal>,
    wrap: fn(Vec<u8>) -> Signal,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("bed-lsp-pipe".into())
        .spawn(move || {
            let mut bytes = vec![0; 64 * 1024];
            loop {
                match pipe.read(&mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if sender.send(wrap(bytes[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .map(|_| ())
}

/// Put `child` in a job that ends when bEd does, however bEd ends: a server
/// left running would hold its instance folder (and its memory).
///
/// With `children_outside`, what the server starts isn't in the job: the
/// Kotlin server's Gradle import starts a Gradle daemon as its child, and
/// ending that with bEd (mid-import, as often as not) left it in Gradle's
/// registry as busy, so builds started more daemons, cold. A daemon ends
/// itself when idle. Only for a server that is its own process, not a
/// script's child, which would leave the job too.
#[cfg(windows)]
fn ends_with_app(child: &std::process::Child, children_outside: bool) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    // The jobs' handles stay open for bEd's life: Windows closes them when
    // bEd exits, and that ends what's in them.
    static JOB: OnceLock<usize> = OnceLock::new();
    static JOB_CHILDREN_OUTSIDE: OnceLock<usize> = OnceLock::new();
    let create = |flags: u32| {
        // SAFETY: plain calls; the limits structure is plain data that
        // outlives the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = flags;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            );
            job as usize
        }
    };
    let job = if children_outside {
        *JOB_CHILDREN_OUTSIDE.get_or_init(|| {
            create(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK)
        })
    } else {
        *JOB.get_or_init(|| create(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE))
    };
    if job != 0 {
        // SAFETY: the job handle is open for the process's life.
        unsafe { AssignProcessToJobObject(job as _, child.as_raw_handle()) };
    }
}

/// Whether the server is JetBrains' Kotlin server run as itself
/// (`intellij-server`), whose children are Gradle daemons.
#[cfg(windows)]
fn starts_gradle_daemons(program: &std::path::Path) -> bool {
    program
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("intellij-server"))
        && program
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
}

#[cfg(windows)]
impl Transport {
    pub fn start(launch: &Launch, mut wake: Wake) -> Result<Self, String> {
        validate(launch)?;
        let program = resolve_program(launch);
        let mut child = super::environment::hide_console(&mut Command::new(&program))
            .args(arguments(launch))
            .envs(&launch.config.environment)
            .envs(jvm_environment(launch))
            .current_dir(&launch.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", launch.config.program))?;
        ends_with_app(&child, starts_gradle_daemons(&program));
        let input: ChildStdin = child.stdin.take().unwrap();
        let output: ChildStdout = child.stdout.take().unwrap();
        let error: ChildStderr = child.stderr.take().unwrap();
        let signals = wake.receiver.take().ok_or("Wake receiver already taken")?;
        let sender = wake.sender.clone();
        let started = (|| {
            pipe_reader(output, sender.clone(), Signal::Output)?;
            pipe_reader(error, sender.clone(), Signal::Error)?;
            let (writes, frames) = std::sync::mpsc::channel::<Vec<u8>>();
            let mut input = input;
            std::thread::Builder::new()
                .name("bed-lsp-stdin".into())
                .spawn(move || {
                    for frame in frames {
                        let result = input.write_all(&frame).and_then(|()| input.flush());
                        let failed = result.is_err();
                        if sender.send(Signal::Written(result)).is_err() || failed {
                            break;
                        }
                    }
                })?;
            io::Result::Ok(writes)
        })();
        let input = match started {
            Ok(input) => input,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        };
        Ok(Self {
            child,
            signals,
            input: Some(input),
            in_flight: 0,
            received: Inbox::default(),
            writes: VecDeque::new(),
            queued: 0,
            stderr: VecDeque::new(),
            stderr_revision: 0,
        })
    }
    pub fn send(&mut self, value: Value) -> Result<(), String> {
        let body = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        trace("->", &body);
        if body.len() > MAX_FRAME_BYTES {
            return Err("Encoded LSP message exceeds 16 MiB".into());
        }
        let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        frame.extend_from_slice(&body);
        if self.queued + frame.len() > MAX_WRITE_BYTES {
            return Err("Language server write backlog exceeds 32 MiB".into());
        }
        self.queued += frame.len();
        self.writes.push_back(frame);
        Ok(())
    }
    pub fn process_id(&self) -> u32 {
        self.child.id()
    }
    pub fn exited(&mut self) -> Result<bool, String> {
        self.child
            .try_wait()
            .map(|status| status.is_some())
            .map_err(|e| e.to_string())
    }
    fn signal(&mut self, signal: Signal) -> Result<(), String> {
        match signal {
            Signal::Wake => {}
            Signal::Output(bytes) => self.received.extend_from_slice(&bytes),
            Signal::Error(bytes) => {
                self.stderr.extend(&bytes);
                self.stderr_revision = self.stderr_revision.wrapping_add(1);
                while self.stderr.len() > 64 * 1024 {
                    self.stderr.pop_front();
                }
            }
            Signal::Written(result) => {
                self.in_flight = self.in_flight.saturating_sub(1);
                result.map_err(|e| format!("Language server stdin: {e}"))?;
            }
        }
        Ok(())
    }
    pub fn pump(&mut self, timeout: Duration) -> Result<Vec<Value>, String> {
        let mut messages = Vec::new();
        let decode_into = |received: &mut Inbox, messages: &mut Vec<Value>| {
            while messages.len() < 64 {
                let Some(value) = decode(received)? else {
                    break;
                };
                messages.push(value);
            }
            Ok::<(), String>(())
        };
        decode_into(&mut self.received, &mut messages)?;
        // Hand queued frames to the writer thread, a bounded amount at a time.
        let mut used = 0;
        while used < IO_BUDGET
            && let Some(frame) = self.writes.pop_front()
        {
            used += frame.len();
            self.queued -= frame.len();
            let Some(input) = &self.input else {
                return Err("Language server stdin closed".into());
            };
            if input.send(frame).is_err() {
                self.input = None;
                return Err("Language server stdin closed".into());
            }
            self.in_flight += 1;
        }
        if messages.is_empty() {
            let wait = timeout.min(Duration::from_millis(100));
            match self.signals.recv_timeout(wait) {
                Ok(signal) => self.signal(signal)?,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            }
        }
        for _ in 0..256 {
            match self.signals.try_recv() {
                Ok(signal) => self.signal(signal)?,
                Err(_) => break,
            }
            if self.received.len() > MAX_FRAME_BYTES + MAX_HEADER {
                decode_into(&mut self.received, &mut messages)?;
                if messages.len() >= 64 {
                    break;
                }
            }
        }
        decode_into(&mut self.received, &mut messages)?;
        Ok(messages)
    }
    pub fn stop(&mut self) {
        self.input = None;
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if self.exited().unwrap_or(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
#[cfg(windows)]
impl Drop for Transport {
    fn drop(&mut self) {
        self.input = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
/// Bytes read from the server and not yet decoded. Messages are taken from
/// the front by moving an offset; the buffer is compacted once it's mostly
/// taken, not after every message (a burst of thousands of small messages
/// moved the whole buffer once per message).
#[derive(Default)]
struct Inbox {
    bytes: Vec<u8>,
    start: usize,
}

impl Inbox {
    fn extend_from_slice(&mut self, more: &[u8]) {
        if self.start > 0 && self.start * 2 >= self.bytes.len() {
            self.bytes.drain(..self.start);
            self.start = 0;
        }
        self.bytes.extend_from_slice(more);
    }

    fn len(&self) -> usize {
        self.bytes.len() - self.start
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
impl From<Vec<u8>> for Inbox {
    fn from(bytes: Vec<u8>) -> Self {
        Self { bytes, start: 0 }
    }
}

fn decode(inbox: &mut Inbox) -> Result<Option<Value>, String> {
    let bytes = &inbox.bytes[inbox.start..];
    let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
        if bytes.len() > MAX_HEADER {
            return Err("LSP header exceeds 64 KiB".into());
        }
        return Ok(None);
    };
    if end > MAX_HEADER {
        return Err("LSP header exceeds 64 KiB".into());
    }
    let header = std::str::from_utf8(&bytes[..end]).map_err(|_| "Invalid LSP header")?;
    let mut length = None;
    for line in header.split("\r\n") {
        let (key, value) = line.split_once(':').ok_or("Invalid LSP header field")?;
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err("Duplicate Content-Length".into());
            }
            let n = value.trim();
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Invalid Content-Length".into());
            }
            length = Some(n.parse::<usize>().map_err(|_| "Invalid Content-Length")?);
        }
        if key.eq_ignore_ascii_case("Content-Type") {
            let mut parts = value.trim().split(';').map(str::trim);
            if parts.next() != Some("application/vscode-jsonrpc") {
                return Err("Unsupported LSP content type".into());
            }
            for parameter in parts {
                if let Some(charset) = parameter.strip_prefix("charset=")
                    && charset != "utf-8"
                    && charset != "utf8"
                {
                    return Err("Unsupported LSP charset".into());
                }
            }
        }
    }
    let length = length.ok_or("Missing Content-Length")?;
    if length > MAX_FRAME_BYTES {
        return Err("LSP frame exceeds 16 MiB".into());
    }
    if bytes.len() < end + 4 + length {
        return Ok(None);
    }
    trace("<-", &bytes[end + 4..end + 4 + length]);
    let value: Value = serde_json::from_slice(&bytes[end + 4..end + 4 + length])
        .map_err(|e| format!("Invalid LSP JSON: {e}"))?;
    inbox.start += end + 4 + length;
    if inbox.start == inbox.bytes.len() {
        inbox.bytes.clear();
        inbox.start = 0;
    }
    let envelope = |v: &Value| v.is_object() && v["jsonrpc"] == "2.0";
    if !envelope(&value)
        && !value.as_array().is_some_and(|items| {
            !items.is_empty() && items.len() <= 256 && items.iter().all(envelope)
        })
    {
        return Err("Invalid LSP envelope".into());
    }
    Ok(Some(value))
}

/// With `BED_LSP_TRACE` naming a file, every message to and from every
/// language server is appended to it, one per line: for seeing what a server
/// actually answers.
fn trace(direction: &str, body: &[u8]) {
    use std::sync::{Mutex, OnceLock};
    static TRACE: OnceLock<Option<(Instant, Mutex<std::fs::File>)>> = OnceLock::new();
    let file = TRACE.get_or_init(|| {
        let path = std::env::var_os("BED_LSP_TRACE")?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path);
        file.ok().map(|file| (Instant::now(), Mutex::new(file)))
    });
    if let Some((start, file)) = file {
        let mut file = file.lock().unwrap();
        let at = start.elapsed().as_millis();
        let _ = writeln!(file, "{at:>8} {direction} {}", String::from_utf8_lossy(body));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_frames_preserve_utf8_and_enforce_bounds() {
        let body = br#"{"jsonrpc":"2.0","method":"x","params":"hello"}"#;
        let frame = [
            format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes(),
            body,
        ]
        .concat();
        for split in 0..frame.len() {
            let mut bytes = Inbox::from(frame[..split].to_vec());
            assert!(decode(&mut bytes).unwrap().is_none());
            bytes.extend_from_slice(&frame[split..]);
            assert_eq!(decode(&mut bytes).unwrap().unwrap()["method"], "x");
            assert!(bytes.is_empty());
        }
        for header in [
            "Content-Length: -1",
            "Content-Length: 16777217",
            "Content-Length: 1\r\nContent-Length: 1",
        ] {
            assert!(decode(&mut Inbox::from(format!("{header}\r\n\r\n").into_bytes())).is_err());
        }
    }
}
