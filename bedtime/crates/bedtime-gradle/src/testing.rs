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
    /// A package's tests (from the tree): every class under `file`, a
    /// folder, each one's results recorded to its own file.
    package: bool,
    /// Run with Coverage: the module whose Kover report to read after.
    coverage: Option<PathBuf>,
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
        let covered = request.coverage;
        let result = match &request.runnable.kind {
            RunnableKind::Main => run_main(world, &root, &file),
            RunnableKind::Test { class, name } => {
                let class = class.clone().unwrap_or_default();
                let filter = format!("{class}.{name}");
                run_tests(world, &root, &file, &filter, name, &class, covered)
            }
            RunnableKind::Tests { class } => {
                let simple = class.rsplit(['.', '$']).next().unwrap_or(class).to_owned();
                run_tests(world, &root, &file, class, &simple, class, covered)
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
    // Not this build's: a hidden folder's (`.claude/worktrees/…`, `.git`),
    // or another build inside it (its own settings script), whose path
    // would make a task Gradle doesn't have (`:.claude:…`).
    let relative = file.strip_prefix(root).ok()?;
    if relative
        .components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    {
        return None;
    }
    let nested = file.ancestors().skip(1).take_while(|folder| *folder != root && folder.starts_with(root)).any(|folder| {
        ["settings.gradle.kts", "settings.gradle"]
            .iter()
            .any(|script| folder.join(script).is_file())
    });
    if nested {
        return None;
    }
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
            report: None,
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
    covered: bool,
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
    let mut target = RunTarget {
        id: format!("test:{path}:{filter}"),
        label: format!("Test {shown}"),
        kind: TargetKind::Test {
            filter: filter.to_owned(),
            report: None,
        },
        task: Some(format!("{path}:{task}")),
        unavailable: None,
    };
    // With coverage: its own run, and Kover's report after.
    if covered {
        target.id = format!("{}:coverage", target.id);
        target.label = format!("{} with Coverage", target.label);
        if let TargetKind::Test { report, .. } = &mut target.kind {
            *report = Some(format!("{path}:{}", kover_report_task(&task)));
        }
    }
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
        package: false,
        coverage: covered.then(|| module.clone()),
        running: false,
        ended: false,
    });
    Ok(())
}

/// The package a folder of test sources holds: `<module>/src/<set>Test/kotlin/a/b`
/// is `a.b` (`""` for the source set's own folder or its language root).
/// `None` outside a test source set.
pub fn test_package(module: &Path, folder: &Path) -> Option<String> {
    let relative = folder.strip_prefix(module).ok()?;
    let parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let (src, set) = (parts.first()?, parts.get(1)?);
    if src != "src" || !(set == "test" || set.ends_with("Test")) {
        return None;
    }
    let rest = match parts.get(2).map(String::as_str) {
        Some("kotlin" | "java") => &parts[3..],
        Some(_) => return None,
        None => &parts[2..],
    };
    Some(rest.join("."))
}

/// The tree's "Run Tests in 'a.b'", on a folder of test sources in the build.
pub(crate) fn package_label(world: &World, path: &Path) -> Option<String> {
    let root = crate::toolchain::plain_path(world.get_resource::<RunTargets>()?.root()?);
    let path = crate::toolchain::plain_path(path);
    if !path.is_dir() || !path.starts_with(&root) {
        return None;
    }
    let module = module_folder(&root, &path.join("_"))?;
    let package = test_package(&module, &path)?;
    Some(if package.is_empty() {
        let set = path
            .strip_prefix(&module)
            .ok()
            .and_then(|r| r.components().nth(1))
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("Run All Tests in '{set}'")
    } else {
        format!("Run Tests in '{package}'")
    })
}

pub(crate) fn run_package_action(world: &mut World, folder: &Path) {
    let Some(root) = world.resource::<RunTargets>().root().map(Path::to_owned) else {
        return;
    };
    let root = crate::toolchain::plain_path(&root);
    if let Err(error) = run_package(world, &root, folder) {
        world
            .bedtime_mut()
            .notify(Notification::warning(format!("Run: {error}")));
    }
}

/// The tree's "Run ... with Coverage", on a folder of tests or a test file.
pub(crate) fn coverage_label(world: &World, path: &Path) -> Option<String> {
    if path.is_dir() {
        return package_label(world, path).map(|label| format!("{label} with Coverage"));
    }
    let root = crate::toolchain::plain_path(world.get_resource::<RunTargets>()?.root()?);
    let path = crate::toolchain::plain_path(path);
    let module = module_folder(&root, &path)?;
    test_package(&module, path.parent()?)?;
    let name = path.file_stem()?.to_string_lossy();
    matches!(path.extension()?.to_str()?, "kt" | "java")
        .then(|| format!("Run '{name}' with Coverage"))
}

