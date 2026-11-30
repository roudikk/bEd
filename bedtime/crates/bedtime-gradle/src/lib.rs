//! Running a Gradle build's apps (Kotlin Multiplatform's desktop, Android,
//! web and iOS apps, and JVM programs), each in a terminal panel so its
//! output, colours and Ctrl+C work.
//!
//! When the workspace is a Gradle build (it has `settings.gradle(.kts)`),
//! Gradle is asked in the background what it can run ([`discovery`]): bEd's
//! init script, kept in its cache, lists each project's plugins and run
//! tasks. Those are the [`RunTargets`]; they're kept with the workspace
//! ([`RunMemory`], with the last target run) and asked for again when a
//! build script changes, or on Refresh Run Targets.
//!
//! Running a target opens a terminal panel for it (the same one each time,
//! while it's open) running the command itself, not a shell: a Gradle task
//! through the wrapper, or for Android and iOS a script of bEd's that
//! builds, installs and launches the app. Stop sends Ctrl+C, then ends the
//! process tree if it's still running after a moment.
//!
//! Actions: Run… (a picker), Run Again, Stop, Refresh Run Targets and Start
//! Android Emulator. An app draws its own Run button from `RunTargets`, as
//! bEd's titlebar does.
pub mod catalog;
pub mod detekt;
pub mod devices;
pub mod testing;
pub mod discovery;
pub mod launch;
pub mod logcat;
pub mod logcat_ui;
mod picker;
pub mod project;
pub mod toolchain;
pub mod workspace_targets;

use bedtime_persistence::Persisted;
use bedtime_terminal::{TerminalOptions, TerminalPanel, TerminalShell};
use bedtime_ui::layouts::ModalAppExt as _;
use bedtime_workbench::PathActionsAppExt as _;
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, ErrorDialog,
    Handler, ManagedTask, ManagedWork, Notification, OnWorkspaceClose, Root,
    persistence::{PersistenceAppExt as _, PersistenceDirectory, WorkbenchStore},
};
use bevy::prelude::*;
use project::{GradleProject, RunTarget, TargetKind};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use toolchain::{Host, Platform};

pub use picker::RunPicker;

/// Pick a target and run it.
pub struct Run;
impl Action for Run {
    const KEY: &'static str = "gradle.run";
    const LABEL: &'static str = "Run…";
}

/// Run the last target again.
pub struct RunAgain;
impl Action for RunAgain {
    const KEY: &'static str = "gradle.run_again";
    const LABEL: &'static str = "Run Again";
}

/// Stop the running target.
pub struct Stop;
impl Action for Stop {
    const KEY: &'static str = "gradle.stop";
    const LABEL: &'static str = "Stop";
}

/// Ask Gradle again what the build can run.
pub struct RefreshRunTargets;
impl Action for RefreshRunTargets {
    const KEY: &'static str = "gradle.refresh";
    const LABEL: &'static str = "Refresh Run Targets";
}

/// Open the workspace's shared run targets (`.bed/run.toml`), written
/// first with an example when there's none.
pub struct EditRunTargets;
impl Action for EditRunTargets {
    const KEY: &'static str = "gradle.edit_run_targets";
    const LABEL: &'static str = "Edit Run Targets";
}

/// Boot the first Android virtual device.
pub struct StartAndroidEmulator;
impl Action for StartAndroidEmulator {
    const KEY: &'static str = "gradle.start_emulator";
    const LABEL: &'static str = "Start Android Emulator";
}

/// How often build scripts are checked for changes.
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// How long Stop waits after Ctrl+C before ending the process tree.
const STOP_GRACE: Duration = Duration::from_secs(3);

pub struct GradlePlugin;

