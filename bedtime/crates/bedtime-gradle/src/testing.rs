//! Running what the editor's gutter offers in a Gradle build: a test (or a
//! class of them) with its module's test task and `--tests`, a `main` with
//! its module's run target. When a test run ends, its JUnit reports are read
//! and how each test went goes to `TestResults`, which the gutter shows.
use crate::{
    RunTargets,
    project::{RunTarget, TargetKind},
};
use bedtime_code::runnables::{RunRequest, RunnableKind, TestOutcome, TestResults};
use bedtime_workbench::{BedtimeWorldExt as _, Notification};
use bevy::{ecs::message::MessageCursor, prelude::*};
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Test runs going: their terminal, what they report to, since when.
#[derive(Resource, Default)]
pub(crate) struct TestRuns(Vec<TestRun>);

pub(crate) struct TestRun {
    pub target: String,
    /// Where the test task writes its reports.
    reports: PathBuf,
    /// The file the tests are in (its results go there).
    file: PathBuf,
    /// The class they're of: its report's (fresh, or as an up-to-date test
    /// task left it).
    class: String,
    started: SystemTime,
    /// The tests it runs, by name (all of the file's: `None`), forgotten
    /// when it runs again.
    names: Option<Vec<String>>,
    /// Its terminal was seen running: it's over once it isn't. (A rerun's
    /// terminal still shows the last run's end until it restarts.)
    running: bool,
    /// It ended and its results were read. Kept while its terminal is open:
    /// the Run tab's Rerun restarts that terminal, and when it's seen
    /// running again it's a new run of the same tests (`collect_results`).
    ended: bool,
}

/// Run what the gutter asked for, if it's in this build.
pub(crate) fn run_requests(world: &mut World, mut cursor: Local<MessageCursor<RunRequest>>) {
    let requests: Vec<RunRequest> = cursor
        .read(world.resource::<Messages<RunRequest>>())
        .cloned()
        .collect();
    for request in requests {
        let Some(root) = world.resource::<RunTargets>().root().map(Path::to_owned) else {
            continue;
        };
        let file = crate::toolchain::plain_path(&request.file);
        let jvm = file
            .extension()
            .is_some_and(|e| e == "kt" || e == "kts" || e == "java");
        if !jvm || !crate::detekt::inside(&root, &file) {
            continue;
        }
        let result = match &request.runnable.kind {
            RunnableKind::Main => run_main(world, &root, &file),
            RunnableKind::Test { class, name } => {
                let class = class.clone().unwrap_or_default();
                let filter = format!("{class}.{name}");
                run_tests(world, &root, &file, &filter, name, &class)
            }
            RunnableKind::Tests { class } => {
                let simple = class.rsplit(['.', '$']).next().unwrap_or(class).to_owned();
                run_tests(world, &root, &file, class, &simple, class)
            }
        };
        if let Err(error) = result {
            world
                .bedtime_mut()
                .notify(Notification::warning(format!("Run: {error}")));
        }
    }
}

/// The module folder `file` is in: the nearest with a build script.
pub fn module_folder(root: &Path, file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .take_while(|folder| folder.starts_with(root))
        .find(|folder| {
            ["build.gradle.kts", "build.gradle"]
                .iter()
                .any(|script| folder.join(script).is_file())
        })
        .map(Path::to_owned)
}