pub(crate) fn run_coverage_action(world: &mut World, path: &Path) {
    let Some(root) = world.resource::<RunTargets>().root().map(Path::to_owned) else {
        return;
    };
    let root = crate::toolchain::plain_path(&root);
    let result = if path.is_dir() {
        run_package_covered(world, &root, path, true)
    } else {
        run_file_covered(world, &root, path)
    };
    if let Err(error) = result {
        world
            .bedtime_mut()
            .notify(Notification::warning(format!("Run with Coverage: {error}")));
    }
}

/// Kover's XML report task for a module's test task (its variant's).
pub fn kover_report_task(test_task: &str) -> &'static str {
    match test_task {
        "jvmTest" => "koverXmlReportJvm",
        "desktopTest" => "koverXmlReportDesktop",
        "testDebugUnitTest" => "koverXmlReportDebug",
        _ => "koverXmlReport",
    }
}

/// A test file's classes, with coverage.
fn run_file_covered(world: &mut World, root: &Path, file: &Path) -> Result<(), String> {
    let file = crate::toolchain::plain_path(file);
    let module = module_folder(root, &file).ok_or("It isn't in one of the build's modules")?;
    let package = test_package(&module, file.parent().ok_or("No folder")?).ok_or("It isn't a test file")?;
    let class = file.file_stem().ok_or("No name")?.to_string_lossy().into_owned();
    let filter = if package.is_empty() { class.clone() } else { format!("{package}.{class}") };
    let mut target = test_target(root, &file, &filter, &format!("'{class}' with Coverage"))?;
    target.id = format!("{}:coverage", target.id);
    let task = target.task.as_deref().and_then(|t| t.rsplit(':').next()).unwrap_or("test").to_owned();
    if let TargetKind::Test { report, .. } = &mut target.kind {
        *report = Some(format!("{}:{}", gradle_path(root, &module), kover_report_task(&task)));
    }
    let reports = module.join("build").join("test-results").join(&task);
    crate::start_target(world, &target)?;
    world.get_resource_or_init::<TestResults>().forget(&file, None);
    let mut runs = world.resource_mut::<TestRuns>();
    runs.0.retain(|run| run.target != target.id);
    runs.0.push(TestRun {
        target: target.id,
        reports,
        file: file.clone(),
        class: filter,
        started: SystemTime::now(),
        names: None,
        package: false,
        coverage: Some(module),
        running: false,
        ended: false,
    });
    Ok(())
}

/// Every test class under `folder` (its package and those inside it), in
/// one run of its module's test task.
fn run_package(world: &mut World, root: &Path, folder: &Path) -> Result<(), String> {
    run_package_covered(world, root, folder, false)
}

fn run_package_covered(world: &mut World, root: &Path, folder: &Path, covered: bool) -> Result<(), String> {
    let folder = crate::toolchain::plain_path(folder);
    let probe = folder.join("_");
    let module = module_folder(root, &probe).ok_or("It isn't in one of the build's modules")?;
    let package = test_package(&module, &folder).ok_or("It isn't a folder of tests")?;
    let filter = if package.is_empty() {
        "*".to_owned()
    } else {
        format!("{package}.*")
    };
    let shown = if package.is_empty() {
        folder.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    } else {
        package.clone()
    };
    let mut target = test_target(root, &probe, &filter, &format!("in '{shown}'"))?;
    let task = target
        .task
        .as_deref()
        .and_then(|task| task.rsplit(':').next())
        .unwrap_or("test")
        .to_owned();
    if covered {
        target.id = format!("{}:coverage", target.id);
        target.label = format!("{} with Coverage", target.label);
        if let TargetKind::Test { report, .. } = &mut target.kind {
            *report = Some(format!("{}:{}", gradle_path(root, &module), kover_report_task(&task)));
        }
    }
    let reports = module.join("build").join("test-results").join(&task);
    crate::start_target(world, &target)?;
    // Running again: none of them as they last went.
    let files = source_files(&folder);
    let mut results = world.get_resource_or_init::<TestResults>();
    for file in &files {
        results.forget(file, None);
    }
    let mut runs = world.resource_mut::<TestRuns>();
    runs.0.retain(|run| run.target != target.id);
    runs.0.push(TestRun {
        target: target.id,
        reports,
        file: folder.clone(),
        class: package,
        started: SystemTime::now(),
        names: None,
        package: true,
        coverage: covered.then(|| module.clone()),
        running: false,
        ended: false,
    });
    Ok(())
}

