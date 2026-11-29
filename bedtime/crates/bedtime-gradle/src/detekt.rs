//! detekt in the editor, as IntelliJ's detekt plugin has it: a Kotlin file
//! open in an editor is linted when it's opened and each time it's saved,
//! and the findings show with the language server's diagnostics.
//!
//! It's the build's own detekt: an init script (`detekt.gradle`) asks the
//! build, once per build, for its detekt classpath, plugins (the
//! formatting rules, the build's own rule projects, built first), config
//! files, baseline and flags. A build without the detekt plugin isn't
//! linted. detekt then runs on the file alone, with the build's root as its
//! base path, and reports in SARIF.
//!
//! Auto-Correct with detekt ([`DetektAutoCorrect`]) is the plugin's
//! AutoCorrect: detekt fixes what its rules can (the formatting rules
//! mostly) in a copy of the editor's text, which then replaces the text as
//! one undoable edit. The file itself isn't touched.
use crate::{RunTargets, discovery::quiet_command, toolchain};
use bedtime_code::{
    EditorPanel,
    editor::{BufferEdit, Diagnostic, DiagnosticSeverity, Diagnostics, TextBuffer},
    lint::LintDiagnostics,
};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, DocumentId,
    DocumentReference, EditOptions, Handler, ManagedTask, ManagedWork, Notification,
};
use bevy::prelude::*;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime},
};

const INIT_SCRIPT: &str = include_str!("detekt.gradle");
/// A file's lint gives up after this long.
const RUN_TIMEOUT: Duration = Duration::from_secs(120);

pub struct DetektPlugin;

impl Plugin for DetektPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Detekt>()
            .add_action_handler::<DetektAutoCorrect>(
                Handler::new(auto_correct).available_when(|world, panel| {
                    panel.is_some_and(|panel| world.get::<EditorPanel>(panel).is_some())
                }),
            )
            .add_systems(Update, (lint, apply_corrections));
        app.world_mut()
            .get_resource_or_init::<bedtime_code::lsp::LocalCodeActions>()
            .0
            .push(fixes_at);
    }
}

/// Alt+Enter on a detekt finding: detekt's fix for it (its auto-correct,
/// kept to the finding's lines), and for the whole file.
fn fixes_at(world: &World, panel: Entity, range: std::ops::Range<usize>) -> Vec<bedtime_code::lsp::LocalAction> {
    use bedtime_code::lsp::LocalAction;
    let Some(document) = world.get::<DocumentReference>(panel).map(DocumentReference::document) else {
        return Vec::new();
    };
    let workbench = world.bedtime();
    let (Ok(info), Ok(text)) = (
        workbench.inspect_document(document),
        workbench
            .cast_document::<TextBuffer>(document)
            .and_then(|handle| workbench.read_document(handle).cloned()),
    ) else {
        return Vec::new();
    };
    let Some(report) = world
        .get::<LintDiagnostics>(document.entity())
        .and_then(|lint| lint.report.clone())
        .filter(|report| report.revision == info.revision)
    else {
        return Vec::new();
    };
    // The caret's lines.
    let lines = |range: std::ops::Range<usize>| {
        let start = text.line_start(text.line_of(range.start.min(text.len())));
        let end_line = text.line_of(range.end.min(text.len())) + 1;
        let end = if end_line >= text.line_count() { text.len() } else { text.line_start(end_line) };
        start..end
    };
    let around = lines(range);
    let mut actions = Vec::new();
    let mut rules = Vec::new();
    for finding in report.items() {
        if finding.range.start > around.end || finding.range.end < around.start {
            continue;
        }
        let Some(rule) = finding
            .message
            .strip_prefix("detekt · ")
            .and_then(|rest| rest.split(':').next())
            .map(str::to_owned)
        else {
            continue;
        };
        if rules.contains(&rule) {
            continue;
        }
        rules.push(rule.clone());
        let only = lines(finding.range.clone());
        actions.push(LocalAction {
            title: format!("Fix '{rule}' with detekt"),
            run: std::sync::Arc::new(move |world: &mut World, panel: Entity| {
                start_correction(world, panel, Some((only.clone(), rule.clone())))
            }),
        });
    }
    if !actions.is_empty() {
        actions.push(LocalAction {
            title: "Auto-correct the file with detekt".to_owned(),
            run: std::sync::Arc::new(|world: &mut World, panel: Entity| start_correction(world, panel, None)),
        });
    }
    actions
}

