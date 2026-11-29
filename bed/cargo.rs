//! Running what the editor's gutter offers in a Rust file, with Cargo: a
//! `main` with `cargo run`, a test (or a module of them) with `cargo test`
//! and its path, in a terminal of its own. libtest's log (`--logfile`) says
//! how each test went, for the gutter (`TestResults`).
use bedtime::code::runnables::{RunRequest, RunnableKind, TestOutcome, TestResults};
use bedtime::terminal::TerminalPanel;
use bedtime::workbench::{BedtimeWorldExt as _, Notification, Placement};
use bevy::{ecs::message::MessageCursor, prelude::*};
use std::path::{Path, PathBuf};

pub struct BedCargoPlugin;

impl Plugin for BedCargoPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CargoRuns>()
            .init_resource::<FailureMessages>()
            .add_systems(Update, (run_requests, collect_results, failure_messages));
    }
}

/// Runs started from the gutter: their terminal, and for tests, where
/// libtest logs and the file and module the results are for.
#[derive(Resource, Default)]
struct CargoRuns(Vec<CargoRun>);

/// Failed tests run again quietly for what they said: their file, their
/// name there, and the run.
#[derive(Resource, Default)]
struct FailureMessages(Vec<(PathBuf, String, bedtime::workbench::ManagedTask<Option<String>>)>);

struct CargoRun {
    id: String,
    panel: Entity,
    log: Option<(PathBuf, PathBuf, String)>,
    /// The tests it runs, by name (all of the file's: `None`), forgotten
    /// when it runs again.
    names: Option<Vec<String>>,
    /// It ended and its log was read. The run is kept while its terminal is
    /// open: its Run tab's Rerun restarts the terminal (the same command,
    /// the same log), and once that's seen running it's a new run.
    reported: bool,
    /// Its terminal was seen running: it's over once it isn't (a rerun's
    /// terminal shows the last run's end until it starts).
    running: bool,
    /// The package's folder and `cargo test`'s arguments before `--`.
    rerun: Option<(PathBuf, Vec<String>)>,
}

