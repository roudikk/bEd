//! A local command transport. Plugin owners register helper names and handle
//! their own arguments in the GUI; this module knows no panel identities.
//!
//! Each connection sends one newline-terminated JSON request and receives one
//! JSON acknowledgement. The UI polls nonblocking sockets, so an incomplete or
//! unresponsive command cannot stop rendering. Paths are encoded as Unix bytes
//! rather than strings to preserve names that are not UTF-8.
//!
//! Unix: a socket in a private directory, beside symlinks to the executable
//! named for each alias. Windows: a loopback TCP socket whose clients first
//! send a per-session secret, beside `+alias.cmd` (cmd, PowerShell) and
//! extensionless `+alias` (Git Bash) scripts that run the executable with
//! `--bedterm-helper +alias`; paths travel as UTF-8.

use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(windows)]
use std::net::{TcpListener as Listener, TcpStream as Stream};
#[cfg(unix)]
use std::os::unix::{
    fs::{DirBuilderExt, PermissionsExt, symlink},
    net::{UnixListener as Listener, UnixStream as Stream},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SOCKET_ENV: &str = "BEDTERM_SOCKET";
pub const PANE_ENV: &str = "BEDTERM_PANE";
/// The argument a helper script passes before its alias, where the alias
/// can't be the executable's own name (Windows).
pub const HELPER_ARGUMENT: &str = "--bedterm-helper";

const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_PATHS: usize = 64;
const MAX_CLIENTS: usize = 32;
const ACCEPTS_PER_POLL: usize = 16;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(3);
// Application handlers may await background file reads/workspace validation.
// Only the helper process waits; GUI sockets remain nonblocking and bounded.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ERROR_CHARS: usize = 1024;
const MAX_PANE_BYTES: usize = 128;
#[cfg(test)]
const HELPERS: &[&str] = &["+custom", "+alias"];
static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

/// An OS string as wire bytes: its own bytes on Unix, UTF-8 on Windows.
fn os_bytes(value: &OsStr) -> io::Result<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(value.as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        value.to_str().map(|text| text.as_bytes().to_vec()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "The name isn't valid Unicode")
        })
    }
}

/// Wire bytes as an OS string (`os_bytes`'s inverse).
pub(crate) fn os_string(bytes: Vec<u8>) -> Result<OsString, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes)
            .map(OsString::from)
            .map_err(|_| "terminal shell command names must be UTF-8".into())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Invoke {
        alias: String,
        arguments: Vec<Vec<u8>>,
        directory: PathBuf,
        pane: Option<String>,
    },
    Open {
        paths: Vec<PathBuf>,
        pane: Option<String>,
    },
    Workspace {
        root: PathBuf,
        pane: Option<String>,
    },
    Ducky {
        pane: Option<String>,
    },
}