/// Fix what detekt can in the focused Kotlin file, as the detekt plugin's
/// AutoCorrect does.
pub struct DetektAutoCorrect;
impl Action for DetektAutoCorrect {
    const KEY: &'static str = "gradle.detekt_auto_correct";
    const LABEL: &'static str = "Auto-Correct with detekt";
}

/// How the build runs detekt.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub classpath: Vec<PathBuf>,
    pub plugins: Vec<PathBuf>,
    pub config: Vec<PathBuf>,
    /// The baseline's file name, looked for in each file's module.
    pub baseline: Option<String>,
    pub build_upon_default_config: bool,
    pub all_rules: bool,
}

/// One finding: where (1-based line and column, as detekt counts) and what.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub rule: String,
    pub message: String,
    pub severity: DiagnosticSeverity,
    pub start: (usize, usize),
    pub end: Option<(usize, usize)>,
}

enum State {
    Asking(ManagedTask<Result<Option<Setup>, String>>),
    Ready(Arc<Setup>),
    /// The build doesn't use detekt, or couldn't say how.
    Off,
}

#[derive(Resource, Default)]
struct Detekt {
    builds: HashMap<PathBuf, State>,
    /// Lints running: the document's revision they're of.
    running: HashMap<Entity, (u64, ManagedTask<Result<Vec<Finding>, String>>)>,
    /// The revision each document was last linted at.
    linted: HashMap<Entity, u64>,
    /// Auto-corrections running: the document's text they started from, at
    /// its revision; what detekt made of it.
    /// With `Some`, only the corrections in those bytes (a finding's lines,
    /// and its rule) are applied.
    correcting: HashMap<
        Entity,
        (u64, TextBuffer, ManagedTask<Result<String, String>>, Option<(std::ops::Range<usize>, String)>),
    >,
}

/// The focused editor's Kotlin file, given to detekt to fix.
fn auto_correct(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    start_correction(world, panel, None)
}

/// Have detekt correct `panel`'s Kotlin file; with `only`, the corrections
/// in those bytes are applied (the lines of one finding, and its rule).
fn start_correction(
    world: &mut World,
    panel: Entity,
    only: Option<(std::ops::Range<usize>, String)>,
) -> Result<(), String> {
    let document = world
        .get::<DocumentReference>(panel)
        .ok_or("No document is shown")?
        .document();
    let root = world
        .get_resource::<RunTargets>()
        .and_then(|targets| targets.root().map(Path::to_owned))
        .ok_or("detekt runs in a Gradle build, and this isn't one")?;
    let file = world
        .bedtime()
        .document_file(document)
        .map(|file| toolchain::plain_path(&file))
        .filter(|file| inside(&root, file))
        .filter(|file| file.extension().is_some_and(|e| e == "kt" || e == "kts"))
        .ok_or("detekt corrects the build's Kotlin files")?;
    let setup = match world.resource::<Detekt>().builds.get(&root) {
        Some(State::Ready(setup)) => setup.clone(),
        Some(State::Off) => return Err("This build doesn't use detekt".into()),
        Some(State::Asking(_)) => {
            return Err("Still asking the build how it runs detekt; try again shortly".into());
        }
        None => {
            ask(world, &root, &file);
            return Err("Asking the build how it runs detekt; try again shortly".into());
        }
    };
    if world.resource::<Detekt>().correcting.contains_key(&document.0) {
        return Ok(());
    }
    let workbench = world.bedtime();
    let revision = workbench
        .inspect_document(document)
        .map_err(|e| e.to_string())?
        .revision;
    let text = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle).cloned())
        .map_err(|e| e.to_string())?;
    let source = text.to_string();
    let task = world
        .resource_mut::<ManagedWork>()
        .spawn_task(
            None,
            format!(
                "detekt auto-correct {}",
                file.file_name().unwrap_or_default().to_string_lossy()
            ),
            move |_| correct(&setup, &root, &file, &source),
        )
        .map_err(|e| e.to_string())?;
    world
        .resource_mut::<Detekt>()
        .correcting
        .insert(document.0, (revision, text, task, only));
    Ok(())
}