impl Plugin for GradlePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(detekt::DetektPlugin)
            .init_resource::<RunTargets>()
            .init_resource::<RunMemory>()
            .init_resource::<RunPicker>()
            .init_resource::<AndroidDevices>()
            .init_resource::<testing::TestRuns>()
            .add_plugins((catalog::install, logcat_ui::install))
            .add_systems(Update, (testing::run_requests, testing::collect_results))
            .add_path_action(bedtime_workbench::PathAction {
                label: testing::package_label,
                run: testing::run_package_action,
            })
            .add_path_action(bedtime_workbench::PathAction {
                label: testing::coverage_label,
                run: testing::run_coverage_action,
            })
            .persist::<RunMemory, WorkbenchStore>()
            .add_action_handler::<Run>(
                Handler::new(|world, _| picker::open(world))
                    .available_when(|world, _| !world.resource::<RunTargets>().targets.is_empty()),
            )
            .add_action_handler::<RunAgain>(
                Handler::new(run_again).available_when(|world, _| {
                    world.resource::<RunTargets>().last_run.is_some() || last_target(world).is_some()
                }),
            )
            .add_action_handler::<Stop>(
                Handler::new(stop_action).available_when(|world, _| is_running(world)),
            )
            .add_action_handler::<RefreshRunTargets>(
                Handler::new(|world, _| {
                    refresh(world);
                    Ok(())
                })
                .available_when(|world, _| world.resource::<RunTargets>().has_targets()),
            )
            .add_action_handler::<EditRunTargets>(
                Handler::new(edit_run_targets)
                    .available_when(|world, _| world.resource::<RunTargets>().workspace.is_some()),
            )
            .add_action_handler::<StartAndroidEmulator>(
                Handler::new(start_emulator).available_when(|world, _| {
                    world
                        .resource::<RunTargets>()
                        .targets
                        .iter()
                        .any(|target| matches!(target.kind, TargetKind::Android { .. }))
                }),
            )
            .add_modal(picker::draw)
            .add_systems(
                Update,
                (follow_workspace, watch_build_files, collect, workspace_targets_update, follow_runs).chain(),
            )
            .add_systems(OnWorkspaceClose, forget);
    }
}

/// What the workspace's build is, as far as running goes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Discovery {
    /// Not a Gradle build.
    #[default]
    NotGradle,
    /// Gradle is being asked.
    Discovering,
    Ready,
    /// Gradle couldn't say; the targets are what it said last, if anything.
    Failed(String),
}

/// The workspace's run targets, and what's running.
#[derive(Resource, Default)]
pub struct RunTargets {
    /// The build's root, for a Gradle build.
    root: Option<PathBuf>,
    /// The workspace root last looked at.
    seen: Option<PathBuf>,
    pub status: Discovery,
    pub targets: Vec<RunTarget>,
    discovering: Option<ManagedTask<Result<Vec<GradleProject>, String>>>,
    /// Asked for again while discovering: start over when it's done.
    again: bool,
    /// The build files, and their fingerprint when last discovered.
    files: Vec<PathBuf>,
    fingerprint: Option<u64>,
    checked: Option<Instant>,
    /// Each target's terminal, while it's open, in the order last run.
    panels: Vec<(String, Entity)>,
    /// Panels sent Ctrl+C by Stop, and when to end them if still running.
    stopping: Vec<(Entity, Instant)>,
    /// An Android target waiting for its device check.
    preparing: Option<(RunTarget, ManagedTask<Result<String, String>>)>,
    /// The workspace's root: where Cargo's and the shared targets run.
    workspace: Option<PathBuf>,
    /// Gradle's targets, Cargo's binaries and the shared ones
    /// (`workspace_targets::FILE`): `targets` is all of them.
    gradle_targets: Vec<RunTarget>,
    cargo_targets: Vec<RunTarget>,
    shared_targets: Vec<RunTarget>,
    cargo_listing: Option<ManagedTask<Result<Vec<RunTarget>, String>>>,
    /// The shared file's change time when last read, and when looked at.
    shared_seen: Option<std::time::SystemTime>,
    shared_checked: Option<Instant>,
    /// What ran last, whatever it was (a test, say): Run Again's.
    pub last_run: Option<RunTarget>,
}

impl RunTargets {
    pub fn is_gradle(&self) -> bool {
        self.root.is_some()
    }

    /// Whether there's anything to run (or being looked for): the Run
    /// button shows then.
    pub fn has_targets(&self) -> bool {
        self.is_gradle() || !self.targets.is_empty() || self.cargo_listing.is_some()
    }

