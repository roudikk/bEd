//! Android's log, as Android Studio's Logcat shows it: a device's `adb
//! logcat` (its recent lines, then as they come), each line's time, app,
//! tag, level and message, filtered as Logcat filters (`package:mine
//! level:warn tag:Compose -tag:chatty some text`).
//!
//! The stream runs on a thread of its own and is taken each frame; which
//! app each process is (`adb shell ps`) is asked again when a process it
//! doesn't know yet logs. The device is the one chosen in the panel, else
//! the one runs go to, else the first online.
use crate::{devices, discovery};
use bedtime_host::Host;
use bevy::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

/// How many lines are kept: Android Studio's default cycle buffer is
/// about this.
const KEPT: usize = 100_000;
/// The recent lines a device's log starts with.
const RECENT: &str = "2000";

/// A line's priority, as `adb logcat` writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Verbose,
    Debug,
    Info,
    Warn,
    Error,
    Assert,
}

impl Level {
    fn from_letter(letter: &str) -> Option<Self> {
        Some(match letter {
            "V" => Self::Verbose,
            "D" => Self::Debug,
            "I" => Self::Info,
            "W" => Self::Warn,
            "E" => Self::Error,
            "A" | "F" => Self::Assert,
            _ => return None,
        })
    }

    /// As `level:` takes it: its name or letter, any case.
    fn from_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "v" | "verbose" => Self::Verbose,
            "d" | "debug" => Self::Debug,
            "i" | "info" => Self::Info,
            "w" | "warn" | "warning" => Self::Warn,
            "e" | "error" => Self::Error,
            "a" | "f" | "assert" | "fatal" => Self::Assert,
            _ => return None,
        })
    }

    pub fn letter(self) -> &'static str {
        match self {
            Self::Verbose => "V",
            Self::Debug => "D",
            Self::Info => "I",
            Self::Warn => "W",
            Self::Error => "E",
            Self::Assert => "A",
        }
    }

    pub const ALL: [Self; 6] = [Self::Verbose, Self::Debug, Self::Info, Self::Warn, Self::Error, Self::Assert];

    pub fn name(self) -> &'static str {
        match self {
            Self::Verbose => "Verbose",
            Self::Debug => "Debug",
            Self::Info => "Info",
            Self::Warn => "Warn",
            Self::Error => "Error",
            Self::Assert => "Assert",
        }
    }
}

/// One line of the log.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// `MM-DD HH:MM:SS.mmm`.
    pub time: String,
    pub pid: u32,
    pub tid: u32,
    pub level: Level,
    pub tag: String,
    pub message: String,
}

impl Entry {
    /// As `adb logcat -v threadtime` wrote it (for copying).
    pub fn line(&self) -> String {
        format!(
            "{} {:>5} {:>5} {} {}: {}",
            self.time,
            self.pid,
            self.tid,
            self.level.letter(),
            self.tag,
            self.message
        )
    }
}

/// A `-v threadtime` line: `11-30 03:03:36.090  1234  1250 I Tag: message`.
/// `None` for the log's own lines (`--------- beginning of main`).
pub fn parse(line: &str) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    let mut rest = line;
    let mut field = || {
        let trimmed = rest.trim_start();
        let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        let (word, after) = trimmed.split_at(end);
        rest = after;
        (!word.is_empty()).then_some(word)
    };
    let date = field()?;
    let clock = field()?;
    let pid = field()?.parse().ok()?;
    let tid = field()?.parse().ok()?;
    let level = Level::from_letter(field()?)?;
    if date.len() != 5 || !clock.contains(':') {
        return None;
    }
    // The tag runs to the first ": " (a tag may have spaces, a message
    // colons); a line ending "Tag:" has an empty message.
    let rest = rest.trim_start();
    let (tag, message) = match rest.find(": ") {
        Some(at) => (&rest[..at], &rest[at + 2..]),
        None => (rest.strip_suffix(':').unwrap_or(rest), ""),
    };
    Some(Entry {
        time: format!("{date} {clock}"),
        pid,
        tid,
        level,
        tag: tag.trim_end().to_owned(),
        message: message.to_owned(),
    })
}