/// What detekt makes of `source` (`file`'s text) with `--auto-correct`: run
/// on a copy beside the `.editorconfig` that applies to `file`.
fn correct(setup: &Setup, root: &Path, file: &Path, source: &str) -> Result<String, String> {
    static COPIES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "bed-detekt-fix-{}-{}",
        std::process::id(),
        COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let result = (|| {
        let copy = folder.join(file.file_name().unwrap_or_default());
        std::fs::write(&copy, source).map_err(|e| e.to_string())?;
        if let Some(editorconfig) = file
            .ancestors()
            .skip(1)
            .take_while(|folder| folder.starts_with(root))
            .map(|folder| folder.join(".editorconfig"))
            .find(|path| path.is_file())
        {
            let _ = std::fs::copy(editorconfig, folder.join(".editorconfig"));
        }
        let args = correction_arguments(setup, root, file, &copy);
        let (code, errors) = detekt(&folder, setup, &args)?;
        // 0: clean; 2: findings left that it couldn't fix.
        if !matches!(code, Some(0 | 2)) {
            return Err(errors
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("detekt failed")
                .to_owned());
        }
        std::fs::read_to_string(&copy).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_dir_all(&folder);
    result
}

/// detekt's arguments for correcting `copy`, a copy of `file`: as for
/// linting `file` (its config, plugins and baseline), on the copy, with no
/// report and no base path (the copy isn't under it).
pub fn correction_arguments(setup: &Setup, root: &Path, file: &Path, copy: &Path) -> Vec<String> {
    let lint = arguments(setup, root, file, Path::new("unused"));
    let mut args = Vec::new();
    let mut pairs = lint.into_iter();
    while let Some(arg) = pairs.next() {
        match arg.as_str() {
            "--input" => {
                pairs.next();
                args.extend(["--input".to_owned(), copy.to_string_lossy().into_owned()]);
            }
            "--base-path" | "--report" => {
                pairs.next();
            }
            _ => args.push(arg),
        }
    }
    args.push("--auto-correct".to_owned());
    args
}

/// Finished auto-corrections: the corrected text replaces the document's,
/// as one undoable edit, if it hasn't changed since.
fn apply_corrections(world: &mut World) {
    #[allow(clippy::type_complexity)]
    let finished: Vec<(Entity, u64, TextBuffer, Result<String, String>, Option<(std::ops::Range<usize>, String)>)> = {
        let mut detekt = world.resource_mut::<Detekt>();
        let done: Vec<(Entity, Result<String, String>)> = detekt
            .correcting
            .iter()
            .filter_map(|(document, (_, _, task, _))| match task.try_recv() {
                Ok(result) => Some((*document, result)),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(_) => Some((*document, Err("detekt stopped".into()))),
            })
            .collect();
        done.into_iter()
            .filter_map(|(document, result)| {
                let (revision, text, _, only) = detekt.correcting.remove(&document)?;
                Some((document, revision, text, result, only))
            })
            .collect()
    };
    for (document, revision, text, result, only) in finished {
        let corrected = match result {
            Ok(corrected) => corrected,
            Err(error) => {
                world
                    .bedtime_mut()
                    .notify(Notification::warning(format!("detekt: {error}")));
                continue;
            }
        };
        let edits = corrections(&text, &corrected).map(|mut edits| {
            // One finding's fix: the corrections that reach its lines.
            if let Some((lines, _)) = &only {
                edits.retain(|edit| {
                    let range = edit.range();
                    range.start <= lines.end && range.end >= lines.start
                });
            }
            edits
        });
        let Some(edits) = edits.filter(|edits| !edits.is_empty()) else {
            let message = match &only {
                Some((_, rule)) => format!("detekt: it can't correct '{rule}' by itself"),
                None => "detekt: nothing to correct".to_owned(),
            };
            world.bedtime_mut().notify(Notification::info(message));
            continue;
        };
        let id = DocumentId(document);
        let applied = world
            .bedtime()
            .cast_document::<TextBuffer>(id)
            .and_then(|handle| {
                world.bedtime_mut().edit_document_transaction(
                    handle,
                    revision,
                    edits,
                    EditOptions::new("detekt auto-correct"),
                )
            });
        if applied.is_err() {
            world.bedtime_mut().notify(Notification::warning(
                "detekt: the file changed while it was being corrected; try again",
            ));
        }
    }
}

/// The edits that turn `text` into `corrected`, one each run of changed
/// lines, last first (each range still where it was), applied as one undo
/// step. One edit over everything between the first change and the last
/// (as this once was) dropped the folds in it (the imports opened) and the
/// colours until the next parse, and the doc comments in it were shown as
/// their source for a frame: a flicker. `None` when they're the same.
pub fn corrections(text: &TextBuffer, corrected: &str) -> Option<Vec<BufferEdit>> {
    let new = TextBuffer::from(corrected);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let row_start = |text: &TextBuffer, row: usize| {
        if row >= text.line_count() { text.len() } else { text.line_start(row) }
    };
    let Some(ranges) = bedtime_code::editor::diff::compare(text, &new, &cancel) else {
        let (range, replacement) = difference(&text.to_string(), corrected)?;
        return Some(vec![BufferEdit::new(range, replacement)]);
    };
    let edits: Vec<BufferEdit> = ranges
        .iter()
        .rev()
        .map(|change| {
            let old = row_start(text, change.old.start)..row_start(text, change.old.end);
            let replacement = new.range_text(row_start(&new, change.new.start)..row_start(&new, change.new.end));
            BufferEdit::new(old, replacement.as_str())
        })
        .collect();
    (!edits.is_empty()).then_some(edits)
}

/// The one edit that turns `old` into `new`: the bytes between what they
/// start and end with alike, and what replaces them. `None` when they're
/// the same.
pub fn difference(old: &str, new: &str) -> Option<(std::ops::Range<usize>, String)> {
    if old == new {
        return None;
    }
    let mut start = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = old[start..]
        .bytes()
        .rev()
        .zip(new[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - end) || !new.is_char_boundary(new.len() - end) {
        end -= 1;
    }
    Some((
        start..old.len() - end,
        new[start..new.len() - end].to_owned(),
    ))
}

fn lint(world: &mut World) {
    let Some(root) = world
        .get_resource::<RunTargets>()
        .and_then(|targets| targets.root().map(Path::to_owned))
    else {
        return;
    };
    // Finished lints: their findings, if the text is still what was linted.
    let finished: Vec<(Entity, u64, Result<Vec<Finding>, String>)> = {
        let detekt = world.resource::<Detekt>();
        detekt
            .running
            .iter()
            .filter_map(|(&document, (revision, task))| {
                task.try_recv().ok().map(|result| (document, *revision, result))
            })
            .collect()
    };
    for (document, revision, result) in finished {
        world.resource_mut::<Detekt>().running.remove(&document);
        match result {
            Ok(findings) => {
                info!("detekt: {} finding(s)", findings.len());
                show(world, document, revision, &findings)
            }
            Err(error) => {
                warn!("detekt: {error}");
                world.bedtime_mut().notify(Notification::warning(format!(
                    "detekt: {}",
                    error.lines().next().unwrap_or_default()
                )));
            }
        }
    }
    // The build's setup, asked for once.
    let asked = match world.resource::<Detekt>().builds.get(&root) {
        Some(State::Asking(task)) => task.try_recv().ok(),
        _ => None,
    };
    if let Some(result) = asked {
        let state = match result {
            Ok(Some(setup)) => State::Ready(Arc::new(setup)),
            Ok(None) => State::Off,
            Err(error) => {
                warn!("detekt setup: {error}");
                world.bedtime_mut().notify(Notification::warning(format!(
                    "detekt isn't linting: {}",
                    error.lines().next().unwrap_or_default()
                )));
                State::Off
            }
        };
        world.resource_mut::<Detekt>().builds.insert(root.clone(), state);
    }

    // Kotlin files open in editors, saved, not yet linted at their revision.
    let documents: Vec<Entity> = world
        .query_filtered::<&DocumentReference, With<EditorPanel>>()
        .iter(world)
        .map(|reference| reference.document().entity())
        .collect();
    for document in documents {
        let id = DocumentId(document);
        let Some(file) = world.bedtime().document_file(id) else {
            continue;
        };
        // Documents can have the verbatim spelling (`\\?\C:\…`); the root
        // has the plain one.
        let file = toolchain::plain_path(&file);
        if !inside(&root, &file)
            || !file
                .extension()
                .is_some_and(|extension| extension == "kt" || extension == "kts")
        {
            continue;
        }
        let Ok(info) = world.bedtime().inspect_document(id) else {
            continue;
        };
        let detekt = world.resource::<Detekt>();
        if info.dirty
            || info.saving
            || detekt.linted.get(&document) == Some(&info.revision)
            || detekt.running.contains_key(&document)
        {
            continue;
        }
        let setup = match detekt.builds.get(&root) {
            Some(State::Ready(setup)) => setup.clone(),
            Some(_) => continue,
            None => {
                ask(world, &root, &file);
                continue;
            }
        };
        let revision = info.revision;
        let base = root.clone();
        debug!("detekt: linting {}", file.display());
        let task = world.resource_mut::<ManagedWork>().spawn_task(
            None,
            format!("detekt {}", file.file_name().unwrap_or_default().to_string_lossy()),
            move |_| run(&setup, &base, &file),
        );
        let mut detekt = world.resource_mut::<Detekt>();
        detekt.linted.insert(document, revision);
        if let Ok(task) = task {
            detekt.running.insert(document, (revision, task));
        }
    }
}

/// Whether `file` is under `root`, as Windows compares paths (ignoring case).
pub(crate) fn inside(root: &Path, file: &Path) -> bool {
    if cfg!(windows) {
        let lower = |path: &Path| path.to_string_lossy().to_lowercase().replace('/', "\\");
        let (root, file) = (lower(root), lower(file));
        file.strip_prefix(root.trim_end_matches('\\'))
            .is_some_and(|rest| rest.starts_with('\\'))
    } else {
        file.starts_with(root)
    }
}

/// Ask the build how it runs detekt, from `file`'s module.
fn ask(world: &mut World, root: &Path, file: &Path) {
    let key = root.to_owned();
    let root = root.to_owned();
    let module = module_path(&root, file);
    info!("detekt: asking the build at {} ({module}) how it runs detekt", root.display());
    let cache = bedtime_code::lsp::environment::cache_directory().join("detekt");
    let task = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "Ask the build how it runs detekt",
        move |_| setup(&root, &module, &cache),
    );
    if let Ok(task) = task {
        world
            .resource_mut::<Detekt>()
            .builds
            .insert(key, State::Asking(task));
    }
}

/// The Gradle path of the module `file` is in (`:feature:album:impl`), or
/// the root's (empty).
fn module_path(root: &Path, file: &Path) -> String {
    file.ancestors()
        .skip(1)
        .take_while(|folder| folder.starts_with(root))
        .find(|folder| {
            ["build.gradle.kts", "build.gradle"]
                .iter()
                .any(|script| folder.join(script).is_file())
        })
        .and_then(|folder| folder.strip_prefix(root).ok())
        .map(|relative| {
            relative
                .components()
                .map(|c| format!(":{}", c.as_os_str().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default()
}

/// The build's detekt setup, kept in `cache` until a build file changes.
/// `None`: the module doesn't apply detekt.
fn setup(root: &Path, module: &str, cache: &Path) -> Result<Option<Setup>, String> {
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let key = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        root.hash(&mut hasher);
        hasher.finish()
    };
    let out = cache.join(format!("setup-{key:016x}.txt"));
    let changed = |since: SystemTime| {
        ["settings.gradle.kts", "settings.gradle", "build.gradle.kts", "gradle/libs.versions.toml"]
            .iter()
            .chain(&["build-logic", "buildSrc"])
            .any(|name| newer(&root.join(name), since, 3))
    };
    let kept = std::fs::metadata(&out)
        .and_then(|m| m.modified())
        .ok()
        .filter(|&written| !changed(written))
        .and_then(|_| std::fs::read_to_string(&out).ok())
        .map(|text| parse_setup(&text))
        .filter(|setup| setup.classpath.iter().all(|jar| jar.is_file()));
    if let Some(setup) = kept {
        return Ok((!setup.classpath.is_empty()).then_some(setup));
    }
    let script = cache.join("detekt.init.gradle");
    if std::fs::read_to_string(&script).ok().as_deref() != Some(INIT_SCRIPT) {
        std::fs::write(&script, INIT_SCRIPT).map_err(|e| format!("{}: {e}", script.display()))?;
    }
    let _ = std::fs::remove_file(&out);
    let host = toolchain::Host::current();
    let gradle = toolchain::gradle_wrapper(root, host.platform);
    if !gradle.is_file() {
        return Ok(None);
    }
    let task = format!("{module}:bedDetektSetup");
    let mut command = quiet_command(toolchain::plain_path(&gradle));
    command
        .current_dir(toolchain::plain_path(root))
        .arg("--init-script")
        .arg(&script)
        .args(["--no-configuration-cache", "--console=plain", "-q", &task])
        .arg(format!("-PbedDetektOut={}", out.display()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(home) = toolchain::java_home(&host) {
        command.env("JAVA_HOME", home);
    }
    let output = command
        .output()
        .map_err(|e| format!("Gradle couldn't start: {e}"))?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        if errors.contains("not found in project") || errors.contains("bedDetektSetup' not found")
        {
            // No detekt here: remembered, so it isn't asked again.
            let _ = std::fs::write(&out, "");
            return Ok(None);
        }
        return Err(errors
            .lines()
            .skip_while(|line| !line.contains("What went wrong"))
            .nth(1)
            .unwrap_or("The build couldn't say how it runs detekt")
            .trim()
            .to_owned());
    }
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let setup = parse_setup(&text);
    Ok((!setup.classpath.is_empty()).then_some(setup))
}

/// Whether `path` (a file, or a folder's files `depth` deep) changed after
/// `since`.
fn newer(path: &Path, since: SystemTime, depth: usize) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if metadata.is_file() {
        return metadata.modified().is_ok_and(|modified| modified > since);
    }
    depth > 0
        && std::fs::read_dir(path).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                name != "build" && name != ".gradle" && newer(&entry.path(), since, depth - 1)
            })
        })
}

pub fn parse_setup(text: &str) -> Setup {
    let mut setup = Setup::default();
    for line in text.lines() {
        let Some((kind, value)) = line.split_once('\t') else {
            continue;
        };
        match kind {
            "cli" => setup.classpath.push(PathBuf::from(value)),
            "plugin" => setup.plugins.push(PathBuf::from(value)),
            "config" => setup.config.push(PathBuf::from(value)),
            "baseline" => setup.baseline = Some(value.to_owned()),
            "flag" if value == "buildUponDefaultConfig" => setup.build_upon_default_config = true,
            "flag" if value == "allRules" => setup.all_rules = true,
            _ => {}
        }
    }
    setup
}

/// detekt's arguments for linting `file`, reporting to `report`.
pub fn arguments(setup: &Setup, root: &Path, file: &Path, report: &Path) -> Vec<String> {
    let join = |paths: &[PathBuf]| {
        paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut args = vec![
        "--input".to_owned(),
        file.to_string_lossy().into_owned(),
        "--base-path".to_owned(),
        root.to_string_lossy().into_owned(),
        "--report".to_owned(),
        format!("sarif:{}", report.display()),
    ];
    let config: Vec<PathBuf> = setup.config.iter().filter(|f| f.is_file()).cloned().collect();
    if !config.is_empty() {
        args.extend(["--config".to_owned(), join(&config)]);
    }
    let plugins: Vec<PathBuf> = setup.plugins.iter().filter(|f| f.is_file()).cloned().collect();
    if !plugins.is_empty() {
        args.extend(["--plugins".to_owned(), join(&plugins)]);
    }
    if setup.build_upon_default_config {
        args.push("--build-upon-default-config".to_owned());
    }
    if setup.all_rules {
        args.push("--all-rules".to_owned());
    }
    // The baseline of the file's module, if it has one.
    if let Some(name) = &setup.baseline
        && let Some(baseline) = file
            .ancestors()
            .skip(1)
            .take_while(|folder| folder.starts_with(root))
            .find(|folder| folder.join("build.gradle.kts").is_file() || folder.join("build.gradle").is_file())
            .map(|module| module.join(name))
            .filter(|baseline| baseline.is_file())
    {
        args.extend(["--baseline".to_owned(), baseline.to_string_lossy().into_owned()]);
    }
    args
}

/// Lint `file` with the build's detekt.
fn run(setup: &Setup, root: &Path, file: &Path) -> Result<Vec<Finding>, String> {
    let report = std::env::temp_dir().join(format!(
        "bed-detekt-{}-{}.sarif",
        std::process::id(),
        file.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::remove_file(&report);
    let (_, errors) = detekt(root, setup, &arguments(setup, root, file, &report))?;
    let sarif = std::fs::read_to_string(&report).map_err(|_| {
        errors
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("detekt didn't report")
            .to_owned()
    })?;
    let _ = std::fs::remove_file(&report);
    parse_sarif(&sarif)
}

/// Run the build's detekt with `args` in `folder`: its exit code, and what
/// it said on stderr.
fn detekt(folder: &Path, setup: &Setup, args: &[String]) -> Result<(Option<i32>, String), String> {
    // The JDK the rest of bEd uses.
    let java = bedtime_host::jdk(&bedtime_host::Host::current())
        .map(|home| home.join("bin").join(format!("java{}", std::env::consts::EXE_SUFFIX)))
        .unwrap_or_else(|| PathBuf::from("java"));
    let classpath = std::env::join_paths(&setup.classpath).map_err(|e| e.to_string())?;
    let mut child = quiet_command(java)
        .arg("-cp")
        .arg(classpath)
        .arg("io.gitlab.arturbosch.detekt.cli.Main")
        .args(args)
        .current_dir(folder)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Java couldn't start: {e}"))?;
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut pipe) = stderr {
            use std::io::Read;
            let _ = pipe.read_to_string(&mut text);
        }
        text
    });
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if started.elapsed() > RUN_TIMEOUT {
            let _ = child.kill();
            return Err("detekt took too long".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok((status.code(), errors.join().unwrap_or_default()))
}

/// The findings in detekt's SARIF report.
pub fn parse_sarif(text: &str) -> Result<Vec<Finding>, String> {
    let sarif: Value = serde_json::from_str(text).map_err(|e| format!("detekt's report: {e}"))?;
    let mut findings = Vec::new();
    for run in sarif["runs"].as_array().into_iter().flatten() {
        for result in run["results"].as_array().into_iter().flatten() {
            let region = &result["locations"][0]["physicalLocation"]["region"];
            let at = |line: &str, column: &str| {
                Some((
                    region[line].as_u64()? as usize,
                    region[column].as_u64().unwrap_or(1) as usize,
                ))
            };
            let Some(start) = at("startLine", "startColumn") else {
                continue;
            };
            let rule = result["ruleId"].as_str().unwrap_or("detekt");
            let rule = rule.rsplit('.').next().unwrap_or(rule).to_owned();
            findings.push(Finding {
                rule,
                message: result["message"]["text"].as_str().unwrap_or_default().to_owned(),
                severity: match result["level"].as_str() {
                    Some("error") => DiagnosticSeverity::Error,
                    Some("note") | Some("none") => DiagnosticSeverity::Information,
                    _ => DiagnosticSeverity::Warning,
                },
                start,
                end: at("endLine", "endColumn"),
            });
        }
    }
    Ok(findings)
}

/// Put `findings` on `document`, if it's still at `revision`.
fn show(world: &mut World, document: Entity, revision: u64, findings: &[Finding]) {
    let id = DocumentId(document);
    let workbench = world.bedtime();
    let Ok(info) = workbench.inspect_document(id) else {
        return;
    };
    if info.revision != revision {
        return;
    }
    let Some(text) = workbench
        .cast_document::<TextBuffer>(id)
        .and_then(|handle| workbench.read_document(handle).cloned())
        .ok()
    else {
        return;
    };
    let items = findings
        .iter()
        .map(|finding| {
            let start = byte_at(&text, finding.start);
            let end = finding
                .end
                .map(|end| byte_at(&text, end))
                .filter(|&end| end > start)
                .unwrap_or_else(|| word_end(&text, start));
            Diagnostic {
                range: start..end,
                severity: finding.severity,
                message: format!("detekt · {}: {}", finding.rule, finding.message).into(),
                unnecessary: false,
                deprecated: false,
            }
        })
        .collect();
    let report = Arc::new(Diagnostics::new(revision, true, items));
    world.entity_mut(document).insert(LintDiagnostics::new(report));
}

/// The byte at a 1-based line and column (in characters).
fn byte_at(text: &TextBuffer, (line, column): (usize, usize)) -> usize {
    let row = line.saturating_sub(1).min(text.line_count().saturating_sub(1));
    let range = text.line_range(row);
    let content = text.range_text(range.clone());
    let offset = content
        .char_indices()
        .nth(column.saturating_sub(1))
        .map_or(content.len(), |(offset, _)| offset);
    range.start + offset
}

/// The end of the word at `start`, so a point finding underlines something.
fn word_end(text: &TextBuffer, start: usize) -> usize {
    let row = text.line_of(start.min(text.len()));
    let range = text.line_range(row);
    let content = text.range_text(start.min(range.end)..range.end);
    let length = content
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map_or(content.len(), |(offset, _)| offset);
    (start + length.max(1)).min(range.end.max(start + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrections_are_the_changed_lines_and_make_the_corrected_text() {
        let text = TextBuffer::from("import a
import b

/** doc */
fun f( ) {
  x
}
val y=1
");
        let corrected = "import a
import b

/** doc */
fun f() {
    x
}
val y = 1
";
        let edits = corrections(&text, corrected).unwrap();
        assert_eq!(edits.len(), 2, "two runs of changed lines");
        let mut applied = text.clone();
        for edit in &edits {
            edit.apply(&mut applied).unwrap();
        }
        assert_eq!(applied.to_string(), corrected);
        // The imports and the doc comment above aren't in any edit.
        assert!(edits.iter().all(|edit| edit.range().start >= "import a
import b

/** doc */
".len()));
        assert!(corrections(&text, &text.to_string()).is_none());
        // Without a final newline, and lines added at the end.
        let text = TextBuffer::from("a
b");
        let edits = corrections(&text, "a
B
c").unwrap();
        let mut applied = text.clone();
        for edit in &edits {
            edit.apply(&mut applied).unwrap();
        }
        assert_eq!(applied.to_string(), "a
B
c");
    }

    #[test]
    fn a_correction_is_one_edit_of_what_changed() {
        assert_eq!(difference("same", "same"), None);
        assert_eq!(
            difference("fun a(){
}
", "fun a() {
}
"),
            Some((7..7, " ".to_owned()))
        );
        assert_eq!(
            difference("val x = 1  
val y = 2
", "val x = 1
val y = 2
"),
            Some((9..11, String::new()))
        );
        // Never inside a character.
        assert_eq!(difference("é", "è"), Some((0..2, "è".to_owned())));
    }

    #[test]
    fn a_correction_runs_on_the_copy_with_the_files_config() {
        let setup = Setup {
            config: vec![],
            ..Setup::default()
        };
        let args = correction_arguments(
            &setup,
            Path::new("/p"),
            Path::new("/p/app/A.kt"),
            Path::new("/tmp/fix/A.kt"),
        );
        assert_eq!(args[..2], ["--input".to_owned(), "/tmp/fix/A.kt".to_owned()]);
        assert!(!args.iter().any(|arg| arg == "--base-path" || arg == "--report"));
        assert_eq!(args.last().map(String::as_str), Some("--auto-correct"));
    }

    #[test]
    fn the_setup_is_read_as_the_init_script_writes_it() {
        let text = "cli\t/g/detekt-cli.jar\ncli\t/g/detekt-core.jar\nplugin\t/b/rules.jar\nconfig\t/b/config/detekt/detekt.yml\nbaseline\tdetekt-baseline.xml\nflag\tbuildUponDefaultConfig";
        let setup = parse_setup(text);
        assert_eq!(setup.classpath.len(), 2);
        assert_eq!(setup.plugins, [PathBuf::from("/b/rules.jar")]);
        assert_eq!(setup.config, [PathBuf::from("/b/config/detekt/detekt.yml")]);
        assert_eq!(setup.baseline.as_deref(), Some("detekt-baseline.xml"));
        assert!(setup.build_upon_default_config && !setup.all_rules);
    }

    #[test]
    fn findings_come_from_the_sarif_report() {
        let sarif = r#"{"runs":[{"results":[
            {"ruleId":"detekt.naming.FunctionNaming","level":"warning",
             "message":{"text":"Function names should match the pattern"},
             "locations":[{"physicalLocation":{"region":{"startLine":3,"startColumn":5,"endLine":3,"endColumn":9}}}]},
            {"ruleId":"detekt.style.MagicNumber","level":"error","message":{"text":"magic"},
             "locations":[{"physicalLocation":{"region":{"startLine":7}}}]}
        ]}]}"#;
        let findings = parse_sarif(sarif).unwrap();
        assert_eq!(findings[0].rule, "FunctionNaming");
        assert_eq!(findings[0].start, (3, 5));
        assert_eq!(findings[0].end, Some((3, 9)));
        assert_eq!(findings[1].severity, DiagnosticSeverity::Error);
        assert_eq!(findings[1].start, (7, 1));
    }

    #[test]
    #[cfg(windows)]
    fn files_are_inside_their_root_however_its_spelt() {
        let root = Path::new(r"C:\Users\a\Build");
        assert!(inside(root, Path::new(r"c:\users\a\build\x\A.kt")));
        assert!(inside(root, Path::new("C:/Users/a/Build/A.kt")));
        assert!(!inside(root, Path::new(r"C:\Users\a\BuildOther\A.kt")));
    }

    #[test]
    fn positions_are_lines_and_characters() {
        let text = TextBuffer::from("fun a() {}\n  val é = 1\n");
        assert_eq!(byte_at(&text, (2, 3)), 13);
        assert_eq!(byte_at(&text, (2, 7)), 17);
        assert_eq!(byte_at(&text, (2, 8)), 19);
        assert_eq!(word_end(&text, 13), 16);
    }
}