/// The compatibility boundary normalizes historic commands into registered
/// aliases before any plugin dispatch occurs.
#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub alias: String,
    pub arguments: Vec<Vec<u8>>,
    pub directory: PathBuf,
    pub pane: Option<String>,
}
impl Request {
    pub fn into_invocation(self) -> Invocation {
        match self {
            Self::Invoke {
                alias,
                arguments,
                directory,
                pane,
            } => Invocation {
                alias,
                arguments,
                directory,
                pane,
            },
            Self::Open { paths, pane } => Invocation {
                alias: "+open".into(),
                arguments: paths
                    .into_iter()
                    .filter_map(|path| os_bytes(path.as_os_str()).ok())
                    .collect(),
                directory: PathBuf::from("/"),
                pane,
            },
            Self::Workspace { root, pane } => Invocation {
                alias: "+workspace".into(),
                arguments: Vec::new(),
                directory: root,
                pane,
            },
            Self::Ducky { pane } => Invocation {
                alias: "+ducky".into(),
                arguments: Vec::new(),
                directory: PathBuf::from("/"),
                pane,
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
enum WireRequest {
    Invoke {
        alias: String,
        arguments: Vec<Vec<u8>>,
        directory: Vec<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
    },
    Open {
        paths: Vec<Vec<u8>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
    },
    Workspace {
        root: Vec<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
    },
    Ducky {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    error: Option<String>,
}

struct PrivateDirectory(PathBuf);

impl PrivateDirectory {
    fn new() -> io::Result<Self> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for _ in 0..32 {
            let nonce = timestamp ^ u128::from(NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(format!("bt-{:x}-{nonce:x}", std::process::id()));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = DirBuilder::new();
            #[cfg(unix)]
            builder.mode(0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a private terminal shell command socket directory",
        ))
    }

    fn socket_path(&self) -> PathBuf {
        self.0.join("socket")
    }
}

impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.socket_path());
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::remove_dir(&self.0);
    }
}

/// A single application's private command socket. Dropping it removes the socket.
pub struct Bridge {
    listener: Listener,
    clients: Vec<Client>,
    /// The endpoint shells are given: the socket's path, or on Windows
    /// `127.0.0.1:<port>/<secret>`.
    socket_path: PathBuf,
    /// What a Windows client sends first, proving it was given the endpoint.
    #[cfg(windows)]
    secret: String,
    // Keep this last so the sockets are closed before their directory is removed.
    _directory: PrivateDirectory,
}

impl Bridge {
    pub fn new() -> io::Result<Self> {
        Self::with_aliases(std::iter::empty::<&str>())
    }

    /// Generate helpers only for the installed host command registrations.
    pub fn with_aliases(aliases: impl IntoIterator<Item = impl AsRef<str>>) -> io::Result<Self> {
        let directory = PrivateDirectory::new()?;
        let executable = std::env::current_exe()?;
        let mut names = std::collections::HashSet::new();
        for helper in aliases {
            let helper = helper.as_ref();
            validate_alias(helper)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            if !names.insert(helper.to_owned()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Duplicate shell helper alias",
                ));
            }
            write_helper(&executable, &directory.0, helper)?;
        }
        #[cfg(unix)]
        {
            let socket_path = directory.socket_path();
            let listener = Listener::bind(&socket_path)?;
            fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(Self {
                listener,
                clients: Vec::new(),
                socket_path,
                _directory: directory,
            })
        }
        #[cfg(windows)]
        {
            let listener = Listener::bind(("127.0.0.1", 0))?;
            listener.set_nonblocking(true)?;
            let secret = secret();
            let socket_path = PathBuf::from(format!("{}/{secret}", listener.local_addr()?));
            Ok(Self {
                listener,
                clients: Vec::new(),
                socket_path,
                secret,
                _directory: directory,
            })
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Prepend this directory to shell PATH to expose the private shell helpers.
    pub fn helper_directory(&self) -> &Path {
        &self._directory.0
    }

    /// Correlations whose clients are still waiting for an operation result.
    pub fn pending_requests(&self) -> impl Iterator<Item = u64> + '_ {
        self.clients.iter().filter_map(|client| client.pending)
    }

    /// Poll once per frame. Handler failures are returned to the requesting CLI.
    /// Malformed, disconnected, and timed-out clients are handled independently;
    /// only listener errors are returned to the application.
    pub fn poll(
        &mut self,
        mut handler: impl FnMut(Request) -> Result<(), String>,
    ) -> io::Result<()> {
        self.poll_clients(
            &mut |request| Dispatch::Complete(handler(request)),
            &mut |_| None,
        )
    }

    /// Accept commands without blocking the UI, then acknowledge their actual
    /// operation result. The application owns the returned correlation number.
    pub fn poll_deferred(
        &mut self,
        mut handler: impl FnMut(Request) -> Result<u64, String>,
        mut completion: impl FnMut(u64) -> Option<Result<(), String>>,
    ) -> io::Result<()> {
        self.poll_clients(
            &mut |request| match handler(request) {
                Ok(id) => Dispatch::Pending(id),
                Err(error) => Dispatch::Complete(Err(error)),
            },
            &mut completion,
        )
    }

    fn poll_clients(
        &mut self,
        handler: &mut impl FnMut(Request) -> Dispatch,
        completion: &mut impl FnMut(u64) -> Option<Result<(), String>>,
    ) -> io::Result<()> {
        for _ in 0..ACCEPTS_PER_POLL {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.clients.len() < MAX_CLIENTS && stream.set_nonblocking(true).is_ok() {
                        #[cfg(unix)]
                        self.clients.push(Client::new(stream));
                        #[cfg(windows)]
                        self.clients
                            .push(Client::new(stream, Some(self.secret.clone())));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        self.clients
            .retain_mut(|client| client.poll(handler, completion));
        Ok(())
    }
}

enum Dispatch {
    Complete(Result<(), String>),
    Pending(u64),
}

struct Client {
    stream: Stream,
    /// The secret its first line must be, until it has been (Windows).
    #[cfg(windows)]
    secret: Option<String>,
    input: Vec<u8>,
    output: Option<Vec<u8>>,
    written: usize,
    deadline: Instant,
    pending: Option<u64>,
}

impl Client {
    fn new(stream: Stream, #[cfg(windows)] secret: Option<String>) -> Self {
        Self {
            stream,
            #[cfg(windows)]
            secret,
            input: Vec::new(),
            output: None,
            written: 0,
            deadline: Instant::now() + CLIENT_TIMEOUT,
            pending: None,
        }
    }

    fn reply(&mut self, result: Result<(), String>) {
        let reply = Reply {
            error: result
                .err()
                .map(|error| error.chars().take(MAX_ERROR_CHARS).collect()),
        };
        // Reply contains only a bounded string and cannot fail JSON serialization.
        let mut bytes = serde_json::to_vec(&reply).expect("serialize bridge acknowledgement");
        bytes.push(b'\n');
        self.output = Some(bytes);
        self.input.clear();
        self.pending = None;
    }

    /// Returns whether this connection needs another frame.
    fn poll(
        &mut self,
        handler: &mut impl FnMut(Request) -> Dispatch,
        completion: &mut impl FnMut(u64) -> Option<Result<(), String>>,
    ) -> bool {
        if Instant::now() >= self.deadline {
            return false;
        }

        if let Some(id) = self.pending
            && let Some(result) = completion(id)
        {
            self.reply(result);
        }

        if self.output.is_none() && self.pending.is_none() {
            let mut chunk = [0_u8; 4096];
            // Bound the work even when a client continuously writes or signals
            // interrupt reads. At most one bounded request is handled per client.
            for _ in 0..32 {
                match self.stream.read(&mut chunk) {
                    Ok(0) => {
                        if self.input.is_empty() {
                            return false;
                        }
                        self.reply(Err("incomplete terminal shell command request".into()));
                        break;
                    }
                    Ok(count) => {
                        self.input.extend_from_slice(&chunk[..count]);
                        #[cfg(windows)]
                        if let Some(secret) = &self.secret {
                            let Some(end) = self.input.iter().position(|&byte| byte == b'\n')
                            else {
                                if self.input.len() > MAX_PANE_BYTES {
                                    return false;
                                }
                                continue;
                            };
                            // A stranger on the loopback gets no answer at all.
                            if self.input[..end] != *secret.as_bytes() {
                                return false;
                            }
                            self.input.drain(..=end);
                            self.secret = None;
                        }
                        if let Some(end) = self.input.iter().position(|&byte| byte == b'\n') {
                            match decode_request(&self.input[..end]) {
                                Ok(request) => match handler(request) {
                                    Dispatch::Complete(result) => self.reply(result),
                                    Dispatch::Pending(id) => {
                                        self.pending = Some(id);
                                        self.input.clear();
                                        self.deadline = Instant::now() + COMMAND_TIMEOUT;
                                    }
                                },
                                Err(error) => self.reply(Err(error)),
                            }
                            break;
                        }
                        if self.input.len() > MAX_MESSAGE_BYTES {
                            self.reply(Err("terminal shell command request is too large".into()));
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return false,
                }
            }
        }

        if let Some(output) = &self.output {
            for _ in 0..8 {
                match self.stream.write(&output[self.written..]) {
                    Ok(0) => return false,
                    Ok(count) => {
                        self.written += count;
                        if self.written == output.len() {
                            return false;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return false,
                }
            }
        }
        true
    }
}

fn decode_request(bytes: &[u8]) -> Result<Request, String> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err("terminal shell command request is too large".into());
    }
    match serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid terminal shell command request: {error}"))?
    {
        WireRequest::Invoke {
            alias,
            arguments,
            directory,
            pane,
        } => {
            validate_alias(&alias)?;
            validate_pane(pane.as_deref())?;
            if arguments.len() > MAX_PATHS || arguments.iter().any(|argument| argument.contains(&0))
            {
                return Err(
                    "Invalid shell arguments: at most 64 NUL-free arguments are allowed".into(),
                );
            }
            Ok(Request::Invoke {
                alias,
                arguments,
                directory: decode_path(directory)?,
                pane,
            })
        }
        WireRequest::Open { paths, pane } => {
            validate_pane(pane.as_deref())?;
            if paths.is_empty() || paths.len() > MAX_PATHS {
                return Err(format!("open requires between 1 and {MAX_PATHS} paths"));
            }
            let paths = paths
                .into_iter()
                .map(decode_path)
                .collect::<Result<_, _>>()?;
            Ok(Request::Open { paths, pane })
        }
        WireRequest::Workspace { root, pane } => {
            validate_pane(pane.as_deref())?;
            Ok(Request::Workspace {
                root: decode_path(root)?,
                pane,
            })
        }
        WireRequest::Ducky { pane } => {
            validate_pane(pane.as_deref())?;
            Ok(Request::Ducky { pane })
        }
    }
}

fn decode_path(bytes: Vec<u8>) -> Result<PathBuf, String> {
    if bytes.contains(&0) {
        return Err(
            "terminal shell command paths must be absolute and contain no NUL bytes".into(),
        );
    }
    let path = PathBuf::from(os_string(bytes)?);
    if !path.is_absolute() {
        return Err(
            "terminal shell command paths must be absolute and contain no NUL bytes".into(),
        );
    }
    Ok(path)
}

/// Validate an executable helper name at registration and protocol boundaries.
pub fn validate_alias(alias: &str) -> Result<(), String> {
    if alias.strip_prefix('+').is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 63
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }) {
        Ok(())
    } else {
        Err("Invalid shell helper alias".into())
    }
}

fn validate_pane(pane: Option<&str>) -> Result<(), String> {
    if pane.is_some_and(|pane| {
        pane.is_empty() || pane.len() > MAX_PANE_BYTES || pane.as_bytes().contains(&0)
    }) {
        return Err("invalid terminal shell command pane token".into());
    }
    Ok(())
}

fn resolve_paths(base: &Path, paths: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("open requires between 1 and {MAX_PATHS} paths"),
        ));
    }
    paths
        .into_iter()
        .map(|path| {
            let absolute = if path.is_absolute() {
                path
            } else {
                base.join(path)
            };
            absolute.canonicalize().map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", absolute.display()))
            })
        })
        .collect()
}

