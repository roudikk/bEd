//! What a debug session starts: a Rust `main` or test built with Cargo and
//! launched under lldb-dap, or a Gradle run or test task whose JVM waits
//! for bEd on a port.
use crate::dap::lldb::{self, Prepare, Program};
use crate::jdwp::{self, JvmLaunch};
use crate::session::Output;
use bedtime_code::runnables::{Runnable, RunnableKind};
use bedtime_gradle::project::{RunTarget, TargetKind};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::Stdio,
};

/// A crate around `file`: its folder and package name.
pub fn package_of(file: &Path) -> Option<(PathBuf, String)> {
    file.ancestors().skip(1).find_map(|folder| {
        let manifest = std::fs::read_to_string(folder.join("Cargo.toml")).ok()?;
        let name = package_name(&manifest)?;
        Some((folder.to_owned(), name))
    })
}

/// The `[package]`'s name in a manifest.
fn package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package
            && let Some(value) = line.strip_prefix("name")
            && let Some(value) = value.trim_start().strip_prefix('=')
        {
            return Some(value.trim().trim_matches('"').to_owned());
        }
    }
    None
}

/// What Cargo builds `file` into (`--lib`, `--bin name`, `--test name`),
/// and the module path of `file` in it (`a::b`, empty for its root).
pub fn target_of(package: &Path, file: &Path) -> (Vec<String>, String) {
    let relative = file.strip_prefix(package).unwrap_or(file);
    let parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let stem = |name: &str| name.trim_end_matches(".rs").to_owned();
    match parts.as_slice() {
        [tests, name] if tests == "tests" => (vec!["--test".into(), stem(name)], String::new()),
        [src, bin, name] if src == "src" && bin == "bin" => (vec!["--bin".into(), stem(name)], String::new()),
        [src, main] if src == "src" && main == "main.rs" => (vec!["--bin".into()], String::new()),
        [src, rest @ ..] if src == "src" => {
            let mut module: Vec<String> = rest.iter().map(|part| stem(part)).collect();
            if module.last().is_some_and(|last| last == "mod" || last == "lib") {
                module.pop();
            }
            if module.first().is_some_and(|first| first == "main") {
                module.remove(0);
            }
            (vec!["--lib".into()], module.join("::"))
        }
        _ => (vec!["--lib".into()], String::new()),
    }
}

/// The executable Cargo's JSON messages say it built: a test binary's
/// (`test`), else the binary's.
pub fn built_executable(messages: &str, test: bool) -> Option<PathBuf> {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter(|message| message["profile"]["test"].as_bool() == Some(test))
        .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
        .last()
}

/// lldb commands for Rust: don't step into the standard library.
fn rust_init_commands() -> Vec<String> {
    vec![r#"settings set target.process.thread.step-avoid-regexp "^(std|core|alloc)::""#.to_owned()]
}

/// Debug `runnable` of the Rust file `file`: its title, and how to build
/// what to launch.
pub fn cargo(file: &Path, runnable: &Runnable) -> Result<(String, Prepare), String> {
    let (package, name) = package_of(file).ok_or("It isn't in a Cargo package")?;
    let (mut target, module) = target_of(&package, file);
    if target == ["--bin"] {
        target.push(name.clone());
    }
    let qualify = |path: &str| match module.is_empty() {
        true => path.to_owned(),
        false => format!("{module}::{path}"),
    };
    let (args, program_args, title, test) = match &runnable.kind {
        RunnableKind::Main => {
            let mut args = vec!["build".to_owned(), "-p".into(), name.clone()];
            if target.first().is_some_and(|t| t == "--bin") {
                args.extend(target.clone());
            }
            (args, Vec::new(), name.clone(), false)
        }
        RunnableKind::Test { name: test, .. } | RunnableKind::Tests { class: test } => {
            let mut args = vec!["test".to_owned(), "--no-run".into(), "-p".into(), name.clone()];
            args.extend(target.clone());
            let mut program_args = vec![qualify(test)];
            if matches!(runnable.kind, RunnableKind::Test { .. }) {
                program_args.push("--exact".into());
            }
            program_args.extend(["--nocapture".into(), "--test-threads=1".into()]);
            (args, program_args, test.rsplit("::").next().unwrap_or(test).to_owned(), true)
        }
    };
    let prepare: Prepare = Box::new(move |say: &dyn Fn(Output, String)| {
        let mut args = args;
        args.push("--message-format=json-render-diagnostics".into());
        say(Output::Debugger, format!("cargo {}\n", args.join(" ")));
        let mut command = std::process::Command::new("cargo");
        bedtime_host::hide_console(&mut command);
        let mut child = command
            .args(&args)
            .current_dir(&package)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Cargo couldn't start: {error}"))?;
        // Cargo's progress and the compiler's messages, as they come.
        let stderr = child.stderr.take().ok_or("Cargo has no output")?;
        let (lines, received) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    return;
                }
            }
        });
        let stdout = child.stdout.take().ok_or("Cargo has no output")?;
        let messages = std::thread::spawn(move || {
            let mut text = String::new();
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                text.push_str(&line);
                text.push('\n');
            }
            text
        });
        loop {
            match received.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(line) => say(Output::Stderr, format!("{line}\n")),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = reader.join();
        let status = child.wait().map_err(|error| error.to_string())?;
        let messages = messages.join().unwrap_or_default();
        if !status.success() {
            return Err("The build failed".into());
        }
        let path = built_executable(&messages, test).ok_or("Cargo built no executable to debug")?;
        Ok(Program {
            path,
            args: program_args,
            cwd: package,
            init_commands: rust_init_commands(),
        })
    });
    Ok((title, prepare))
}