/// A filter, as Logcat's query: `key:value` terms (`package:`, `tag:`,
/// `message:`, `level:`, `pid:`), a `-` before one to leave out what it
/// matches, `package:mine` for the build's apps, and words matched
/// anywhere in a line. Terms of a key are any of them; different keys and
/// words, all of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    packages: Vec<String>,
    mine: bool,
    tags: Vec<String>,
    messages: Vec<String>,
    pids: Vec<u32>,
    level: Option<Level>,
    words: Vec<String>,
    /// Left out: (key, value) — `package`, `tag`, `message` or a word.
    excluded: Vec<(String, String)>,
}

impl Filter {
    pub fn parse(query: &str) -> Self {
        let mut filter = Self::default();
        for term in query.split_whitespace() {
            let (negated, term) = match term.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, term),
            };
            let (key, value) = match term.split_once(':') {
                Some((key, value)) if !value.is_empty() && is_key(key) => (key.to_ascii_lowercase(), value),
                _ => (String::new(), term),
            };
            let lower = value.to_lowercase();
            if negated {
                filter.excluded.push((key, lower));
                continue;
            }
            match key.as_str() {
                "package" | "app" if lower == "mine" => filter.mine = true,
                "package" | "app" => filter.packages.push(lower),
                "tag" => filter.tags.push(lower),
                "message" => filter.messages.push(lower),
                "pid" => filter.pids.extend(value.parse::<u32>().ok()),
                "level" => filter.level = Level::from_name(value).or(filter.level),
                _ => filter.words.push(lower),
            }
        }
        filter
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether `entry` (from app `package`, if known) passes; `mine` are
    /// the build's apps' ids.
    pub fn matches(&self, entry: &Entry, package: Option<&str>, mine: &[String]) -> bool {
        if self.level.is_some_and(|level| entry.level < level) {
            return false;
        }
        let package = package.unwrap_or_default();
        let package_lower = package.to_lowercase();
        let tag = entry.tag.to_lowercase();
        let message = entry.message.to_lowercase();
        if self.mine || !self.packages.is_empty() {
            let in_mine = self.mine && mine.iter().any(|id| package == id || package.starts_with(&format!("{id}:")));
            let named = self.packages.iter().any(|wanted| package_lower.contains(wanted));
            if !in_mine && !named {
                return false;
            }
        }
        if !self.tags.is_empty() && !self.tags.iter().any(|wanted| tag.contains(wanted)) {
            return false;
        }
        if !self.messages.is_empty() && !self.messages.iter().any(|wanted| message.contains(wanted)) {
            return false;
        }
        if !self.pids.is_empty() && !self.pids.contains(&entry.pid) {
            return false;
        }
        let anywhere = |word: &str| tag.contains(word) || message.contains(word) || package_lower.contains(word);
        if !self.words.iter().all(|word| anywhere(word)) {
            return false;
        }
        !self.excluded.iter().any(|(key, value)| match key.as_str() {
            "package" | "app" => package_lower.contains(value.as_str()),
            "tag" => tag.contains(value.as_str()),
            "message" => message.contains(value.as_str()),
            "level" => Level::from_name(value).is_some_and(|level| entry.level == level),
            _ => anywhere(value),
        })
    }
}

fn is_key(key: &str) -> bool {
    matches!(key.to_ascii_lowercase().as_str(), "package" | "app" | "tag" | "message" | "pid" | "level")
}

/// `adb shell ps -A -o PID,NAME` (or older `ps`'s columns): pid → its
/// process's name (an app's id, `com.example.app`).
pub fn parse_processes(output: &str) -> HashMap<u32, String> {
    let mut lines = output.lines();
    let header: Vec<&str> = lines.next().map(|line| line.split_whitespace().collect()).unwrap_or_default();
    let pid_at = header.iter().position(|column| *column == "PID").unwrap_or(0);
    lines
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let pid = fields.get(pid_at)?.parse().ok()?;
            let name = fields.last()?;
            Some((pid, (*name).to_owned()))
        })
        .collect()
}