/// The Kotlin and Java files under `folder`.
fn source_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(at) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|e| e == "kt" || e == "java")
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The file under `folder` declaring `class` (qualified; a nested class
/// is its outer one's): `Outer.kt`, else the file that declares it.
fn class_file(files: &[PathBuf], class: &str) -> Option<PathBuf> {
    let simple = class.rsplit('.').next().unwrap_or(class);
    let outer = simple.split('$').next().unwrap_or(simple);
    files
        .iter()
        .find(|file| file.file_stem().is_some_and(|stem| stem == outer))
        .or_else(|| {
            files.iter().find(|file| {
                std::fs::read_to_string(file).is_ok_and(|text| {
                    text.lines().any(|line| {
                        let words: Vec<&str> = line.split_whitespace().collect();
                        words.windows(2).any(|pair| {
                            matches!(pair[0], "class" | "object")
                                && pair[1].trim_end_matches(['(', '{', ':', '<']) == outer
                        })
                    })
                })
            })
        })
        .cloned()
}

/// Each class's results in `folder`'s reports for `package` (and the
/// packages inside it): those written since `since`, or (the task up to
/// date) the last ones.
fn read_package_reports(
    folder: &Path,
    package: &str,
    since: SystemTime,
) -> Vec<(String, Vec<(String, TestOutcome)>)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut fresh = Vec::new();
    let mut all = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(class) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("TEST-"))
            .and_then(|name| name.strip_suffix(".xml"))
            .map(str::to_owned)
        else {
            continue;
        };
        if !package.is_empty() && !class.starts_with(&format!("{package}.")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let new = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified >= since);
        let read = (class, parse_junit(&text));
        if new {
            fresh.push(read);
        } else {
            all.push(read);
        }
    }
    let mut found = if fresh.is_empty() { all } else { fresh };
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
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
    // Coverage shows after the results, in front of them.
    let mut covered: Vec<(PathBuf, Ended)> = Vec::new();
    for index in ended {
        let (run, coverage) = {
            let run = &world.resource::<TestRuns>().0[index];
            (
                Ended {
                    target: run.target.clone(),
                    reports: run.reports.clone(),
                    file: run.file.clone(),
                    class: run.class.clone(),
                    started: run.started,
                    package: run.package,
                },
                run.coverage.clone(),
            )
        };
        if let Some(module) = coverage {
            covered.push((module, run.clone()));
        }
        if run.package {
            package_ended(world, &run);
            continue;
        }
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
    for (module, run) in covered {
        show_coverage(world, &module, &run);
    }
}