fn encode_request(paths: Vec<PathBuf>, pane: Option<String>) -> io::Result<Vec<u8>> {
    encode_wire_request(WireRequest::Open {
        paths: paths
            .into_iter()
            .map(|path| os_bytes(path.as_os_str()))
            .collect::<io::Result<_>>()?,
        pane,
    })
}

fn encode_wire_request(request: WireRequest) -> io::Result<Vec<u8>> {
    let pane = match &request {
        WireRequest::Invoke { pane, .. }
        | WireRequest::Open { pane, .. }
        | WireRequest::Workspace { pane, .. }
        | WireRequest::Ducky { pane } => pane,
    };
    validate_pane(pane.as_deref())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let mut bytes = serde_json::to_vec(&request).map_err(io::Error::other)?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "terminal shell command request is too large",
        ));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// Forward bytes without interpreting plugin arguments or touching project files.
pub fn invoke(
    alias: &str,
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
) -> io::Result<()> {
    validate_alias(alias).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let arguments = arguments
        .into_iter()
        .map(|argument| os_bytes(&argument))
        .collect::<io::Result<Vec<_>>>()?;
    if arguments.len() > MAX_PATHS || arguments.iter().any(|argument| argument.contains(&0)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid shell argument bytes",
        ));
    }
    send_request(encode_wire_request(WireRequest::Invoke {
        alias: alias.into(),
        arguments,
        directory: os_bytes(std::env::current_dir()?.as_os_str())?,
        pane: shell_pane()?,
    })?)
}

