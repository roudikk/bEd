//! Agent mode's `run_in_terminal`: Copilot runs a shell command (a build,
//! the tests, git), once Allowed. It runs in the workspace folder, off the
//! UI thread, and its output (stdout and stderr together, the end of it
//! when long) is Copilot's answer when it exits. A command that keeps
//! running (a server, a watcher) runs in a terminal panel instead, where it
//! can be seen and stopped, and Copilot is told it started.
use bedtime_ui::UiWaker;
use bedtime_workbench::BedtimeWorldExt as _;
use bevy::prelude::*;
use serde_json::{Value, json};
use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long a command may run before it's stopped and Copilot gets what
/// it printed so far.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// How much output goes back: the end, where the errors are.
const KEEP: usize = 24_000;

/// The tool's definition, for `conversation/registerTools`.
pub fn definition() -> Value {
    json!({
        "name": "run_in_terminal",
        "description": "Run a shell command in the workspace folder and get its output (stdout and stderr) and exit code. The shell is PowerShell on Windows and sh elsewhere. Use isBackground for commands that keep running (servers, watchers): they start in a terminal panel and this returns at once.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The command to run." },
                "explanation": { "type": "string", "description": "One sentence on what the command does, shown before it runs." },
                "isBackground": { "type": "boolean", "description": "Whether the command keeps running (a server, a watcher)." }
            },
            "required": ["command"]
        },
        "confirmationMessages": { "title": "Run a command?", "message": "Copilot wants to run a command." }
    })
}

/// A command running for Copilot: the request to answer when it's done.
pub(crate) struct Running {
    id: Value,
    done: Mutex<mpsc::Receiver<String>>,
}

/// Start `input`'s command for request `id`. `None` when it's running (the
/// answer comes from [`finish`]); otherwise the answer now.
pub(crate) fn start(world: &mut World, id: Value, input: &Value) -> Option<Value> {
    let command = input.get("command").and_then(Value::as_str).unwrap_or_default().trim();
    if command.is_empty() {
        return Some(crate::tools::answer(Err("command is missing".into())));
    }
    let folder = world
        .get_resource::<bedtime_workbench::Root>()
        .map(|root| root.0.clone())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let (program, args) = shell(command);
    if input.get("isBackground").and_then(Value::as_bool) == Some(true) {
        let title = format!("Copilot: {}", short(command));
        let panel = bedtime_terminal::TerminalPanel::command(title, program, args, folder);
        let opened = world
            .bedtime_mut()
            .open_panel_at(panel, bedtime_workbench::Placement::Largest);
        return Some(crate::tools::answer(match opened {
            Ok(_) => Ok("Started in a terminal panel in bEd, where it keeps running; the user can see its output and stop it.".into()),
            Err(error) => Err(error.to_string()),
        }));
    }
    let waker = world.get_resource::<UiWaker>().cloned().unwrap_or_default();
    let (send, done) = mpsc::channel();
    let command = command.to_owned();
    std::thread::Builder::new()
        .name("copilot command".into())
        .spawn(move || {
            let _ = send.send(run(&program, &args, &folder, &command));
            waker.wake();
        })
        .ok()?;
    world.resource_mut::<crate::Copilot>().commands.push(Running { id, done: Mutex::new(done) });
    None
}

/// Answer for each command that's finished.
pub(crate) fn finish(world: &mut World) {
    let mut copilot = world.resource_mut::<crate::Copilot>();
    if copilot.commands.is_empty() {
        return;
    }
    let mut answers = Vec::new();
    copilot.commands.retain(|running| match running.done.lock().unwrap().try_recv() {
        Ok(text) => {
            answers.push((running.id.clone(), crate::tools::answer(Ok(text))));
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        Err(mpsc::TryRecvError::Disconnected) => {
            answers.push((running.id.clone(), crate::tools::answer(Err("The command couldn't run".into()))));
            false
        }
    });
    if let Some(connection) = &mut copilot.connection {
        for (id, answer) in answers {
            connection.respond(id, answer);
        }
    }
}

/// The shell to run `command` with.
fn shell(command: &str) -> (String, Vec<String>) {
    if cfg!(windows) {
        let program = ["pwsh.exe", "powershell.exe"]
            .into_iter()
            .find(|program| on_path(program))
            .unwrap_or("powershell.exe");
        (
            program.to_owned(),
            ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", command]
                .map(str::to_owned)
                .to_vec(),
        )
    } else {
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        (program, vec!["-c".into(), command.into()])
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|folder| folder.join(program).is_file()))
}

