//! The `claude` program, run as the Agent SDK runs it: `-p` with JSON lines
//! both ways (`--input-format stream-json --output-format stream-json`).
//! What it prints is read on a thread of its own and taken each frame;
//! what bEd says (a message, a control request, an answer to one) is
//! written to its stdin.
//!
//! Control requests go both ways: bEd asks (`initialize`, `interrupt`,
//! `set_model`, `remote_control`…) as `{"type":"control_request",
//! "request_id","request":{"subtype",…}}` and is answered with a
//! `control_response`; Claude asks before using a tool (`can_use_tool`)
//! and bEd answers the same way.
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};

/// What the program sent.
pub enum Incoming {
    Message(Value),
    /// It exited, or its output ended.
    Closed(String),
}

/// A running `claude`.
pub struct Cli {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    receiver: Mutex<mpsc::Receiver<Incoming>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    next: u64,
}

/// How a conversation is started.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Launch {
    pub program: PathBuf,
    pub folder: PathBuf,
    /// A conversation to continue (`--resume`).
    pub resume: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

impl Launch {
    /// The arguments for `claude`.
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            // Tool permission prompts come to bEd as `can_use_tool`.
            "--permission-prompt-tool",
            "stdio",
            // Bypass permissions can be picked mid-conversation (as in
            // Claude Code's app); without this, set_permission_mode
            // refuses it. It isn't on unless picked.
            "--allow-dangerously-skip-permissions",
        ]
        .map(str::to_owned)
        .to_vec();
        let mut add = |flag: &str, value: &Option<String>| {
            if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
                args.push(flag.to_owned());
                args.push(value.to_owned());
            }
        };
        add("--resume", &self.resume);
        add("--model", &self.model);
        add("--effort", &self.effort);
        add("--permission-mode", &self.permission_mode);
        args
    }
}

impl Cli {
    /// Start it; `wake` is called whenever it has said something.
    pub fn spawn(launch: &Launch, wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let mut command = Command::new(&launch.program);
        command
            .args(launch.args())
            .current_dir(&launch.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        bedtime_host::hide_console(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| format!("Couldn't start {}: {error}", launch.program.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr_pipe = child.stderr.take().ok_or("no stderr")?;
        let (send, receiver) = mpsc::channel();
        let wake = Arc::new(wake);
        let woken = wake.clone();
        std::thread::Builder::new()
            .name("claude output".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = send.send(Incoming::Closed("Claude Code exited".into()));
                            woken();
                            return;
                        }
                        Ok(_) => {
                            // Lines that aren't JSON (a warning) are left out.
                            if let Ok(value) = serde_json::from_str::<Value>(line.trim()) {
                                if send.send(Incoming::Message(value)).is_err() {
                                    return;
                                }
                                woken();
                            }
                        }
                        Err(error) => {
                            let _ = send.send(Incoming::Closed(error.to_string()));
                            woken();
                            return;
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let kept = stderr.clone();
        std::thread::Builder::new()
            .name("claude errors".into())
            .spawn(move || {
                let mut text = String::new();
                let mut pipe = stderr_pipe;
                let mut buffer = [0u8; 4096];
                while let Ok(read) = pipe.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                    while let Some(end) = text.find('\n') {
                        let line: String = text.drain(..=end).collect();
                        let mut kept = kept.lock().unwrap();
                        kept.push_back(line.trim_end().to_owned());
                        if kept.len() > 20 {
                            kept.pop_front();
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let _ = wake;
        Ok(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            receiver: Mutex::new(receiver),
            stderr,
            next: 0,
        })
    }

    pub fn try_recv(&self) -> Option<Incoming> {
        self.receiver.lock().unwrap().try_recv().ok()
    }

    /// Write one line.
    pub fn send(&self, message: &Value) {
        let mut stdin = self.stdin.lock().unwrap();
        let _ = writeln!(stdin, "{message}");
        let _ = stdin.flush();
    }

    /// A user message: text, and images (`(media type, base64)`).
    pub fn say(&self, text: &str, images: &[(String, String)]) {
        let mut content: Vec<Value> = images
            .iter()
            .map(|(media, data)| {
                json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } })
            })
            .collect();
        content.push(json!({ "type": "text", "text": text }));
        self.send(&json!({
            "type": "user",
            "message": { "role": "user", "content": content },
            "parent_tool_use_id": null,
        }));
    }

    /// Ask it something; the id its answer comes with.
    pub fn request(&mut self, request: Value) -> String {
        self.next += 1;
        let id = format!("bed-{}", self.next);
        self.send(&json!({ "type": "control_request", "request_id": id, "request": request }));
        id
    }

    /// Answer its request `id`.
    pub fn respond(&self, id: &str, response: Value) {
        self.send(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": id, "response": response },
        }));
    }

    /// Answer its request `id` with an error.
    pub fn refuse(&self, id: &str, error: &str) {
        self.send(&json!({
            "type": "control_response",
            "response": { "subtype": "error", "request_id": id, "error": error },
        }));
    }

    /// The last lines it wrote to stderr.
    pub fn stderr_tail(&self, lines: usize) -> String {
        let kept = self.stderr.lock().unwrap();
        let skip = kept.len().saturating_sub(lines);
        kept.iter().skip(skip).cloned().collect::<Vec<_>>().join("\n")
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

/// Where `claude` is: `setting` when given, else on the PATH, else where
/// its installer puts it (`~/.local/bin`).
pub fn locate(setting: &str) -> Option<PathBuf> {
    let setting = setting.trim();
    if !setting.is_empty() {
        let path = PathBuf::from(setting);
        return path.is_file().then_some(path);
    }
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
            .find(|candidate| candidate.is_file())
    });
    on_path.or_else(|| {
        let home = std::env::home_dir()?;
        names
            .iter()
            .flat_map(|name| [home.join(".local/bin").join(name), home.join(".claude/local").join(name)])
            .find(|candidate| candidate.is_file())
    })
}

/// Claude Code's folder for a project's conversations:
/// `~/.claude/projects/<folder with each character not a letter or digit as ->`.
pub fn transcripts_folder(folder: &Path) -> Option<PathBuf> {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".claude")))?;
    let name: String = folder
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(base.join("projects").join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_carry_only_what_is_set() {
        let launch = Launch {
            resume: Some("abc".into()),
            model: Some("opus".into()),
            effort: None,
            permission_mode: Some(String::new()),
            ..Default::default()
        };
        let args = launch.args();
        assert!(args.windows(2).any(|pair| pair == ["--resume", "abc"]));
        assert!(args.windows(2).any(|pair| pair == ["--model", "opus"]));
        assert!(!args.iter().any(|arg| arg == "--effort" || arg == "--permission-mode"));
        assert!(args.windows(2).any(|pair| pair == ["--permission-prompt-tool", "stdio"]));
    }

    #[test]
    fn transcripts_are_under_the_folder_with_its_punctuation_as_dashes() {
        let folder = transcripts_folder(Path::new(r"F:\Documents\GitHub\bEd")).unwrap();
        assert!(folder.ends_with("projects/F--Documents-GitHub-bEd") || folder.ends_with(r"projects\F--Documents-GitHub-bEd"));
    }
}