    /// The shared targets first (the team chose them), then Gradle's,
    /// then Cargo's.
    fn combine(&mut self) {
        self.targets = self
            .shared_targets
            .iter()
            .chain(&self.gradle_targets)
            .chain(&self.cargo_targets)
            .cloned()
            .collect();
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn target(&self, id: &str) -> Option<&RunTarget> {
        self.targets.iter().find(|target| target.id == id)
    }

    /// A target's terminal, while it's open.
    pub fn panel(&self, id: &str) -> Option<Entity> {
        self.panels
            .iter()
            .find(|(target, _)| target == id)
            .map(|(_, panel)| *panel)
    }

    /// Whether an Android target is waiting for its device check.
    pub fn is_preparing(&self) -> bool {
        self.preparing.is_some()
    }
}

/// What's kept with the workspace: the last target run, and what Gradle
/// said the build has (so a workspace opens with its targets without
/// asking Gradle again, unless a build file changed since).
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize, Persisted)]
#[persisted(key = "gradle_run")]
pub struct RunMemory {
    #[serde(default)]
    pub last: Option<String>,
    #[serde(default)]
    pub root: Option<PathBuf>,
    #[serde(default)]
    pub projects: Vec<GradleProject>,
    #[serde(default)]
    pub fingerprint: Option<u64>,
    /// The Android device chosen to run on (a `devices::Device`'s id).
    #[serde(default)]
    pub device: Option<String>,
}

/// The Android devices to run on, as last listed (in the background).
#[derive(Resource, Default)]
pub struct AndroidDevices {
    pub list: Vec<devices::Device>,
    listing: Option<ManagedTask<Vec<devices::Device>>>,
    listed_at: Option<Instant>,
}

impl AndroidDevices {
    pub fn is_listing(&self) -> bool {
        self.listing.is_some()
    }
}

/// List the Android devices again (in the background), unless that's
/// under way or was done in the last few seconds.
pub fn refresh_devices(world: &mut World) {
    let devices = world.resource::<AndroidDevices>();
    if devices.listing.is_some()
        || devices
            .listed_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
    {
        return;
    }
    let Some(root) = world.resource::<RunTargets>().root.clone() else {
        return;
    };
    let host = Host::current();
    let Some(sdk) = toolchain::android_sdk(&root, &host, Path::is_file) else {
        return;
    };
    let platform = host.platform;
    if let Ok(task) = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "List Android devices",
        move |_| devices::list(&sdk, platform),
    ) {
        world.resource_mut::<AndroidDevices>().listing = Some(task);
    }
}

/// Choose the Android device to run on (a `devices::Device`'s id).
pub fn select_device(world: &mut World, id: &str) {
    let mut memory = world.resource_mut::<RunMemory>();
    if memory.device.as_deref() != Some(id) {
        memory.device = Some(id.to_owned());
    }
}

/// The Android device chosen to run on, if it's listed; else the one a run
/// would use (the first online, else the first virtual device).
pub fn selected_device(world: &World) -> Option<&devices::Device> {
    let list = &world.resource::<AndroidDevices>().list;
    let chosen = world.resource::<RunMemory>().device.as_deref();
    chosen
        .and_then(|id| list.iter().find(|device| device.id == id))
        .or_else(|| list.iter().find(|device| device.is_online()))
        .or_else(|| list.first())
}

/// The last target run, if it's still one of the build's.
pub fn last_target(world: &World) -> Option<&RunTarget> {
    let last = world.resource::<RunMemory>().last.as_deref()?;
    world.resource::<RunTargets>().target(last)
}

/// Whether a target's terminal is running it.
pub fn is_running(world: &World) -> bool {
    running(world).next().is_some()
}

/// The targets running, most recently run first.
pub fn running(world: &World) -> impl Iterator<Item = (&str, Entity)> {
    let targets = world.resource::<RunTargets>();
    targets
        .panels
        .iter()
        .rev()
        .filter(|(_, panel)| {
            world
                .get::<TerminalPanel>(*panel)
                .is_some_and(TerminalPanel::is_running)
                && !targets.stopping.iter().any(|(stopping, _)| stopping == panel)
        })
        .map(|(id, panel)| (id.as_str(), *panel))
}