/// Run it and say what happened: its output and exit code.
fn run(program: &str, args: &[String], folder: &Path, command: &str) -> String {
    let mut process = Command::new(program);
    process
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    bedtime_host::hide_console(&mut process);
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => return format!("Couldn't start {program}: {error}"),
    };
    // Both streams into one, in the order they come.
    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let readers: Vec<_> = [
        child.stdout.take().map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
        child.stderr.take().map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut stream| {
        let output = output.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            while let Ok(read) = stream.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                output.lock().unwrap().extend_from_slice(&buffer[..read]);
            }
        })
    })
    .collect();
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() > LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    for reader in readers {
        let _ = reader.join();
    }
    let bytes = std::mem::take(&mut *output.lock().unwrap());
    report(command, &String::from_utf8_lossy(&bytes), status.map(|status| status.code()))
}

/// What Copilot is told: the output (its end, when long) and how it ended.
/// `status` is `None` when it was stopped for taking too long.
fn report(command: &str, output: &str, status: Option<Option<i32>>) -> String {
    let output = output.trim_end();
    let output = if output.len() > KEEP {
        let mut cut = output.len() - KEEP;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        format!("[…the first {cut} bytes left out…]\n{}", &output[cut..])
    } else {
        output.to_owned()
    };
    let ending = match status {
        Some(Some(code)) => format!("Exit code {code}."),
        Some(None) => "It was ended by a signal.".to_owned(),
        None => format!("Stopped after {} minutes, still running.", LIMIT.as_secs() / 60),
    };
    if output.is_empty() {
        format!("`{command}` printed nothing. {ending}")
    } else {
        format!("{output}\n\n{ending}")
    }
}

/// A command as a panel's title: its first line, not too long.
fn short(command: &str) -> String {
    let line = command.lines().next().unwrap_or_default();
    match line.char_indices().nth(40) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// The command a confirmation is about, for showing before it runs.
pub(crate) fn described(input: &Value) -> Option<String> {
    let command = input.get("command").and_then(Value::as_str)?;
    let explanation = input.get("explanation").and_then(Value::as_str).unwrap_or_default();
    let fence = if command.contains("```") { "````" } else { "```" };
    Some(if explanation.is_empty() {
        format!("{fence}\n{command}\n{fence}")
    } else {
        format!("{explanation}\n\n{fence}\n{command}\n{fence}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_kept_from_its_end_with_the_exit_code() {
        let long = "x".repeat(KEEP + 10);
        let said = report("make", &long, Some(Some(2)));
        assert!(said.starts_with("[…the first 10 bytes left out…]"));
        assert!(said.ends_with("Exit code 2."));
        assert_eq!(report("true", "", Some(Some(0))), "`true` printed nothing. Exit code 0.");
    }

    #[test]
    fn a_command_runs_in_the_folder_and_both_streams_come_back() {
        let folder = std::env::temp_dir();
        let script = if cfg!(windows) {
            "echo out; [Console]::Error.WriteLine('err'); exit 3"
        } else {
            "echo out; echo err 1>&2; exit 3"
        };
        let (program, args) = shell(script);
        let said = run(&program, &args, &folder, "test");
        assert!(said.contains("out"), "{said}");
        assert!(said.contains("err"), "{said}");
        assert!(said.ends_with("Exit code 3."), "{said}");
    }
}