/// What's streaming: `adb logcat` for a device.
struct Stream {
    serial: String,
    child: Mutex<Child>,
    lines: Mutex<mpsc::Receiver<Option<String>>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

/// Devices online: (serial, label).
type Devices = Vec<(String, String)>;

/// Logcat: the device's lines, the filter, and what's shown.
#[derive(Resource, Default)]
pub struct Logcat {
    /// The devices online (serial, label), as `adb devices -l` last said.
    pub devices: Vec<(String, String)>,
    listing: Option<Mutex<mpsc::Receiver<Devices>>>,
    listed_at: Option<Instant>,
    /// The device picked in the panel (`None`: the run device, else the
    /// first online).
    pub chosen: Option<String>,
    stream: Option<Stream>,
    /// Why there's no log: no SDK, no device, it disconnected.
    pub problem: Option<String>,
    pub entries: VecDeque<Entry>,
    /// How many lines were dropped from the front (the cycle buffer), so a
    /// line's number stays its number.
    pub dropped: u64,
    /// The lines shown, by number, in order.
    pub shown: Vec<u64>,
    pub query: String,
    filter: Filter,
    /// The build's apps (`package:mine`).
    pub mine: Vec<String>,
    /// Shown lines stop changing (new ones are kept, and shown on resume).
    pub paused: bool,
    /// Which app each process is.
    pub names: HashMap<u32, String>,
    naming: Option<Mutex<mpsc::Receiver<HashMap<u32, String>>>>,
    named_at: Option<Instant>,
    /// Selected lines, by number (anchor, end).
    pub selection: Option<(u64, u64)>,
}

impl Logcat {
    /// The device the log comes from.
    pub fn serial(&self) -> Option<&str> {
        self.stream.as_ref().map(|stream| stream.serial.as_str())
    }

    pub fn entry(&self, number: u64) -> Option<&Entry> {
        let at = number.checked_sub(self.dropped)?;
        self.entries.get(at as usize)
    }

    pub fn package(&self, entry: &Entry) -> Option<&str> {
        self.names.get(&entry.pid).map(String::as_str)
    }

    /// Filter by `query` (Logcat's syntax) from now.
    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.filter = Filter::parse(&self.query);
        self.refilter();
    }

    /// What's shown, from all the lines kept.
    pub fn refilter(&mut self) {
        let shown: Vec<u64> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.passes(entry))
            .map(|(at, _)| self.dropped + at as u64)
            .collect();
        self.shown = shown;
    }

    fn passes(&self, entry: &Entry) -> bool {
        self.filter.is_empty() || self.filter.matches(entry, self.package(entry), &self.mine)
    }

    /// Forget the lines (Clear Logcat); new ones still come.
    pub fn clear(&mut self) {
        self.dropped += self.entries.len() as u64;
        self.entries.clear();
        self.shown.clear();
        self.selection = None;
    }

    /// Take a line in.
    fn push(&mut self, entry: Entry) {
        let number = self.dropped + self.entries.len() as u64;
        if !self.paused && self.passes(&entry) {
            self.shown.push(number);
        }
        self.entries.push_back(entry);
        if self.entries.len() > KEPT {
            self.entries.pop_front();
            self.dropped += 1;
            let first = self.dropped;
            let gone = self.shown.partition_point(|number| *number < first);
            self.shown.drain(..gone);
        }
    }

    /// The selected lines, as `adb logcat` wrote them.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (from, to) = (a.min(b), a.max(b));
        let lines: Vec<String> = self
            .shown
            .iter()
            .filter(|number| (from..=to).contains(*number))
            .filter_map(|number| self.entry(*number).map(Entry::line))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// What Logcat shows, for scripts (tests/automation, over the automation