/// A crate around `file`: its folder and package name.
fn package_of(file: &Path) -> Option<(PathBuf, String)> {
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

/// Whether a package has a library: `src/lib.rs`, or a `[lib]` of its own.
fn has_library(package: &Path) -> bool {
    package.join("src").join("lib.rs").is_file()
        || std::fs::read_to_string(package.join("Cargo.toml"))
            .is_ok_and(|manifest| manifest.lines().any(|line| line.trim() == "[lib]"))
}

/// `--lib` for a package that has none is its binaries (`--bins`): a test
/// in a binary-only package's module ran `cargo test --lib`, which fails
/// with "no library targets found".
fn without_library(target: Vec<String>, has_library: bool) -> Vec<String> {
    if target == ["--lib"] && !has_library {
        vec!["--bins".into()]
    } else {
        target
    }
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
        [src, bin, name] if src == "src" && bin == "bin" => {
            (vec!["--bin".into(), stem(name)], String::new())
        }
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

fn run_requests(world: &mut World, mut cursor: Local<MessageCursor<RunRequest>>) {
    let requests: Vec<RunRequest> = cursor
        .read(world.resource::<Messages<RunRequest>>())
        .cloned()
        .collect();
    for request in requests {
        // Cargo has no Run with Coverage here.
        if request.file.extension().is_none_or(|e| e != "rs") || request.coverage {
            continue;
        }
        if let Err(error) = run(world, &request) {
            world
                .bedtime_mut()
                .notify(Notification::warning(format!("Run: {error}")));
        }
    }
}

fn run(world: &mut World, request: &RunRequest) -> Result<(), String> {
    let (package, name) = package_of(&request.file).ok_or("It isn't in a Cargo package")?;
    let (mut target, module) = target_of(&package, &request.file);
    // `--bin` alone: the package's own binary, named after it.
    if target == ["--bin"] {
        target.push(name.clone());
    }
    // A module of a package without a library is its binaries'.
    target = without_library(target, has_library(&package));
    let qualify = |path: &str| match module.is_empty() {
        true => path.to_owned(),
        false => format!("{module}::{path}"),
    };
    let mut args: Vec<String>;
    let title;
    let mut log = None;
    let mut rerun = None;
    let mut names = None;
    match &request.runnable.kind {
        RunnableKind::Main => {
            args = vec!["run".into(), "-p".into(), name.clone()];
            if target.first().is_some_and(|t| t == "--bin") {
                args.extend(target.clone());
            }
            title = format!("Run {name}");
        }
        RunnableKind::Test { name: test, .. } | RunnableKind::Tests { class: test } => {
            let exact = matches!(request.runnable.kind, RunnableKind::Test { .. });
            let path = qualify(test);
            let file = std::env::temp_dir().join(format!(
                "bed-cargo-test-{}-{}.log",
                std::process::id(),
                path.replace("::", "-")
            ));
            let _ = std::fs::remove_file(&file);
            args = vec!["test".into(), "-p".into(), name.clone()];
            args.extend(target.clone());
            rerun = Some((package.clone(), args.clone()));
            args.extend(["--".into(), path.clone(), "--logfile".into(), file.to_string_lossy().into_owned()]);
            if exact {
                args.push("--exact".into());
            }
            title = format!("Test {}", test.rsplit("::").next().unwrap_or(test));
            log = Some((file, request.file.clone(), module.clone()));
            names = exact.then(|| vec![test.clone()]);
        }
    }
    let id = format!("cargo:{}", args.join(" "));
    let id = id.split(" --logfile").next().unwrap_or(&id).to_owned();
    let existing = world
        .resource::<CargoRuns>()
        .0
        .iter()
        .find(|run| run.id == id)
        .map(|run| run.panel)
        .filter(|panel| world.get::<TerminalPanel>(*panel).is_some());
    let mut terminal = TerminalPanel::command(&title, "cargo", args, &package);
    terminal.show_run_header(true);
    let panel = match existing {
        Some(panel) => {
            world.entity_mut(panel).insert(terminal);
            let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
            panel
        }
        // Where runs are, else split off the editor it was run from, as
        // IntelliJ's Run window.
        None => {
            let open: Vec<Entity> = world.resource::<CargoRuns>().0.iter().map(|run| run.panel).collect();
            let area = open
                .into_iter()
                .filter(|panel| world.get::<TerminalPanel>(*panel).is_some())
                .find_map(|panel| world.get::<bedtime::ui::layouts::InArea>(panel).map(|a| a.0))
                .or_else(|| {
                    let layouts = world.bedtime().layouts();
                    let editor = layouts.active().and_then(|layout| layouts.focused_panel(layout))?;
                    let area = world.get::<bedtime::ui::layouts::InArea>(editor)?.0;
                    world.bedtime_mut().layouts_mut().split_in_two(area)
                });
            let at = area.map_or(Placement::Largest, Placement::In);
            world.bedtime_mut().open_panel_at(terminal, at)?
        }
    };
    // Running again: not as they last went.
    if log.is_some() {
        world
            .get_resource_or_init::<TestResults>()
            .forget(&request.file, names.as_deref());
    }
    let mut runs = world.resource_mut::<CargoRuns>();
    runs.0.retain(|run| run.id != id);
    runs.0.push(CargoRun {
        id,
        panel,
        log,
        names,
        reported: false,
        running: false,
        rerun,
    });
    Ok(())
}

/// Test runs ended: their logs read into `TestResults`. However a run
/// starts (the gutter, or its Run tab's Rerun restarting its terminal), it's
/// seen running, then ended, the same way.
fn collect_results(world: &mut World) {
    // Runs whose terminal has closed are over for good.
    let open: Vec<bool> = world
        .resource::<CargoRuns>()
        .0
        .iter()
        .map(|run| world.get::<TerminalPanel>(run.panel).is_some())
        .collect();
    if open.contains(&false) {
        let mut open = open.into_iter();
        world
            .resource_mut::<CargoRuns>()
            .0
            .retain(|_| open.next().unwrap_or(false));
    }
    let running: Vec<bool> = world
        .resource::<CargoRuns>()
        .0
        .iter()
        .map(|run| {
            world
                .get::<TerminalPanel>(run.panel)
                .is_some_and(|terminal| terminal.is_running())
        })
        .collect();
    let mut ended = Vec::new();
    let mut again = Vec::new();
    for (index, (run, now)) in world
        .resource_mut::<CargoRuns>()
        .0
        .iter_mut()
        .zip(running)
        .enumerate()
    {
        if run.log.is_none() {
            continue;
        }
        if now && !run.running {
            run.running = true;
            if run.reported {
                // Rerun from its Run tab: the same tests again.
                run.reported = false;
                again.push(index);
            }
        } else if !now && run.running {
            run.running = false;
            ended.push(index);
        }
    }
    for index in again {
        let run = &world.resource::<CargoRuns>().0[index];
        let (Some((_, file, _)), names) = (run.log.clone(), run.names.clone()) else {
            continue;
        };
        world
            .get_resource_or_init::<TestResults>()
            .forget(&file, names.as_deref());
    }
    for index in ended {
        world.resource_mut::<CargoRuns>().0[index].reported = true;
        let Some((log, file, module)) = world.resource::<CargoRuns>().0[index].log.clone() else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&log) else {
            continue;
        };
        let _ = std::fs::remove_file(&log);
        let outcomes = parse_log(&text, &module);
        if outcomes.is_empty() {
            continue;
        }
        let failed = outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, TestOutcome::Failed(_)))
            .count();
        let total = outcomes.len();
        // What each failure said: its test run again, quietly (built now).
        if let Some((package, args)) = world.resource::<CargoRuns>().0[index].rerun.clone() {
            for (local, _) in outcomes.iter().filter(|(_, o)| matches!(o, TestOutcome::Failed(_))) {
                let full = match module.is_empty() {
                    true => local.clone(),
                    false => format!("{module}::{local}"),
                };
                let (package, mut args) = (package.clone(), args.clone());
                args.extend(["--".into(), full.clone(), "--exact".into()]);
                let task = world.resource_mut::<bedtime::workbench::ManagedWork>().spawn_task(
                    None,
                    format!("What {full} said"),
                    move |_| {
                        let mut command = std::process::Command::new("cargo");
                        bedtime::host::hide_console(&mut command);
                        let output = command.args(&args).current_dir(&package).output().ok()?;
                        failure_message(&String::from_utf8_lossy(&output.stdout), &full)
                    },
                );
                if let Ok(task) = task {
                    world
                        .resource_mut::<FailureMessages>()
                        .0
                        .push((file.clone(), local.clone(), task));
                }
            }
        }
        world
            .get_resource_or_init::<TestResults>()
            .record(&file, outcomes);
        let run_panel = Some(world.resource::<CargoRuns>().0[index].panel);
        bedtime::code::runnables::show_results(world, run_panel);
        world.bedtime_mut().notify(match failed {
            0 => Notification::info(format!("Tests passed: {total}")),
            n => Notification::warning(format!("Tests failed: {n} of {total}")),
        });
    }
}