/// Where bEd keeps its scripts for runs, and the init script.
fn cache(world: &World) -> PathBuf {
    world
        .get_resource::<PersistenceDirectory>()
        .and_then(|directory| directory.join("cache"))
        .map(|cache| cache.join("gradle"))
        .unwrap_or_else(|| std::env::temp_dir().join("bedtime-gradle"))
}

/// The workspace was switched: its targets are another's.
fn forget(world: &mut World) {
    world.insert_resource(RunMemory::default());
    let mut targets = world.resource_mut::<RunTargets>();
    if let Some(task) = targets.discovering.take() {
        task.cancel();
    }
    *targets = RunTargets::default();
}

/// A new workspace (or the first): if it's a Gradle build, its targets as
/// kept, if its build files haven't changed since, else from Gradle.
fn follow_workspace(world: &mut World) {
    let Some(root) = world.get_resource::<Root>().map(|root| root.0.clone()) else {
        return;
    };
    if world.resource::<RunTargets>().seen.as_ref() == Some(&root) {
        return;
    }
    let gradle = toolchain::is_gradle_build(&root);
    {
        let mut targets = world.resource_mut::<RunTargets>();
        targets.seen = Some(root.clone());
        targets.root = gradle.then(|| toolchain::plain_path(&root));
        targets.workspace = Some(toolchain::plain_path(&root));
        targets.status = Discovery::NotGradle;
        targets.gradle_targets.clear();
        targets.cargo_targets.clear();
        targets.shared_targets.clear();
        targets.shared_seen = None;
        targets.shared_checked = None;
        targets.combine();
    }
    read_shared(world);
    list_cargo(world);
    if !gradle {
        return;
    }
    let root = toolchain::plain_path(&root);
    let memory = world.resource::<RunMemory>().clone();
    let files = discovery::build_files(&root, &memory.projects);
    let fingerprint = discovery::fingerprint(&files);
    let kept = memory.root.as_ref() == Some(&root)
        && memory.fingerprint == Some(fingerprint)
        && !memory.projects.is_empty();
    if kept {
        let listed = list(&root, &memory.projects);
        let mut targets = world.resource_mut::<RunTargets>();
        targets.gradle_targets = listed;
        targets.combine();
        targets.status = Discovery::Ready;
        targets.files = files;
        targets.fingerprint = Some(fingerprint);
    } else {
        refresh(world);
    }
}

/// The run targets of `projects`, and of the Xcode projects in `root`.
fn list(root: &Path, projects: &[GradleProject]) -> Vec<RunTarget> {
    let xcode = project::find_xcode_projects(root);
    project::run_targets(projects, &xcode, Platform::current() == Platform::MacOs)
}

/// Ask Gradle what the build runs, in the background (again, after the
/// current asking, if it's under way).
pub fn refresh(world: &mut World) {
    world.resource_mut::<RunTargets>().shared_seen = None;
    read_shared(world);
    list_cargo(world);
    let Some(root) = world.resource::<RunTargets>().root.clone() else {
        return;
    };
    if world.resource::<RunTargets>().discovering.is_some() {
        world.resource_mut::<RunTargets>().again = true;
        return;
    }
    let init_script = match discovery::write_init_script(&cache(world)) {
        Ok(path) => path,
        Err(error) => {
            world.resource_mut::<RunTargets>().status = Discovery::Failed(error);
            return;
        }
    };
    let task = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "List run targets",
        move |cancel| {
            let java_home = toolchain::java_home(&Host::current());
            discovery::discover(&root, &init_script, java_home.as_deref(), |pause| {
                cancel.wait(pause)
            })
        },
    );
    let mut targets = world.resource_mut::<RunTargets>();
    match task {
        Ok(task) => {
            targets.discovering = Some(task);
            targets.status = Discovery::Discovering;
        }
        Err(error) => targets.status = Discovery::Failed(error),
    }
}