/// port; its lines are painted, not widgets): the device, and the lines
/// shown (the last 200, as `adb logcat` wrote them, with their app).
#[derive(Resource, Reflect, Default, Clone, Debug)]
#[reflect(Resource)]
pub struct LogcatReport {
    pub device: Option<String>,
    pub shown: usize,
    pub kept: usize,
    pub lines: Vec<String>,
    pub problem: Option<String>,
    pub paused: bool,
}

pub fn report(logcat: Res<Logcat>, mut report: ResMut<LogcatReport>) {
    if !logcat.is_changed() {
        return;
    }
    report.device = logcat.serial().map(str::to_owned);
    report.shown = logcat.shown.len();
    report.kept = logcat.entries.len();
    report.problem = logcat.problem.clone();
    report.paused = logcat.paused;
    let from = logcat.shown.len().saturating_sub(200);
    report.lines = logcat.shown[from..]
        .iter()
        .filter_map(|number| logcat.entry(*number))
        .map(|entry| format!("{} {}", logcat.package(entry).unwrap_or("?"), entry.line()))
        .collect();
}

/// The SDK's adb for the workspace (`BEDTIME_ADB` stands in for it).
fn adb(world: &World) -> Option<PathBuf> {
    let host = Host::current();
    let root = world.get_resource::<bedtime_workbench::Root>().map(|root| root.0.clone());
    let sdk = bedtime_host::android_sdk(root.as_deref(), &host, Path::is_file)
        .or_else(|| std::env::var_os("BEDTIME_ADB").map(|_| PathBuf::new()))?;
    Some(bedtime_host::adb(&sdk, host.platform))
}