/// Ask the instance that spawned this shell to open existing files.
///
/// Relative paths are resolved in the caller's current directory, so `cd` in a
/// shell works independently of the application's original working directory.
pub fn open(paths: Vec<PathBuf>) -> io::Result<()> {
    let paths = resolve_paths(&std::env::current_dir()?, paths)?;
    send_request(encode_request(paths, shell_pane()?)?)
}

/// Promote this shell's window to an editor workspace at its current directory.
pub fn workspace() -> io::Result<()> {
    send_request(encode_wire_request(WireRequest::Workspace {
        root: os_bytes(std::env::current_dir()?.as_os_str())?,
        pane: shell_pane()?,
    })?)
}

/// Reveal the hidden Ducky mascot in the instance that spawned this shell.
pub fn ducky() -> io::Result<()> {
    send_request(encode_wire_request(WireRequest::Ducky {
        pane: shell_pane()?,
    })?)
}

fn shell_pane() -> io::Result<Option<String>> {
    match std::env::var(PANE_ENV) {
        Ok(pane) => Ok(Some(pane)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "BEDTERM_PANE is not UTF-8",
        )),
    }
}

fn send_request(request: Vec<u8>) -> io::Result<()> {
    let socket = std::env::var_os(SOCKET_ENV).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "BEDTERM_SOCKET is not set; run this command from a shell inside a bEd terminal",
        )
    })?;
    let connected = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("could not connect to terminal shell command: {error}"),
        )
    };
    #[cfg(unix)]
    let mut stream = Stream::connect(PathBuf::from(socket)).map_err(connected)?;
    #[cfg(windows)]
    let mut stream = {
        let endpoint = socket.to_str().unwrap_or_default();
        let (address, secret) = endpoint.split_once('/').ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "BEDTERM_SOCKET is malformed")
        })?;
        let mut stream = Stream::connect(address).map_err(connected)?;
        stream.write_all(format!("{secret}\n").as_bytes())?;
        stream
    };
    stream.set_read_timeout(Some(COMMAND_TIMEOUT))?;
    stream.set_write_timeout(Some(COMMAND_TIMEOUT))?;
    stream.write_all(&request)?;
    read_reply(stream)
}