/// Ask again when a build file changes.
fn watch_build_files(world: &mut World) {
    let targets = world.resource::<RunTargets>();
    let due = targets
        .checked
        .is_none_or(|checked| checked.elapsed() >= WATCH_EVERY);
    if targets.root.is_none() || targets.discovering.is_some() || !due {
        return;
    }
    let fingerprint = discovery::fingerprint(&targets.files);
    let changed = targets.fingerprint.is_some_and(|known| known != fingerprint);
    world.resource_mut::<RunTargets>().checked = Some(Instant::now());
    if changed {
        refresh(world);
    }
}

/// Gradle's answer, and the Android device check.
fn collect(world: &mut World) {
    let finished = world
        .resource::<RunTargets>()
        .discovering
        .as_ref()
        .and_then(|task| task.try_recv().ok());
    if let Some(result) = finished {
        let root = world.resource::<RunTargets>().root.clone();
        world.resource_mut::<RunTargets>().discovering = None;
        if let Some(root) = root {
            let projects = match &result {
                Ok(projects) => projects.clone(),
                Err(_) => world.resource::<RunMemory>().projects.clone(),
            };
            let files = discovery::build_files(&root, &projects);
            let fingerprint = discovery::fingerprint(&files);
            let listed = list(&root, &projects);
            let mut targets = world.resource_mut::<RunTargets>();
            targets.files = files;
            targets.fingerprint = Some(fingerprint);
            targets.gradle_targets = listed;
            targets.combine();
            match result {
                Ok(projects) => {
                    targets.status = Discovery::Ready;
                    let mut memory = world.resource_mut::<RunMemory>();
                    memory.root = Some(root);
                    memory.projects = projects;
                    memory.fingerprint = Some(fingerprint);
                }
                Err(error) => {
                    warn!("Run targets: {error}");
                    targets.status = Discovery::Failed(error.clone());
                    world
                        .bedtime_mut()
                        .notify(Notification::error(format!("Run targets: {error}")));
                }
            }
        }
        if std::mem::take(&mut world.resource_mut::<RunTargets>().again) {
            refresh(world);
        }
    }

    let listed = world
        .resource::<AndroidDevices>()
        .listing
        .as_ref()
        .and_then(|task| task.try_recv().ok());
    if let Some(list) = listed {
        let mut devices = world.resource_mut::<AndroidDevices>();
        devices.list = list;
        devices.listing = None;
        devices.listed_at = Some(Instant::now());
    }

    let checked = world
        .resource::<RunTargets>()
        .preparing
        .as_ref()
        .and_then(|(_, task)| task.try_recv().ok());
    if let Some(result) = checked
        && let Some((target, _)) = world.resource_mut::<RunTargets>().preparing.take()
    {
        let result = result.and_then(|device| start(world, &target, Some(device)));
        // A device booted for it is online now.
        world.resource_mut::<AndroidDevices>().listed_at = None;
        refresh_devices(world);
        if let Err(error) = result {
            world.bedtime_mut().request_error_dialog(ErrorDialog {
                title: format!("Run {}", target.label),
                message: error,
                details: None,
            });
        }
    }
}

/// Forget closed terminals; end the process trees Stop gave a moment to.
fn follow_runs(world: &mut World) {
    let (panels, stopping) = {
        let targets = world.resource::<RunTargets>();
        (targets.panels.clone(), targets.stopping.clone())
    };
    let open: Vec<(String, Entity)> = panels
        .into_iter()
        .filter(|(_, panel)| world.get::<TerminalPanel>(*panel).is_some())
        .collect();
    let mut waiting = Vec::new();
    // A run's header's Stop: Ctrl+C has gone; it's ended if it lingers.
    for (_, panel) in &open {
        if let Some(mut terminal) = world.get_mut::<TerminalPanel>(*panel)
            && terminal.take_stop_request()
            && !stopping.iter().any(|(stopping, _)| stopping == panel)
        {
            waiting.push((*panel, Instant::now() + STOP_GRACE));
        }
    }
    for (panel, deadline) in stopping {
        let Some(mut terminal) = world.get_mut::<TerminalPanel>(panel) else {
            continue;
        };
        if !terminal.is_running() {
            continue;
        }
        if Instant::now() >= deadline {
            terminal.stop();
        } else {
            waiting.push((panel, deadline));
        }
    }
    let mut targets = world.resource_mut::<RunTargets>();
    if targets.panels.len() != open.len() {
        targets.panels = open;
    }
    if targets.stopping.len() != waiting.len() {
        targets.stopping = waiting;
    }
}