/// A run with coverage ended: Kover's report (the newest)
/// to the gutters and the Test Coverage panel.
fn show_coverage(world: &mut World, module: &Path, run: &Ended) {
    let folder = module.join("build").join("reports").join("kover");
    let newest = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "xml"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path);
    let Some(report) = newest else {
        world.bedtime_mut().notify(Notification::warning(
            "Run with Coverage: no Kover report was written (is Kover applied to the module?)",
        ));
        return;
    };
    let Ok(xml) = std::fs::read_to_string(&report) else {
        return;
    };
    let mut files = std::collections::BTreeMap::new();
    let sets: Vec<PathBuf> = std::fs::read_dir(module.join("src"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    for (package, name, file) in bedtime_code::coverage::parse_jacoco(&xml) {
        let found = sets.iter().find_map(|set| {
            ["kotlin", "java"].iter().find_map(|language| {
                let path = set.join(language).join(&package).join(&name);
                path.is_file().then_some(path)
            })
        });
        if let Some(path) = found {
            files.insert(path, file);
        }
    }
    let root = world.resource::<RunTargets>().root().map(Path::to_owned);
    let shown = run.class.trim_end_matches(".*");
    let title = if shown.is_empty() || shown == "*" {
        "Coverage".to_owned()
    } else {
        format!("Coverage of {}", shown.rsplit('.').next().unwrap_or(shown))
    };
    bedtime_code::coverage::Coverage::show(world, title, root, files);
}

/// A run just ended: what its results are read from.
#[derive(Clone)]
struct Ended {
    target: String,
    reports: PathBuf,
    file: PathBuf,
    class: String,
    started: SystemTime,
    package: bool,
}

/// A package's run ended: each class's results to its file, and one
/// summary of them all.
fn package_ended(world: &mut World, run: &Ended) {
    let run_panel = world.resource::<RunTargets>().panel(&run.target);
    let failed_run = run_panel
        .and_then(|panel| world.get::<bedtime_terminal::TerminalPanel>(panel))
        .is_some_and(|terminal| {
            matches!(terminal.status(), bedtime_terminal::TerminalStatus::Exited(Some(exit)) if !exit.success())
        });
    let classes = read_package_reports(&run.reports, &run.class, run.started);
    if classes.is_empty() {
        if failed_run {
            world.bedtime_mut().notify(Notification::warning(
                "The tests didn't run: see the run's output",
            ));
        }
        return;
    }
    let files = source_files(&run.file);
    let (mut total, mut failed, mut classes_run) = (0, 0, 0);
    for (class, outcomes) in classes {
        let Some(file) = class_file(&files, &class) else {
            continue;
        };
        classes_run += 1;
        total += outcomes.len();
        failed += outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, TestOutcome::Failed(_)))
            .count();
        world
            .get_resource_or_init::<TestResults>()
            .record(&file, outcomes);
    }
    bedtime_code::runnables::show_results(world, run_panel);
    let classes = if classes_run == 1 { "1 class".to_owned() } else { format!("{classes_run} classes") };
    let summary = match failed {
        0 => format!("Tests passed: {total} in {classes}"),
        n => format!("Tests failed: {n} of {total} in {classes}"),
    };
    world.bedtime_mut().notify(if failed == 0 {
        Notification::info(summary)
    } else {
        Notification::warning(summary)
    });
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
    fn test_folders_name_their_package() {
        let module = Path::new("/p/app");
        let at = |rest: &str| test_package(module, &module.join(rest));
        assert_eq!(at("src/test/kotlin/com/example"), Some("com.example".into()));
        assert_eq!(at("src/commonTest/kotlin"), Some(String::new()));
        assert_eq!(at("src/androidUnitTest/java/a"), Some("a".into()));
        assert_eq!(at("src/test"), Some(String::new()));
        assert_eq!(at("src/main/kotlin/com"), None);
        assert_eq!(at("build/x"), None);
    }

    #[test]
    fn hidden_folders_and_builds_inside_are_not_this_builds_modules() {
        let root = std::env::temp_dir().join(format!("bed-modules-{}", std::process::id()));
        let module = root.join("feature").join("chat");
        let copy = root.join(".claude").join("worktrees").join("x").join("feature");
        let nested = root.join("tools").join("plugin");
        for folder in [&module, &copy, &nested] {
            std::fs::create_dir_all(folder.join("src")).unwrap();
            std::fs::write(folder.join("build.gradle.kts"), "").unwrap();
        }
        std::fs::write(root.join("tools").join("settings.gradle.kts"), "").unwrap();
        assert_eq!(module_folder(&root, &module.join("src").join("A.kt")), Some(module.clone()));
        assert_eq!(module_folder(&root, &copy.join("src").join("A.kt")), None);
        assert_eq!(module_folder(&root, &nested.join("src").join("A.kt")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn package_reports_are_read_by_class_and_classes_found_by_file() {
        let dir = std::env::temp_dir().join(format!("bed-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/a/b")).unwrap();
        let report = |class: &str| {
            format!(r#"<testsuite name="{class}"><testcase name="works" classname="{class}"/></testsuite>"#)
        };
        std::fs::write(dir.join("TEST-a.b.OneTest.xml"), report("a.b.OneTest")).unwrap();
        std::fs::write(dir.join("TEST-a.TwoTest.xml"), report("a.TwoTest")).unwrap();
        std::fs::write(dir.join("TEST-z.Other.xml"), report("z.Other")).unwrap();
        let read = read_package_reports(&dir, "a", SystemTime::UNIX_EPOCH);
        let classes: Vec<&str> = read.iter().map(|(class, _)| class.as_str()).collect();
        assert_eq!(classes, ["a.TwoTest", "a.b.OneTest"]);
        std::fs::write(dir.join("src/a/b/OneTest.kt"), "class OneTest {}\n").unwrap();
        std::fs::write(dir.join("src/a/Tests.kt"), "class TwoTest {}\nclass Three\n").unwrap();
        let files = source_files(&dir.join("src"));
        assert_eq!(class_file(&files, "a.b.OneTest"), Some(dir.join("src/a/b/OneTest.kt")));
        assert_eq!(class_file(&files, "a.TwoTest"), Some(dir.join("src/a/Tests.kt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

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