/// lldb-dap, or (where it doesn't start) lldb running bEd's adapter, its
/// script kept in `cache`; or why there's neither.
pub fn adapter(configured: Option<&Path>, cache: &Path) -> Result<lldb::Adapter, String> {
    let path = std::env::var("PATH").ok();
    let program = lldb::find_adapter(configured, path.as_deref()).ok_or(
        "lldb-dap wasn't found: install LLVM (it has lldb-dap), or set debug.lldb_dap to its path",
    )?;
    let adapter = lldb::adapter(program);
    if lldb::answers(&adapter) {
        return Ok(adapter);
    }
    lldb::lldb_with_script(&adapter, cache)
}

/// The init script that makes `task` (a JVM's: run, test) wait for bEd on
/// `port`. The agent goes in the task's `JAVA_TOOL_OPTIONS`, set as it
/// starts: a plugin may set the task's JVM arguments itself (Compose
/// Desktop's `run` does), and the variable reaches the JVM whatever they
/// are. Gradle's own JVMs never see it.
pub fn init_script(task: &str, port: u16) -> String {
    let option = jdwp::agent_option(port);
    format!(
        "// Written by bEd: {task}'s JVM waits for bEd's debugger on port {port}.\n\
         gradle.allprojects {{ project ->\n    \
             project.tasks.configureEach {{ task ->\n        \
                 if (task.path == '{task}' && task instanceof JavaForkOptions) {{\n            \
                     if (task instanceof Test) {{\n                \
                         task.maxParallelForks = 1\n                \
                         task.forkEvery = 0\n            \
                     }}\n            \
                     task.doFirst {{\n                \
                         def options = [System.getenv('JAVA_TOOL_OPTIONS'), '{option}'].findAll {{ it }}.join(' ')\n                \
                         task.environment('JAVA_TOOL_OPTIONS', options)\n            \
                     }}\n        \
                 }}\n    \
             }}\n\
         }}\n"
    )
}

/// Debug the Gradle `target` of the build at `root`: its run (or test)
/// task, with its JVM waiting for bEd. `cache` is where the init script
/// goes.
pub fn gradle(root: &Path, target: &RunTarget, cache: &Path) -> Result<JvmLaunch, String> {
    match target.kind {
        TargetKind::Desktop | TargetKind::Jvm | TargetKind::Test { .. } => {}
        _ => return Err(format!("{} can't be debugged: only JVM runs and tests can", target.label)),
    }
    let task = target.task.clone().ok_or("It has no Gradle task")?;
    let port = jdwp::free_port().ok_or("No port is free for the debugger")?;
    let host = bedtime_host::Host::current();
    let context = bedtime_gradle::launch::Context {
        root: root.to_owned(),
        platform: host.platform,
        java_home: bedtime_gradle::toolchain::java_home(&host),
        android_sdk: None,
        device: None,
        cache: cache.to_owned(),
    };
    let launch = bedtime_gradle::launch::launch(target, &context)?;
    std::fs::create_dir_all(cache).map_err(|error| format!("{}: {error}", cache.display()))?;
    let script = cache.join("debug.init.gradle");
    let task_path = if task.starts_with(':') { task.clone() } else { format!(":{task}") };
    std::fs::write(&script, init_script(&task_path, port))
        .map_err(|error| format!("{}: {error}", script.display()))?;
    let mut args = launch.args;
    args.extend([
        "--init-script".to_owned(),
        script.to_string_lossy().into_owned(),
        "--console=plain".to_owned(),
    ]);
    Ok(JvmLaunch {
        program: launch.program,
        args,
        env: launch.env,
        cwd: root.to_owned(),
        port,
        sources: root.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_says_which_executable_it_built() {
        let messages = r#"{"reason":"compiler-artifact","profile":{"test":false},"target":{"kind":["lib"]},"executable":null}
{"reason":"compiler-artifact","profile":{"test":true},"target":{"kind":["bin"]},"executable":"C:\\p\\target\\debug\\deps\\sample-1234.exe"}
{"reason":"compiler-artifact","profile":{"test":false},"target":{"kind":["bin"]},"executable":"C:\\p\\target\\debug\\sample.exe"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(
            built_executable(messages, false),
            Some(PathBuf::from(r"C:\p\target\debug\sample.exe"))
        );
        assert_eq!(
            built_executable(messages, true),
            Some(PathBuf::from(r"C:\p\target\debug\deps\sample-1234.exe"))
        );
    }

    #[test]
    fn a_files_target_and_module_are_its_place_in_the_package() {
        let package = Path::new("/p");
        assert_eq!(
            target_of(package, Path::new("/p/src/a/b.rs")),
            (vec!["--lib".to_owned()], "a::b".to_owned())
        );
        assert_eq!(
            target_of(package, Path::new("/p/src/main.rs")),
            (vec!["--bin".to_owned()], String::new())
        );
    }

    #[test]
    fn the_init_script_gives_only_the_debugged_task_the_agent() {
        let script = init_script(":app:run", 5123);
        assert!(script.contains("task.path == ':app:run'"));
        assert!(script.contains("environment('JAVA_TOOL_OPTIONS'"));
        assert!(script.contains("address=127.0.0.1:5123"));
        assert!(script.contains("maxParallelForks = 1"));
    }
}