/// Choose target `id` for the Run button, without running it.
pub fn select(world: &mut World, id: &str) {
    let mut memory = world.resource_mut::<RunMemory>();
    if memory.last.as_deref() != Some(id) {
        memory.last = Some(id.to_owned());
    }
}

/// Run target `id`, remembering it as the last.
pub fn run(world: &mut World, id: &str) -> Result<(), String> {
    let target = world
        .resource::<RunTargets>()
        .target(id)
        .cloned()
        .ok_or_else(|| format!("{id} isn't one of the build's run targets"))?;
    if let Some(reason) = &target.unavailable {
        return Err(format!("{} can't run here: {reason}", target.label));
    }
    let mut memory = world.resource_mut::<RunMemory>();
    if memory.last.as_deref() != Some(id) {
        memory.last = Some(id.to_owned());
    }
    match target.kind {
        TargetKind::Android { .. } => check_device(world, target),
        _ => start(world, &target, None),
    }
}

/// Whatever ran last again (a test run too); else the target chosen.
fn run_again(world: &mut World, _: ActionInvocation) -> ActionResult {
    if let Some(target) = world.resource::<RunTargets>().last_run.clone() {
        // Still one of the workspace's: as Run runs it (an Android app's
        // device check first); else as it ran.
        let listed = world.resource::<RunTargets>().target(&target.id).is_some();
        return if listed { run(world, &target.id) } else { start(world, &target, None) }.map_err(Into::into);
    }
    let id = last_target(world)
        .map(|target| target.id.clone())
        .ok_or("Nothing has run yet")?;
    run(world, &id)
}

/// The example a new `.bed/run.toml` starts with.
const RUN_TOML_EXAMPLE: &str = "# Run targets shared with everyone who checks out this project: each
# shows in the Run menu beside the ones bEd finds. Check this file in.
#
# [[target]]
# name = \"Dev server\"          # what the Run menu calls it
# command = \"npm run dev\"      # run by the shell (cmd on Windows, sh elsewhere)
# cwd = \"web\"                  # optional: from the project's root
# env = { PORT = \"3000\" }      # optional
";

fn edit_run_targets(world: &mut World, _: ActionInvocation) -> ActionResult {
    open_run_targets(world).map_err(Into::into)
}