/// Each frame, while there's a Logcat panel: list the devices now and then,
/// keep the chosen one's log streaming, take its new lines, and learn the
/// apps of processes not known yet.
pub fn update(world: &mut World) {
    // While a Logcat panel's open (behind another tab too): closed, no
    // stream, but the lines are kept.
    let open = world
        .query_filtered::<(), With<crate::logcat_ui::LogcatPanel>>()
        .iter(world)
        .next()
        .is_some();
    if !open {
        let mut logcat = world.resource_mut::<Logcat>();
        if logcat.stream.is_some() {
            logcat.stream = None;
        }
        return;
    }
    let waker = world.get_resource::<bedtime_ui::UiWaker>().cloned().unwrap_or_default();
    let Some(adb) = adb(world) else {
        world.resource_mut::<Logcat>().problem = Some("The Android SDK wasn't found (adb is in its platform-tools)".into());
        return;
    };
    let mine: Vec<String> = world
        .resource::<crate::RunTargets>()
        .targets
        .iter()
        .filter_map(|target| match &target.kind {
            crate::TargetKind::Android { application_id } => application_id.clone(),
            _ => None,
        })
        .collect();
    let run_device = crate::selected_device(world)
        .filter(|device| device.is_online())
        .map(|device| device.id.clone());
    let mut logcat = world.resource_mut::<Logcat>();
    if logcat.mine != mine {
        logcat.mine = mine;
        logcat.refilter();
    }
    // The devices, every few seconds.
    let listed = logcat.listing.as_ref().and_then(|listing| listing.lock().unwrap().try_recv().ok());
    if let Some(devices) = listed {
        logcat.devices = devices;
        logcat.listing = None;
        logcat.listed_at = Some(Instant::now());
    }
    if logcat.listing.is_none() && logcat.listed_at.is_none_or(|at| at.elapsed() > Duration::from_secs(3)) {
        let (send, receive) = mpsc::channel();
        let program = adb.clone();
        let wake = waker.clone();
        std::thread::spawn(move || {
            let output = discovery::quiet_command(&program).args(["devices", "-l"]).output();
            let devices = output
                .map(|output| devices::parse_devices(&String::from_utf8_lossy(&output.stdout)))
                .unwrap_or_default()
                .into_iter()
                .map(|(serial, model)| {
                    let label = model.unwrap_or_else(|| serial.clone());
                    (serial, label)
                })
                .collect();
            let _ = send.send(devices);
            wake.wake();
        });
        logcat.listing = Some(Mutex::new(receive));
    }
    // The device: chosen, else the run device, else the first online.
    let online = |serial: &str| logcat.devices.iter().any(|(online, _)| online == serial);
    let wanted = logcat
        .chosen
        .clone()
        .filter(|serial| online(serial))
        .or_else(|| run_device.filter(|serial| online(serial)))
        .or_else(|| logcat.devices.first().map(|(serial, _)| serial.clone()));
    if logcat.serial() != wanted.as_deref() {
        logcat.stream = None;
        if let Some(serial) = &wanted {
            match start(&adb, serial, waker.clone()) {
                Ok(stream) => {
                    // Another device's log: its own lines, not the last one's.
                    if logcat.serial().is_none() && !logcat.entries.is_empty() {
                        logcat.clear();
                    }
                    logcat.names.clear();
                    logcat.named_at = None;
                    logcat.stream = Some(stream);
                    logcat.problem = None;
                }
                Err(error) => logcat.problem = Some(error),
            }
        } else if logcat.listed_at.is_some() {
            logcat.problem = Some("No Android device is connected: plug one in (with USB debugging on) or start an emulator".into());
        }
    }
    // New lines.
    let mut lines = Vec::new();
    let mut ended = false;
    if let Some(stream) = &logcat.stream {
        let receiver = stream.lines.lock().unwrap();
        while lines.len() < 20_000 {
            match receiver.try_recv() {
                Ok(Some(line)) => lines.push(line),
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    ended = true;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }
    let mut unknown = false;
    for line in lines {
        if let Some(entry) = parse(&line) {
            unknown |= !logcat.names.contains_key(&entry.pid);
            logcat.push(entry);
        }
    }
    if ended {
        logcat.stream = None;
        logcat.problem = Some("The device's log ended (it was disconnected?)".into());
        // Listed again at once: it may come back.
        logcat.listed_at = None;
    }
    // Which app each process is: asked when one isn't known (not more
    // than every two seconds).
    let named = logcat.naming.as_ref().and_then(|naming| naming.lock().unwrap().try_recv().ok());
    if let Some(names) = named {
        logcat.names.extend(names);
        logcat.naming = None;
        logcat.named_at = Some(Instant::now());
        logcat.refilter();
    }
    if unknown
        && logcat.naming.is_none()
        && logcat.named_at.is_none_or(|at| at.elapsed() > Duration::from_secs(2))
        && let Some(serial) = logcat.serial().map(str::to_owned)
    {
        let (send, receive) = mpsc::channel();
        let program = adb.clone();
        std::thread::spawn(move || {
            let output = discovery::quiet_command(&program)
                .args(["-s", &serial, "shell", "ps", "-A", "-o", "PID,NAME"])
                .output();
            let names = output
                .map(|output| parse_processes(&String::from_utf8_lossy(&output.stdout)))
                .unwrap_or_default();
            let _ = send.send(names);
            waker.wake();
        });
        logcat.naming = Some(Mutex::new(receive));
    }
}

/// `adb -s serial logcat -v threadtime -T 2000`, read on a thread.
fn start(adb: &Path, serial: &str, waker: bedtime_ui::UiWaker) -> Result<Stream, String> {
    let mut child = discovery::quiet_command(adb)
        .args(["-s", serial, "logcat", "-v", "threadtime", "-T", RECENT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Couldn't run adb: {error}"))?;
    let stdout = child.stdout.take().ok_or("adb gave no output")?;
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .name("logcat".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            let mut last_wake = Instant::now();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => {
                        let _ = send.send(None);
                        waker.wake();
                        return;
                    }
                    Ok(_) => {
                        if send.send(Some(String::from_utf8_lossy(&line).into_owned())).is_err() {
                            return;
                        }
                        // A burst wakes the app once a frame or so, not per line.
                        if last_wake.elapsed() > Duration::from_millis(16) {
                            waker.wake();
                            last_wake = Instant::now();
                        }
                    }
                }
            }
        })
        .map_err(|error| error.to_string())?;
    // The last lines of a burst: woken shortly after, whatever came.
    Ok(Stream { serial: serial.to_owned(), child: Mutex::new(child), lines: Mutex::new(receive) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: Level, tag: &str, message: &str, pid: u32) -> Entry {
        Entry { time: "11-30 03:03:36.090".into(), pid, tid: pid, level, tag: tag.into(), message: message.into() }
    }

    #[test]
    fn threadtime_lines_parse_with_spaced_tags_and_colons_in_messages() {
        let parsed = parse("11-30 03:03:36.090  1234  1250 I ActivityManager: Start proc 5678:com.example/u0a1\r\n").unwrap();
        assert_eq!(parsed.time, "11-30 03:03:36.090");
        assert_eq!((parsed.pid, parsed.tid, parsed.level), (1234, 1250, Level::Info));
        assert_eq!(parsed.tag, "ActivityManager");
        assert_eq!(parsed.message, "Start proc 5678:com.example/u0a1");
        let spaced = parse("11-30 03:03:36.090  1234  1250 W Some Tag  : careful: now").unwrap();
        assert_eq!(spaced.tag, "Some Tag");
        assert_eq!(spaced.message, "careful: now");
        assert_eq!(parse("11-30 03:03:36.090  1  1 E Tag:").unwrap().message, "");
        assert_eq!(parse("--------- beginning of main"), None);
    }

    #[test]
    fn filters_combine_as_logcats() {
        let mine = vec!["com.example.app".to_owned()];
        let crash = entry(Level::Error, "AndroidRuntime", "FATAL EXCEPTION: main", 10);
        let chatty = entry(Level::Debug, "chatty", "uid=1000 expire 3 lines", 20);
        let app = Some("com.example.app");
        let system = Some("system_server");
        let check = |query: &str, entry: &Entry, package| Filter::parse(query).matches(entry, package, &mine);
        assert!(check("package:mine", &crash, app));
        assert!(!check("package:mine", &chatty, system));
        assert!(check("level:warn", &crash, app) && !check("level:warn", &chatty, system));
        assert!(check("tag:androidruntime tag:nothing", &crash, app), "a key's terms: any of them");
        assert!(!check("tag:androidruntime fatal level:error -fatal", &crash, app), "leaving out wins");
        assert!(check("FATAL", &crash, app) && !check("FATAL", &chatty, system));
        assert!(!check("-tag:chatty", &chatty, system));
        assert!(check("package:system", &chatty, system));
        assert!(check("message:expire pid:20", &chatty, system) && !check("pid:21", &chatty, system));
        assert!(check("http://example.com", &chatty, system) == false, "an unknown key is a word");
    }

    #[test]
    fn processes_by_pid_from_either_ps() {
        let new = "  PID NAME\n    1 init\n 5678 com.example.app\n";
        let old = "USER  PID  PPID VSZ RSS WCHAN ADDR S NAME\nu0_a1 5678 300 1 1 0 0 S com.example.app\n";
        assert_eq!(parse_processes(new).get(&5678).map(String::as_str), Some("com.example.app"));
        assert_eq!(parse_processes(old).get(&5678).map(String::as_str), Some("com.example.app"));
    }

    #[test]
    fn the_cycle_buffer_keeps_numbers_and_the_shown_lines() {
        let mut logcat = Logcat::default();
        logcat.set_query("level:error".into());
        for n in 0..(KEPT + 10) {
            let level = if n % 2 == 0 { Level::Error } else { Level::Info };
            logcat.push(entry(level, "T", &n.to_string(), 1));
        }
        assert_eq!(logcat.entries.len(), KEPT);
        assert_eq!(logcat.dropped, 10);
        assert!(logcat.shown.iter().all(|number| *number >= 10));
        assert_eq!(logcat.entry(logcat.shown[0]).unwrap().message, "10");
        logcat.clear();
        assert!(logcat.shown.is_empty() && logcat.entries.is_empty());
    }
}