/// The executable's helper for `alias` in `directory`: a symlink to it named
/// for the alias on Unix; scripts that run it with the alias on Windows.
fn write_helper(executable: &Path, directory: &Path, alias: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        symlink(executable, directory.join(alias))
    }
    #[cfg(windows)]
    {
        let exe = executable.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "The app's path isn't Unicode")
        })?;
        // cmd and PowerShell find `+alias.cmd` on PATH.
        fs::write(
            directory.join(format!("{alias}.cmd")),
            format!("@\"{exe}\" {HELPER_ARGUMENT} {alias} %*\r\n"),
        )?;
        // Git Bash and MSYS shells run an extensionless script.
        fs::write(
            directory.join(alias),
            format!(
                "#!/bin/sh\nexec \"{}\" {HELPER_ARGUMENT} {alias} \"$@\"\n",
                exe.replace('\\', "/")
            ),
        )
    }
}

/// A random secret for the loopback endpoint.
#[cfg(windows)]
fn secret() -> String {
    use std::hash::{BuildHasher, Hasher};
    // Each RandomState is seeded from the system's random source.
    let mut secret = String::new();
    for index in 0..4u64 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(index ^ u64::from(std::process::id()));
        hasher.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        secret.push_str(&format!("{:016x}", hasher.finish()));
    }
    secret
}