/// Open `.bed/run.toml`, written first with an example when there's none.
pub fn open_run_targets(world: &mut World) -> Result<(), String> {
    let root = world
        .resource::<RunTargets>()
        .workspace
        .clone()
        .ok_or("No workspace is open")?;
    let path = root.join(workspace_targets::FILE);
    if !path.exists() {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
        }
        std::fs::write(&path, RUN_TOML_EXAMPLE).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    world
        .bedtime_mut()
        .open_path(
            &path,
            // With the code, not in a narrow side panel that has the focus.
            bedtime_workbench::PathOptions {
                place: Some(bedtime_workbench::Placement::Largest),
                ..Default::default()
            },
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The shared targets, read again if their file changed.
fn read_shared(world: &mut World) {
    let Some(root) = world.resource::<RunTargets>().workspace.clone() else {
        return;
    };
    let changed = workspace_targets::shared_changed(&root);
    {
        let mut targets = world.resource_mut::<RunTargets>();
        targets.shared_checked = Some(Instant::now());
        if targets.shared_seen == changed && changed.is_some() {
            return;
        }
        if changed.is_none() && targets.shared_targets.is_empty() {
            targets.shared_seen = None;
            return;
        }
        targets.shared_seen = changed;
    }
    match workspace_targets::shared(&root) {
        Ok(shared) => {
            let mut targets = world.resource_mut::<RunTargets>();
            targets.shared_targets = shared;
            targets.combine();
        }
        Err(error) => {
            world.bedtime_mut().notify(Notification::error(error));
        }
    }
}

/// Ask Cargo for the workspace's binaries, in the background.
fn list_cargo(world: &mut World) {
    let Some(root) = world.resource::<RunTargets>().workspace.clone() else {
        return;
    };
    if !workspace_targets::is_cargo(&root) || world.resource::<RunTargets>().cargo_listing.is_some() {
        return;
    }
    if let Ok(task) = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "List Cargo binaries",
        move |_| workspace_targets::cargo(&root),
    ) {
        world.resource_mut::<RunTargets>().cargo_listing = Some(task);
    }
}

/// Cargo's answer; the shared file looked at again now and then.
fn workspace_targets_update(world: &mut World) {
    let listed = world
        .resource::<RunTargets>()
        .cargo_listing
        .as_ref()
        .and_then(|task| task.try_recv().ok());
    if let Some(result) = listed {
        world.resource_mut::<RunTargets>().cargo_listing = None;
        match result {
            Ok(binaries) => {
                let mut targets = world.resource_mut::<RunTargets>();
                targets.cargo_targets = binaries;
                targets.combine();
            }
            Err(error) => warn!("Run targets: {error}"),
        }
    }
    let due = world
        .resource::<RunTargets>()
        .shared_checked
        .is_none_or(|checked| checked.elapsed() >= WATCH_EVERY);
    if due {
        read_shared(world);
    }
}

fn stop_action(world: &mut World, _: ActionInvocation) -> ActionResult {
    stop(world);
    Ok(())
}

/// Stop the last target run if it's running, else every target running:
/// Ctrl+C first, so a build cancels and an app closes on its own terms,
/// then, if it's still running after a moment, its whole process tree.
pub fn stop(world: &mut World) {
    let last = world.resource::<RunMemory>().last.clone();
    let running: Vec<(String, Entity)> = running(world)
        .map(|(id, panel)| (id.to_owned(), panel))
        .collect();
    let chosen: Vec<Entity> = match running.iter().find(|(id, _)| Some(id) == last.as_ref()) {
        Some((_, panel)) => vec![*panel],
        None => running.iter().map(|(_, panel)| *panel).collect(),
    };
    let deadline = Instant::now() + STOP_GRACE;
    for panel in chosen {
        if let Some(mut terminal) = world.get_mut::<TerminalPanel>(panel) {
            terminal.interrupt();
        }
        world
            .resource_mut::<RunTargets>()
            .stopping
            .push((panel, deadline));
    }
}

/// What a run needs to know about this computer, for the build at `root`.
fn context(world: &World, root: &Path, device: Option<String>) -> launch::Context {
    let host = Host::current();
    launch::Context {
        root: root.to_owned(),
        platform: host.platform,
        java_home: toolchain::java_home(&host),
        android_sdk: toolchain::android_sdk(root, &host, Path::is_file),
        device,
        cache: cache(world),
    }
}

/// Before an Android target runs: the device chosen, booted if it's a
/// virtual device that isn't running (else the first online, else the first
/// virtual device). Done in the background; the run starts when the device
/// is ready (`collect`).
fn check_device(world: &mut World, target: RunTarget) -> Result<(), String> {
    if world.resource::<RunTargets>().preparing.is_some() {
        return Err("An Android run is already being started".into());
    }
    let root = world.resource::<RunTargets>().root.clone().ok_or("Not a Gradle build")?;
    let context = context(world, &root, None);
    let sdk = context.android_sdk.clone().ok_or(
        "The Android SDK wasn't found. Set ANDROID_HOME, or sdk.dir in the build's local.properties.",
    )?;
    let chosen = world.resource::<RunMemory>().device.clone();
    let task = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "Get the Android device ready",
        move |_| devices::prepare(&sdk, context.platform, chosen.as_deref()),
    )?;
    world.resource_mut::<RunTargets>().preparing = Some((target, task));
    Ok(())
}