/// Failed tests' messages, as their quiet runs end.
fn failure_messages(world: &mut World) {
    let done: Vec<(PathBuf, String, String)> = {
        let mut messages = world.resource_mut::<FailureMessages>();
        let mut done = Vec::new();
        messages.0.retain(|(file, name, task)| match task.try_recv() {
            Ok(message) => {
                if let Some(message) = message {
                    done.push((file.clone(), name.clone(), message));
                }
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        done
    };
    for (file, name, message) in done {
        world
            .get_resource_or_init::<TestResults>()
            .record(&file, [(name, TestOutcome::Failed(message))]);
    }
}

/// What a failed test printed (its panic), from `cargo test`'s output.
pub fn failure_message(output: &str, test: &str) -> Option<String> {
    let start = output.find(&format!("---- {test} stdout ----"))?;
    let body = output[start..].split_once('\n')?.1;
    let end = ["\n\n----", "\n\nfailures:", "\nfailures:"]
        .iter()
        .filter_map(|marker| body.find(marker))
        .min()
        .unwrap_or(body.len());
    let message = body[..end].trim();
    (!message.is_empty()).then(|| message.to_owned())
}

/// libtest's log (`ok a::tests::it`, `failed …`, `ignored …`): each test's
/// path within `module`, and how it went.
pub fn parse_log(text: &str, module: &str) -> Vec<(String, TestOutcome)> {
    text.lines()
        .filter_map(|line| {
            let (status, path) = line.trim().split_once(' ')?;
            let outcome = match status {
                "ok" => TestOutcome::Passed,
                "failed" => TestOutcome::Failed("see its run's output".into()),
                "ignored" => TestOutcome::Skipped,
                _ => return None,
            };
            let path = path.trim();
            let local = match module.is_empty() {
                true => path,
                false => path.strip_prefix(&format!("{module}::"))?,
            };
            Some((local.to_owned(), outcome))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_of_a_package_without_a_library_is_its_binaries() {
        let lib = vec!["--lib".to_owned()];
        assert_eq!(without_library(lib.clone(), true), lib);
        assert_eq!(without_library(lib, false), ["--bins"]);
        let test = vec!["--test".to_owned(), "it".to_owned()];
        assert_eq!(without_library(test.clone(), false), test);
    }

    #[test]
    fn a_file_is_a_target_and_a_module() {
        let package = Path::new("/p");
        assert_eq!(
            target_of(package, Path::new("/p/src/editor/mod.rs")),
            (vec!["--lib".to_owned()], "editor".to_owned())
        );
        assert_eq!(
            target_of(package, Path::new("/p/src/a/b.rs")),
            (vec!["--lib".to_owned()], "a::b".to_owned())
        );
        assert_eq!(
            target_of(package, Path::new("/p/tests/it.rs")),
            (vec!["--test".to_owned(), "it".to_owned()], String::new())
        );
        assert_eq!(
            target_of(package, Path::new("/p/src/main.rs")),
            (vec!["--bin".to_owned()], String::new())
        );
        assert_eq!(package_name("[package]\nname = \"bed\"\n[dependencies]\nname = \"x\"\n").as_deref(), Some("bed"));
    }

    #[test]
    fn a_failures_message_is_its_output() {
        let output = "running 1 test\ntest tests::breaks ... FAILED\n\nfailures:\n\n---- tests::breaks stdout ----\nthread 'tests::breaks' panicked at src/lib.rs:16:9:\nassertion `left == right` failed\n  left: 3\n right: 4\n\nfailures:\n    tests::breaks\n";
        let message = failure_message(output, "tests::breaks").unwrap();
        assert!(message.starts_with("thread 'tests::breaks' panicked"));
        assert!(message.ends_with("right: 4"));
    }

    #[test]
    fn the_log_says_how_each_test_went() {
        let log = "ok a::b::tests::adds\nfailed a::b::tests::breaks\nignored a::b::tests::later\nok other::x\n";
        assert_eq!(
            parse_log(log, "a::b"),
            [
                ("tests::adds".to_owned(), TestOutcome::Passed),
                ("tests::breaks".to_owned(), TestOutcome::Failed("see its run's output".into())),
                ("tests::later".to_owned(), TestOutcome::Skipped),
            ]
        );
    }
}