/// The Gradle path of a module folder (`:feature:album:impl`).
pub fn gradle_path(root: &Path, module: &Path) -> String {
    module
        .strip_prefix(root)
        .map(|relative| {
            relative
                .components()
                .map(|c| format!(":{}", c.as_os_str().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default()
}

/// The task that runs a module's tests in `source_set` (`commonTest`,
/// `test`...): its JVM's, for code every platform shares. `has_source_set`
/// says whether the module has one by that name.
pub fn test_task(source_set: &str, has_source_set: impl Fn(&str) -> bool) -> String {
    let jvm = || {
        if has_source_set("desktopMain") || has_source_set("desktopTest") {
            "desktopTest"
        } else if has_source_set("jvmMain") || has_source_set("jvmTest") {
            "jvmTest"
        } else if has_source_set("androidMain") {
            "testDebugUnitTest"
        } else {
            "allTests"
        }
    };
    match source_set {
        "test" => "test".to_owned(),
        "commonTest" => jvm().to_owned(),
        "androidUnitTest" | "androidTest" => "testDebugUnitTest".to_owned(),
        set if set.ends_with("Test") => set.to_owned(),
        _ => jvm().to_owned(),
    }
}

/// The tests `filter` selects in `file`, as a run target (named after
/// `shown`): its module's test task for the file's source set. The
/// debugger runs them this way too.
pub fn test_target(root: &Path, file: &Path, filter: &str, shown: &str) -> Result<RunTarget, String> {
    let module = module_folder(root, file).ok_or("It isn't in one of the build's modules")?;
    let source_set = file
        .strip_prefix(&module)
        .ok()
        .and_then(|relative| {
            let mut parts = relative.components().map(|c| c.as_os_str().to_string_lossy());
            (parts.next()? == "src").then(|| parts.next()).flatten()
        })
        .map(|set| set.into_owned())
        .unwrap_or_else(|| "test".to_owned());
    let task = test_task(&source_set, |set| module.join("src").join(set).is_dir());
    let path = gradle_path(root, &module);
    Ok(RunTarget {
        id: format!("test:{path}:{filter}"),
        label: format!("Test {shown}"),
        kind: TargetKind::Test {
            filter: filter.to_owned(),
        },
        task: Some(format!("{path}:{task}")),
        unavailable: None,
    })
}

fn run_tests(
    world: &mut World,
    root: &Path,
    file: &Path,
    filter: &str,
    shown: &str,
    class: &str,
) -> Result<(), String> {
    let module = module_folder(root, file).ok_or("It isn't in one of the build's modules")?;
    let source_set = file
        .strip_prefix(&module)
        .ok()
        .and_then(|relative| {
            let mut parts = relative.components().map(|c| c.as_os_str().to_string_lossy());
            (parts.next()? == "src").then(|| parts.next()).flatten()
        })
        .map(|set| set.into_owned())
        .unwrap_or_else(|| "test".to_owned());
    let task = test_task(&source_set, |set| module.join("src").join(set).is_dir());
    let path = gradle_path(root, &module);
    let target = RunTarget {
        id: format!("test:{path}:{filter}"),
        label: format!("Test {shown}"),
        kind: TargetKind::Test {
            filter: filter.to_owned(),
        },
        task: Some(format!("{path}:{task}")),
        unavailable: None,
    };
    let reports = module.join("build").join("test-results").join(&task);
    crate::start_target(world, &target)?;
    // Running again: not as they last went.
    let names = (filter != class).then(|| vec![shown.to_owned()]);
    world
        .get_resource_or_init::<TestResults>()
        .forget(file, names.as_deref());
    let mut runs = world.resource_mut::<TestRuns>();
    runs.0.retain(|run| run.target != target.id);
    runs.0.push(TestRun {
        target: target.id,
        reports,
        file: file.to_owned(),
        class: class.to_owned(),
        started: SystemTime::now(),
        names,
        running: false,
        ended: false,
    });
    Ok(())
}

/// A `main`: the run target of its module that runs one.
fn run_main(world: &mut World, root: &Path, file: &Path) -> Result<(), String> {
    let module = module_folder(root, file).ok_or("It isn't in one of the build's modules")?;
    let path = gradle_path(root, &module);
    let target = world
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
        .map(|target| target.id.clone())
        .ok_or_else(|| format!("{} has no run task for its main", if path.is_empty() { ":" } else { &path }))?;
    crate::run(world, &target)
}

/// Test runs ended: their reports read into `TestResults`. However a run
/// starts again (the gutter, or its Run tab's Rerun restarting its
/// terminal), it's seen running, then ended, the same way.
pub(crate) fn collect_results(world: &mut World) {
    // Runs whose terminal has closed are over for good.
    let panels: Vec<Option<Entity>> = {
        let runs = world.resource::<TestRuns>();
        let targets = world.resource::<RunTargets>();
        runs.0
            .iter()
            .map(|run| {
                targets
                    .panel(&run.target)
                    .filter(|panel| world.get::<bedtime_terminal::TerminalPanel>(*panel).is_some())
            })
            .collect()
    };
    if panels.iter().any(Option::is_none) {
        let mut open = panels.iter().map(Option::is_some);
        world
            .resource_mut::<TestRuns>()
            .0
            .retain(|_| open.next().unwrap_or(false));
    }
    let running: Vec<bool> = panels
        .iter()
        .flatten()
        .map(|panel| {
            world
                .get::<bedtime_terminal::TerminalPanel>(*panel)
                .is_some_and(|terminal| terminal.is_running())
        })
        .collect();
    let mut ended = Vec::new();
    let mut again = Vec::new();
    for (index, (run, now)) in world
        .resource_mut::<TestRuns>()
        .0
        .iter_mut()
        .zip(running)
        .enumerate()
    {
        if now && !run.running {
            run.running = true;
            if run.ended {
                // Rerun from its Run tab: the same tests, from now.
                run.ended = false;
                run.started = SystemTime::now();
                again.push(index);
            }
        } else if !now && run.running {
            run.running = false;
            run.ended = true;
            ended.push(index);
        }
    }
    for index in again {
        let (file, names) = {
            let run = &world.resource::<TestRuns>().0[index];
            (run.file.clone(), run.names.clone())
        };
        world
            .get_resource_or_init::<TestResults>()
            .forget(&file, names.as_deref());
    }
    for index in ended {
        let run = {
            let run = &world.resource::<TestRuns>().0[index];
            Ended {
                target: run.target.clone(),
                reports: run.reports.clone(),
                file: run.file.clone(),
                class: run.class.clone(),
                started: run.started,
            }
        };
        let run_panel = world.resource::<RunTargets>().panel(&run.target);
        let failed_run = run_panel
            .and_then(|panel| world.get::<bedtime_terminal::TerminalPanel>(panel))
            .is_some_and(|terminal| {
                matches!(terminal.status(), bedtime_terminal::TerminalStatus::Exited(Some(exit)) if !exit.success())
            });
        let fresh = std::fs::metadata(run.reports.join(format!("TEST-{}.xml", run.class)))
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified >= run.started);
        let mut outcomes = read_reports(&run.reports, &run.class, run.started);
        // The build failed before the tests ran (a compile error): they
        // didn't pass.
        if failed_run && !fresh {
            outcomes = outcomes
                .into_iter()
                .map(|(name, _)| (name, TestOutcome::Failed("The build failed before the tests ran: see its run's output".into())))
                .collect();
        }
        if outcomes.is_empty() {
            continue;
        }
        let failed = outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, TestOutcome::Failed(_)))
            .count();
        let total = outcomes.len();
        world
            .get_resource_or_init::<TestResults>()
            .record(&run.file, outcomes);
        bedtime_code::runnables::show_results(world, run_panel);
        let summary = match failed {
            0 => format!("Tests passed: {total}"),
            n => format!("Tests failed: {n} of {total}"),
        };
        world.bedtime_mut().notify(if failed == 0 {
            Notification::info(summary)
        } else {
            Notification::warning(summary)
        });
    }
}

/// A run just ended: what its results are read from.
struct Ended {
    target: String,
    reports: PathBuf,
    file: PathBuf,
    class: String,
    started: SystemTime,
}

/// How each test of `class` went, from its JUnit report in `folder`: one
/// written since `since`, or (the test task up to date) the last.
fn read_reports(folder: &Path, class: &str, since: SystemTime) -> Vec<(String, TestOutcome)> {
    let own = folder.join(format!("TEST-{class}.xml"));
    if let Ok(text) = std::fs::read_to_string(&own) {
        return parse_junit(&text);
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut outcomes = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let fresh = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified >= since);
        if fresh
            && path.extension().is_some_and(|e| e == "xml")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            outcomes.extend(parse_junit(&text));
        }
    }
    outcomes
}