fn read_reply(stream: Stream) -> io::Result<()> {
    let mut bytes = Vec::new();
    BufReader::new(stream)
        .take((MAX_MESSAGE_BYTES + 1) as u64)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > MAX_MESSAGE_BYTES || bytes.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid terminal shell command acknowledgement",
        ));
    }
    let reply: Reply = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    match reply.error {
        Some(error) => Err(io::Error::other(error)),
        None => Ok(()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    fn connect(bridge: &Bridge) -> Stream {
        let stream = Stream::connect(bridge.socket_path()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        stream
    }

    #[test]
    fn generic_command_preserves_bytes_and_legacy_commands_normalize_at_boundary() {
        let arguments = vec![b"argument\xff".to_vec(), Vec::new()];
        let bytes = encode_wire_request(WireRequest::Invoke {
            alias: "+third-party".into(),
            arguments: arguments.clone(),
            directory: b"/tmp/root\xff".to_vec(),
            pane: Some("origin".into()),
        })
        .unwrap();
        let request = decode_request(&bytes).unwrap().into_invocation();
        assert_eq!(request.alias, "+third-party");
        assert_eq!(request.arguments, arguments);
        assert_eq!(request.directory.as_os_str().as_bytes(), b"/tmp/root\xff");
        assert_eq!(request.pane.as_deref(), Some("origin"));
        assert_eq!(
            decode_request(br#"{"command":"ducky"}"#)
                .unwrap()
                .into_invocation()
                .alias,
            "+ducky"
        );
        assert_eq!(
            decode_request(br#"{"command":"workspace","root":[47]}"#)
                .unwrap()
                .into_invocation()
                .alias,
            "+workspace"
        );
        for alias in ["name", "+", "+../escape"] {
            assert!(Bridge::with_aliases([alias]).is_err());
        }
        assert!(Bridge::with_aliases(["+same", "+same"]).is_err());
        let bridge = Bridge::new().unwrap();
        assert!(!bridge.helper_directory().join("+workspace").exists());
    }

    #[test]
    fn wire_round_trip_preserves_non_utf8_paths() {
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/a\xff.png".to_vec()));
        let bytes = encode_request(vec![path.clone()], Some("pane-123".into())).unwrap();
        assert_eq!(
            decode_request(&bytes).unwrap(),
            Request::Open {
                paths: vec![path],
                pane: Some("pane-123".into())
            }
        );
    }

    #[test]
    fn workspace_round_trip_preserves_the_callers_directory_and_pane() {
        let root = b"/tmp/project \xff".to_vec();
        for pane in [None, Some("pane-workspace".into())] {
            let bytes = encode_wire_request(WireRequest::Workspace {
                root: root.clone(),
                pane: pane.clone(),
            })
            .unwrap();
            assert_eq!(
                decode_request(&bytes).unwrap(),
                Request::Workspace {
                    root: PathBuf::from(std::ffi::OsString::from_vec(root.clone())),
                    pane,
                }
            );
        }
        for root in [Vec::new(), b"relative".to_vec(), b"/tmp/a\0b".to_vec()] {
            let bytes = encode_wire_request(WireRequest::Workspace { root, pane: None }).unwrap();
            assert!(decode_request(&bytes).is_err());
        }
        assert!(decode_request(br#"{"command":"workspace","root":[47],"pane":""}"#).is_err());
        assert!(decode_request(br#"{"command":"workspace"}"#).is_err());
    }

    #[test]
    fn ducky_requests_preserve_the_pane_and_reject_arguments() {
        for pane in [None, Some("pane-ducky".into())] {
            let bytes = encode_wire_request(WireRequest::Ducky { pane: pane.clone() }).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), Request::Ducky { pane });
        }
        assert!(decode_request(br#"{"command":"ducky","pane":""}"#).is_err());
        assert!(decode_request(br#"{"command":"ducky","paths":[[47]]}"#).is_err());
    }

    #[test]
    fn requests_without_a_pane_remain_supported_and_invalid_tokens_are_rejected() {
        let paths = vec![PathBuf::from("/tmp/a.png")];
        let bytes = encode_request(paths.clone(), None).unwrap();
        assert_eq!(
            decode_request(&bytes).unwrap(),
            Request::Open {
                paths: paths.clone(),
                pane: None
            }
        );
        assert!(encode_request(paths.clone(), Some(String::new())).is_err());
        assert!(encode_request(paths.clone(), Some("a".repeat(MAX_PANE_BYTES + 1))).is_err());
        assert!(encode_request(paths, Some("a\0b".into())).is_err());
        assert!(decode_request(br#"{"command":"open","paths":[[47,97]],"pane":""}"#).is_err());
    }

    #[test]
    fn rejects_malformed_relative_empty_and_oversize_requests() {
        assert!(decode_request(b"not json").is_err());
        assert!(
            decode_request(&encode_request(vec![PathBuf::from("relative")], None).unwrap())
                .is_err()
        );
        assert!(decode_request(&encode_request(Vec::new(), None).unwrap()).is_err());
        assert!(decode_request(&vec![b' '; MAX_MESSAGE_BYTES + 1]).is_err());
        let nul = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/a\0b".to_vec()));
        assert!(decode_request(&encode_request(vec![nul], None).unwrap()).is_err());
    }

    #[test]
    fn resolves_paths_using_the_callers_directory() {
        let directory = PrivateDirectory::new().unwrap();
        fs::create_dir(directory.0.join("subdir")).unwrap();
        fs::write(directory.0.join("sample.csv"), "a,b\n1,2\n").unwrap();
        let result =
            resolve_paths(&directory.0.join("subdir"), vec!["../sample.csv".into()]).unwrap();
        assert_eq!(
            result,
            vec![directory.0.join("sample.csv").canonicalize().unwrap()]
        );
        assert!(resolve_paths(&directory.0, vec!["missing".into()]).is_err());
        assert!(resolve_paths(&directory.0, Vec::new()).is_err());
        fs::remove_file(directory.0.join("sample.csv")).unwrap();
        fs::remove_dir(directory.0.join("subdir")).unwrap();
    }

    #[test]
    fn partial_requests_do_not_block_and_are_handled_once() {
        let mut bridge = Bridge::new().unwrap();
        let mut stream = connect(&bridge);
        let expected = PathBuf::from("/tmp/sample.csv");
        let bytes = encode_request(vec![expected.clone()], Some("pane-456".into())).unwrap();
        let middle = bytes.len() / 2;
        stream.write_all(&bytes[..middle]).unwrap();
        bridge
            .poll(|_| panic!("partial request must not dispatch"))
            .unwrap();
        stream.write_all(&bytes[middle..]).unwrap();
        let mut requests = Vec::new();
        bridge
            .poll(|request| {
                requests.push(request);
                Ok(())
            })
            .unwrap();
        bridge
            .poll(|_| panic!("request must dispatch only once"))
            .unwrap();
        assert_eq!(
            requests,
            vec![Request::Open {
                paths: vec![expected],
                pane: Some("pane-456".into()),
            }]
        );
        read_reply(stream).unwrap();
    }

    #[test]
    fn handler_errors_reach_the_command() {
        let mut bridge = Bridge::new().unwrap();
        let mut stream = connect(&bridge);
        stream
            .write_all(&encode_request(vec!["/tmp/sample.csv".into()], None).unwrap())
            .unwrap();
        bridge
            .poll(|_| Err("unsupported file type".into()))
            .unwrap();
        assert_eq!(
            read_reply(stream).unwrap_err().to_string(),
            "unsupported file type"
        );
    }

    #[test]
    fn deferred_commands_acknowledge_only_the_actual_result_without_redispatching() {
        let mut bridge = Bridge::new().unwrap();
        let mut stream = connect(&bridge);
        stream.set_nonblocking(true).unwrap();
        stream
            .write_all(&encode_request(vec!["/tmp/sample.csv".into()], None).unwrap())
            .unwrap();
        bridge.poll_deferred(|_| Ok(73), |_| None).unwrap();
        let mut byte = [0];
        assert_eq!(
            stream.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        bridge
            .poll_deferred(
                |_| panic!("accepted request must not dispatch again"),
                |id| {
                    assert_eq!(id, 73);
                    None
                },
            )
            .unwrap();
        assert_eq!(
            stream.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        bridge
            .poll_deferred(
                |_| panic!("accepted request must not dispatch again"),
                |id| {
                    assert_eq!(id, 73);
                    Some(Err("The draft changed before saving".into()))
                },
            )
            .unwrap();
        stream.set_nonblocking(false).unwrap();
        assert_eq!(
            read_reply(stream).unwrap_err().to_string(),
            "The draft changed before saving"
        );
        assert!(bridge.pending_requests().next().is_none());
    }

    #[test]
    fn abandoned_clients_expire_and_socket_is_private_and_removed() {
        let mut bridge = Bridge::with_aliases(HELPERS.iter().copied()).unwrap();
        let socket = bridge.socket_path().to_owned();
        let directory = socket.parent().unwrap().to_owned();
        let helpers = HELPERS
            .iter()
            .map(|helper| bridge.helper_directory().join(helper))
            .collect::<Vec<_>>();
        for helper in &helpers {
            assert_eq!(
                fs::read_link(helper).unwrap(),
                std::env::current_exe().unwrap()
            );
        }
        assert_eq!(
            fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _stream = connect(&bridge);
        bridge
            .poll(|_| panic!("empty request must not dispatch"))
            .unwrap();
        assert_eq!(bridge.clients.len(), 1);
        bridge.clients[0].deadline = Instant::now();
        bridge
            .poll(|_| panic!("expired request must not dispatch"))
            .unwrap();
        assert!(bridge.clients.is_empty());
        drop(bridge);
        assert!(!socket.exists());
        assert!(helpers.iter().all(|helper| !helper.exists()));
        assert!(!directory.exists());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn endpoint(bridge: &Bridge) -> (String, String) {
        let text = bridge.socket_path().to_str().unwrap();
        let (address, secret) = text.split_once('/').unwrap();
        (address.to_owned(), secret.to_owned())
    }

    #[test]
    fn helpers_are_scripts_that_name_their_alias() {
        let bridge = Bridge::with_aliases(["+custom"]).unwrap();
        let directory = bridge.helper_directory().to_owned();
        let cmd = fs::read_to_string(directory.join("+custom.cmd")).unwrap();
        assert!(cmd.contains(&format!("{HELPER_ARGUMENT} +custom %*")), "{cmd}");
        let sh = fs::read_to_string(directory.join("+custom")).unwrap();
        assert!(sh.starts_with("#!/bin/sh") && sh.contains("+custom \"$@\""), "{sh}");
        drop(bridge);
        assert!(!directory.exists());
    }

    #[test]
    fn only_clients_with_the_secret_are_answered() {
        let mut bridge = Bridge::new().unwrap();
        let (address, secret) = endpoint(&bridge);
        let request = encode_request(vec![PathBuf::from(r"C:\tmp\a b.txt")], None).unwrap();

        let mut stranger = Stream::connect(&address).unwrap();
        stranger.write_all(b"guess\n").unwrap();
        stranger.write_all(&request).unwrap();
        for _ in 0..10 {
            bridge.poll(|_| panic!("a stranger's request ran")).unwrap();
        }
        stranger.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut byte = [0];
        assert!(matches!(stranger.read(&mut byte), Ok(0) | Err(_)));

        let mut client = Stream::connect(&address).unwrap();
        client.write_all(format!("{secret}\n").as_bytes()).unwrap();
        client.write_all(&request).unwrap();
        let mut requests = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while requests.is_empty() && Instant::now() < deadline {
            bridge
                .poll(|request| {
                    requests.push(request);
                    Ok(())
                })
                .unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            requests,
            vec![Request::Open {
                paths: vec![PathBuf::from(r"C:\tmp\a b.txt")],
                pane: None
            }]
        );
        for _ in 0..10 {
            bridge.poll(|_| Ok(())).unwrap();
        }
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        read_reply(client).unwrap();
    }
}