/// Boot the first virtual device, left running on its own.
fn start_emulator(world: &mut World, _: ActionInvocation) -> ActionResult {
    let root = world.resource::<RunTargets>().root.clone().ok_or("Not a Gradle build")?;
    let host = Host::current();
    let sdk = toolchain::android_sdk(&root, &host, Path::is_file)
        .ok_or("The Android SDK wasn't found")?;
    let platform = host.platform;
    let avd = devices::avds(&sdk, platform)
        .into_iter()
        .next()
        .ok_or("There's no Android virtual device to start")?;
    discovery::quiet_command(toolchain::emulator(&sdk, platform))
        .args(["-avd", &avd])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("The emulator couldn't start: {error}"))?;
    world
        .bedtime_mut()
        .notify(Notification::info(format!("Starting the {avd} emulator")));
    Ok(())
}

/// Where runs go, all together as tabs, as IntelliJ's Run window: the area
/// of a run open already, else one of their own, split off the largest area
/// of the layout (below it, or beside it when it's wider than tall).
fn run_area(world: &mut World) -> Option<Entity> {
    let open: Vec<Entity> = world.resource::<RunTargets>().panels.iter().map(|(_, p)| *p).collect();
    if let Some(area) = open
        .into_iter()
        .filter(|panel| world.get::<TerminalPanel>(*panel).is_some())
        .find_map(|panel| world.get::<bedtime_ui::layouts::InArea>(panel).map(|a| a.0))
    {
        return Some(area);
    }
    let layouts = world.bedtime().layouts();
    let largest = layouts.destination_area(layouts.active()?).ok()?;
    world.bedtime_mut().layouts_mut().split_in_two(largest)
}

/// Run `target` (not one of the build's own: a test run, say) in its
/// terminal, as `run` runs one of them.
pub(crate) fn start_target(world: &mut World, target: &RunTarget) -> Result<(), String> {
    start(world, target, None)
}

/// Run `target` in its terminal: the one it ran in before, while that's
/// open (restarted), else a new one.
fn start(world: &mut World, target: &RunTarget, device: Option<String>) -> Result<(), String> {
    let (root, directory) = {
        let targets = world.resource::<RunTargets>();
        match &target.kind {
            TargetKind::Cargo { .. } | TargetKind::Command { .. } => {
                let root = targets.workspace.clone().ok_or("No workspace is open")?;
                let directory = match &target.kind {
                    TargetKind::Command { cwd: Some(cwd), .. } => root.join(cwd),
                    _ => root.clone(),
                };
                (root, directory)
            }
            _ => {
                let root = targets.root.clone().ok_or("Not a Gradle build")?;
                (root.clone(), root)
            }
        }
    };
    let context = context(world, &root, device);
    let launch = launch::launch(target, &context)?;
    if let Some((path, script)) = &launch.script {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|error| format!("{}: {error}", folder.display()))?;
        }
        std::fs::write(path, script).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    let options = TerminalOptions {
        working_directory: Some(directory),
        shell: Some(TerminalShell::new(launch.program, launch.args)),
        env: launch.env.into_iter().collect(),
        ..TerminalOptions::default()
    };
    let title = format!("Run {}", target.label);
    let reused = world
        .resource::<RunTargets>()
        .panel(&target.id)
        .filter(|panel| world.get::<TerminalPanel>(*panel).is_some());
    let panel = match reused {
        Some(panel) => {
            let mut terminal = world.get_mut::<TerminalPanel>(panel).unwrap();
            terminal.options = options;
            terminal.set_title(Some(title));
            terminal.show_run_header(true);
            terminal.restart();
            let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
            panel
        }
        None => {
            let mut terminal = TerminalPanel::new(options);
            terminal.set_title(Some(title));
            terminal.show_run_header(true);
            let placement = run_area(world).map_or(
                bedtime_workbench::Placement::Largest,
                bedtime_workbench::Placement::In,
            );
            world.bedtime_mut().open_panel_at(terminal, placement)?
        }
    };
    let mut targets = world.resource_mut::<RunTargets>();
    targets.last_run = Some(target.clone());
    targets.panels.retain(|(id, _)| *id != target.id);
    targets.panels.push((target.id.clone(), panel));
    targets.stopping.retain(|(stopping, _)| *stopping != panel);
    Ok(())
}