/// The test cases in a JUnit XML report: each one's name (without `()` or a
/// KMP target's `[jvm]`) and how it went.
pub fn parse_junit(text: &str) -> Vec<(String, TestOutcome)> {
    let attribute = |tag: &str, name: &str| -> Option<String> {
        let start = tag.find(&format!("{name}=\""))? + name.len() + 2;
        let end = tag[start..].find('"')? + start;
        Some(unescape(&tag[start..end]))
    };
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("<testcase") {
        rest = &rest[at..];
        let tag_end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..tag_end];
        let closed = tag.ends_with('/');
        let body_end = if closed {
            tag_end
        } else {
            rest.find("</testcase>").unwrap_or(rest.len())
        };
        let body = &rest[tag_end.min(body_end)..body_end];
        if let Some(name) = attribute(tag, "name") {
            let name = strip_suffixes(&name);
            let outcome = if let Some(at) = body.find("<failure").or_else(|| body.find("<error")) {
                let failure = &body[at..];
                let tag = &failure[..failure.find('>').unwrap_or(failure.len())];
                // Its message, then the start of its trace.
                let message = attribute(tag, "message").unwrap_or_else(|| "Failed".into());
                let trace_start = failure.find('>').map_or(failure.len(), |at| at + 1);
                let trace_end = failure.find("</").unwrap_or(failure.len()).max(trace_start);
                let trace: Vec<String> = unescape(&failure[trace_start..trace_end])
                    .lines()
                    .take(400)
                    .map(str::to_owned)
                    .collect();
                let trace = trace.join("
");
                // The trace's first line is usually the exception with its
                // message already (`AssertionFailedError: expected: <2>…`).
                let first = trace.lines().next().unwrap_or("");
                TestOutcome::Failed(if trace.trim().is_empty() || first.contains(message.lines().next().unwrap_or(&message)) {
                    if trace.trim().is_empty() { message } else { trace }
                } else {
                    format!("{message}
{trace}")
                })
            } else if body.contains("<skipped") {
                TestOutcome::Skipped
            } else {
                TestOutcome::Passed
            };
            found.push((name, outcome));
        }
        rest = &rest[body_end.min(rest.len())..];
        if rest.len() == text.len() {
            break;
        }
        rest = rest.get(1..).unwrap_or("");
    }
    found
}

/// A test's name without JUnit 5's `()` and a KMP target's `[jvm]`.
fn strip_suffixes(name: &str) -> String {
    let mut name = name.trim();
    if let Some(open) = name.rfind('[')
        && name.ends_with(']')
    {
        name = name[..open].trim_end();
    }
    name.trim_end_matches("()").to_owned()
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#10;", "\n")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_task_is_its_source_sets() {
        let kmp = |set: &str| set == "desktopMain" || set == "androidMain";
        assert_eq!(test_task("commonTest", kmp), "desktopTest");
        assert_eq!(test_task("desktopTest", kmp), "desktopTest");
        assert_eq!(test_task("androidUnitTest", kmp), "testDebugUnitTest");
        assert_eq!(test_task("test", |_| false), "test");
        assert_eq!(test_task("commonTest", |set| set == "jvmMain"), "jvmTest");
    }

    #[test]
    fn junit_reports_say_how_each_test_went() {
        let report = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="a.ThingTest" tests="3" failures="1">
  <testcase name="adds[jvm]" classname="a.ThingTest" time="0.01"/>
  <testcase name="fails()" classname="a.ThingTest" time="0.02">
    <failure message="expected:&lt;2&gt; but was:&lt;3&gt;" type="AssertionError">trace</failure>
  </testcase>
  <testcase name="later" classname="a.ThingTest" time="0">
    <skipped/>
  </testcase>
</testsuite>"#;
        assert_eq!(
            parse_junit(report),
            [
                ("adds".to_owned(), TestOutcome::Passed),
                (
                    "fails".to_owned(),
                    TestOutcome::Failed("expected:<2> but was:<3>
trace".into())
                ),
                ("later".to_owned(), TestOutcome::Skipped),
            ]
        );
    }
}
