//! Compose previews: the `@Preview` functions of the Kotlin file being
//! edited, rendered live in a panel beside it.
//!
//! The previews are found in the source (`discovery`), as Android Studio
//! does, multipreview annotations included. The file's Gradle module is
//! built and its JVM classpath learnt (`project`), and a preview host (a
//! small Java program, `host/BedPreviewHost.java`) renders each preview with
//! Compose Desktop's `ImageComposeScene` (`host`). Frames come back as
//! pixels. A preview is a still frame (as it settles) until it's made
//! interactive, as IntelliJ's interactive mode: then it runs live, and
//! clicks, drags and scrolling reach it as a finger's would; Play runs its
//! animations. Saving a Kotlin file in the build rebuilds it and renders
//! again. The panel opens by itself beside a file with previews.
//!
//! What runs is the module's JVM (desktop) target: a Kotlin Multiplatform
//! module needs `jvm()` among its targets. Android-only previews (layoutlib)
//! aren't rendered.
pub mod discovery;
pub mod host;
pub mod project;

use bedtime_ui::{UiContext, egui};
use bedtime_workbench::persistence::ReflectPersist;
use bedtime_workbench::{
    BedtimeWorldExt, DocumentReference, DocumentSaveFinished, Handler, ManagedTask, ManagedWork,
    Notification, Panel, PanelsAppExt as _, Placement,
};
use bevy::{ecs::message::MessageCursor, prelude::*};
use discovery::{FilePreviews, Multipreviews, PreviewConfig};
use host::{Host, Reply};
use project::{Classpath, Module, Toolchain};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Previews play at most this often.
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// A preview being used keeps playing this long after.
const LIVE_AFTER_USE: Duration = Duration::from_secs(4);
/// A preview that isn't playing is shown this far in (entrances done).
const SETTLED: Duration = Duration::from_millis(1500);
/// Saves this close together rebuild once: a build waits for saving
/// (autosave, as typing goes on) to pause.
const SAVE_PAUSE: Duration = Duration::from_millis(1500);

impl bedtime_workbench::ShowPanel for ComposePreviewPanel {
    const SHOW: &'static str = "compose.show_preview";
    const SHOW_LABEL: &'static str = "Compose Preview";
}

pub struct ComposePreviewPlugin;

impl Plugin for ComposePreviewPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ComposePreviewPanel>()
            .init_resource::<Sessions>()
            .init_resource::<LastKotlinFile>()
            .init_resource::<MultipreviewIndex>()
            .init_resource::<AutoOpen>()
            .add_panel_opened_by::<ComposePreviewPanel>(Handler::new(|world, invocation| {
                let editor = invocation
                    .entity
                    .filter(|&panel| world.get::<bedtime_code::EditorPanel>(panel).is_some())
                    .or_else(|| focused_editor(world).map(|(panel, _)| panel));
                open_beside(world, editor, true).map(|_| ())
            }))
            .add_systems(Update, update);
    }
}

/// Open a preview panel beside `editor`, as IntelliJ's split editor: the
/// editor's own area split, the previews on the right.
fn open_beside(world: &mut World, editor: Option<Entity>, focus: bool) -> Result<Entity, String> {
    let area = editor
        .and_then(|panel| world.get::<bedtime_ui::layouts::InArea>(panel).map(|a| a.0))
        .and_then(|area| world.bedtime_mut().layouts_mut().split_in_two(area));
    let placement = match (area, editor) {
        (Some(area), _) => Placement::In(area),
        (None, Some(editor)) => Placement::From(editor),
        (None, None) => Placement::Focused,
    };
    let place = bedtime_ui::layouts::Place::at(placement).focus(focus);
    let panel = world.spawn((ComposePreviewPanel::default(), place)).id();
    world.flush();
    world
        .get_entity(panel)
        .map(|_| panel)
        .map_err(|_| "The panel couldn't be placed".to_owned())
}

/// Previews open by themselves beside a Kotlin file that has some, as
/// IntelliJ shows its split editor, until a panel opened so is closed: then
/// only `compose.show_preview` opens one.
#[derive(Resource, Default)]
struct AutoOpen {
    /// Files already looked at for previews.
    checked: std::collections::HashSet<PathBuf>,
    /// The file being looked at and its module, while its build's index
    /// comes: finding a module touches the disk, too slow each frame.
    pending: Option<(PathBuf, Module)>,
    opened: Option<Entity>,
    declined: bool,
}

/// Open previews beside the focused editor if its file has some and none
/// are shown.
fn auto_open(world: &mut World, any_panel: bool) {
    let auto = world.resource::<AutoOpen>();
    if auto.declined {
        return;
    }
    if let Some(opened) = auto.opened
        && world.get::<ComposePreviewPanel>(opened).is_none()
    {
        let mut auto = world.resource_mut::<AutoOpen>();
        auto.opened = None;
        auto.declined = true;
        return;
    }
    if any_panel {
        return;
    }
    let Some((editor, file)) = focused_editor(world) else {
        return;
    };
    if world.resource::<AutoOpen>().checked.contains(&file) {
        return;
    }
    let pending = world.resource::<AutoOpen>().pending.clone();
    let module = match pending {
        Some((pending, module)) if pending == file => module,
        _ => {
            let Some(module) = Module::of(&file) else {
                world.resource_mut::<AutoOpen>().checked.insert(file);
                return;
            };
            world.resource_mut::<AutoOpen>().pending = Some((file.clone(), module.clone()));
            module
        }
    };
    // Multipreview annotations count too: wait for the build's.
    index_build(world, &module.root);
    let Some(index) = world.resource::<MultipreviewIndex>().get(&module.root) else {
        return;
    };
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let has_previews = !discovery::previews(&text, &name, index).previews.is_empty();
    world.resource_mut::<AutoOpen>().checked.insert(file);
    if has_previews && let Ok(panel) = open_beside(world, Some(editor), false) {
        world.resource_mut::<AutoOpen>().opened = Some(panel);
    }
}

/// The Compose Preview panel: the previews of the focused Kotlin editor's
/// file, or of the file it's pinned to.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
pub struct ComposePreviewPanel {
    /// Keep showing this file whatever's focused.
    #[reflect(default)]
    pub pinned: Option<String>,
    /// Points a dp is shown at; 0 fits the frames to the panel.
    #[reflect(default)]
    pub zoom: f32,
}

#[derive(Resource, Default)]
struct Sessions(HashMap<Entity, Session>);

/// The Kotlin file last focused in an editor: what a panel follows while
/// something else (the panel itself) has the focus.
#[derive(Resource, Default)]
struct LastKotlinFile(Option<PathBuf>);

/// One panel's previews and the host rendering them.
#[derive(Default)]
struct Session {
    file: Option<PathBuf>,
    /// The file's module, looked up when the file changes or a Gradle
    /// script is saved: finding it touches the disk, too slow each frame.
    module: Option<Module>,
    found: FilePreviews,
    previews: Vec<Shown>,
    /// Builds the module and readies a host.
    build: Option<ManagedTask<Result<(Classpath, PathBuf, Toolchain), String>>>,
    /// A build is wanted once this has passed (saves come in bursts).
    rebuild_at: Option<Instant>,
    built: Option<(Module, Classpath, PathBuf)>,
    /// The module whose build failed: not built again until something in
    /// the build is saved, or Rebuild is pressed.
    failed: Option<Module>,
    /// When the running build started, and why.
    building_since: Option<(Instant, &'static str)>,
    /// Code elsewhere in the build was saved since the last build: the
    /// previews may be out of date (Rebuild brings them up to it).
    stale: bool,
    host: Option<Host>,
    /// Bumped whenever the previews are opened again: replies for older
    /// ones are dropped.
    generation: u64,
    status: Status,
    /// The multipreview index the previews were found with.
    index_version: u64,
}

#[derive(Default, Clone, PartialEq)]
enum Status {
    #[default]
    Idle,
    Building,
    Rendering,
    Failed(String),
}

/// A preview in one of its frames.
struct Shown {
    id: String,
    function: String,
    title: String,
    line: usize,
    config: PreviewConfig,
    /// Pixels a dp is rendered at.
    density: f32,
    /// The scene's size, in pixels.
    size: [usize; 2],
    opened: bool,
    error: Option<String>,
    /// Its time, and whether that's running.
    time: Duration,
    playing: bool,
    /// Taking the pointer, and live while it does (IntelliJ's interactive
    /// mode); else a still frame, as it settles.
    interactive: bool,
    live_until: Option<Instant>,
    last_tick: Option<Instant>,
    /// Frames asked for and not yet come; when the last was asked.
    waiting: bool,
    asked_at: Option<Instant>,
    /// Frames come for this: the first settles, then it stops.
    frames: u32,
    image: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    /// The frame's content, in pixels.
    content: [usize; 2],
    /// The pointer's state over it, and its events not yet sent.
    pressed: bool,
    pointer: Vec<String>,
}

impl Shown {
    fn live(&self, now: Instant) -> bool {
        self.playing || self.interactive || self.live_until.is_some_and(|until| until > now)
    }
}

/// Multipreview annotations, per Gradle build: found in the background.
#[derive(Resource, Default)]
struct MultipreviewIndex {
    builds: HashMap<PathBuf, (u64, Multipreviews)>,
    indexing: HashMap<PathBuf, ManagedTask<Multipreviews>>,
    version: u64,
}

impl MultipreviewIndex {
    fn get(&self, root: &Path) -> Option<&Multipreviews> {
        self.builds.get(root).map(|(_, index)| index)
    }
}

/// The focused editor and its file, if it's Kotlin.
fn focused_editor(world: &World) -> Option<(Entity, PathBuf)> {
    let layout = world.bedtime().layouts().active()?;
    let panel = world.bedtime().layouts().focused_panel(layout)?;
    world.get::<bedtime_code::EditorPanel>(panel)?;
    let document = world.get::<DocumentReference>(panel)?.document();
    let file = world.bedtime().document_file(document)?;
    (file.extension().is_some_and(|e| e == "kt")).then_some((panel, file))
}

fn update(world: &mut World, mut saves: Local<MessageCursor<DocumentSaveFinished>>) {
    let now = Instant::now();
    if let Some((_, file)) = focused_editor(world) {
        let mut last = world.resource_mut::<LastKotlinFile>();
        if last.0.as_ref() != Some(&file) {
            last.0 = Some(file);
        }
    }
    let panels: Vec<(Entity, Option<String>)> = world
        .query::<(Entity, &ComposePreviewPanel)>()
        .iter(world)
        .map(|(entity, panel)| (entity, panel.pinned.clone()))
        .collect();
    // Panels gone: their hosts stop.
    world
        .resource_mut::<Sessions>()
        .0
        .retain(|entity, _| panels.iter().any(|(panel, _)| panel == entity));
    // The multipreview index fills in the background, panel or not.
    if panels.is_empty() {
        update_index(world, &[]);
    }
    auto_open(world, !panels.is_empty());
    if panels.is_empty() {
        return;
    }
    let saved: Vec<PathBuf> = saves
        .read(world.resource::<Messages<DocumentSaveFinished>>())
        .filter(|saved| saved.result.is_ok())
        .map(|saved| saved.document)
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|document| world.bedtime().document_file(document))
        .collect();
    let focused = world.resource::<LastKotlinFile>().0.clone();
    update_index(world, &saved);
    let mut sessions = std::mem::take(&mut world.resource_mut::<Sessions>().0);
    for (panel, pinned) in panels {
        let target = pinned.map(PathBuf::from).or_else(|| focused.clone());
        let session = sessions.entry(panel).or_default();
        if let Err(error) = step(world, session, target, &saved, now) {
            session.status = Status::Failed(error);
            session.host = None;
        }
    }
    world.resource_mut::<Sessions>().0 = sessions;
}

/// Keep the multipreview index of each build in use, and redo a build's
/// when an annotation class is saved in it.
fn update_index(world: &mut World, saved: &[PathBuf]) {
    let mut index = world.resource_mut::<MultipreviewIndex>();
    let finished: Vec<(PathBuf, Multipreviews)> = index
        .indexing
        .iter()
        .filter_map(|(root, task)| task.try_recv().ok().map(|found| (root.clone(), found)))
        .collect();
    for (root, found) in finished {
        index.indexing.remove(&root);
        index.version += 1;
        let version = index.version;
        index.builds.insert(root, (version, found));
    }
    let stale: Vec<PathBuf> = index
        .builds
        .keys()
        .filter(|root| {
            saved.iter().any(|file| {
                file.starts_with(root)
                    && std::fs::read_to_string(file)
                        .is_ok_and(|text| text.contains("annotation class"))
            })
        })
        .cloned()
        .collect();
    for root in stale {
        index.builds.remove(&root);
    }
}

fn index_build(world: &mut World, root: &Path) {
    let index = world.resource::<MultipreviewIndex>();
    if index.builds.contains_key(root) || index.indexing.contains_key(root) {
        return;
    }
    let walked = root.to_owned();
    let task = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "Find multipreview annotations",
        move |_| {
            let mut found = HashMap::new();
            walk(&walked, &mut |file| {
                if let Ok(text) = std::fs::read_to_string(file) {
                    discovery::collect_multipreviews(&text, &mut found);
                }
            });
            discovery::resolve(&found)
        },
    );
    if let Ok(task) = task {
        world
            .resource_mut::<MultipreviewIndex>()
            .indexing
            .insert(root.to_owned(), task);
    }
}

/// Every `.kt` file under `folder`, past build output and tool folders.
fn walk(folder: &Path, visit: &mut impl FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                if !matches!(
                    name.as_ref(),
                    "build" | ".gradle" | ".git" | ".idea" | ".kotlin" | "node_modules" | ".fleet"
                ) {
                    walk(&path, visit);
                }
            }
            Ok(kind) if kind.is_file() && name.ends_with(".kt") => visit(&path),
            _ => {}
        }
    }
}

/// One panel's turn: follow the file, build, start the host, open previews,
/// take frames and ask for more.
fn step(
    world: &mut World,
    session: &mut Session,
    target: Option<PathBuf>,
    saved: &[PathBuf],
    now: Instant,
) -> Result<(), String> {
    // The file to show: the one targeted, else the last.
    let changed_file = match target {
        Some(target) if session.file.as_ref() != Some(&target) => {
            session.file = Some(target);
            true
        }
        _ => false,
    };
    let Some(file) = session.file.clone() else {
        return Ok(());
    };
    let gradle_saved = saved.iter().any(|f| {
        f.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with("build.gradle") || name.starts_with("settings.gradle")
        })
    });
    if changed_file || gradle_saved {
        session.module = Module::of(&file);
    }
    let module = session.module.clone();
    if let Some(module) = &module {
        index_build(world, &module.root);
    }
    let index_version = module
        .as_ref()
        .and_then(|m| world.resource::<MultipreviewIndex>().builds.get(&m.root))
        .map_or(0, |(version, _)| *version);
    let saved_here = saved.iter().any(|f| *f == file);
    let kotlin = |f: &&PathBuf| f.extension().is_some_and(|e| e == "kt" || e == "kts");
    // Saves in the file's own module rebuild (once saving pauses); saves
    // elsewhere in the build only say the previews may be out of date, as
    // Android Studio does: a build is 20 seconds or more.
    let saved_in_module = module.as_ref().is_some_and(|module| {
        saved
            .iter()
            .filter(kotlin)
            .any(|f| f.starts_with(&module.folder))
    });
    let saved_elsewhere = module.as_ref().is_some_and(|module| {
        saved
            .iter()
            .filter(kotlin)
            .any(|f| f.starts_with(&module.root) && !f.starts_with(&module.folder))
    });
    if saved_elsewhere {
        session.stale = true;
    }

    // What the file previews.
    if changed_file || saved_here || index_version != session.index_version {
        session.index_version = index_version;
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let empty = Multipreviews::new();
        let index = module
            .as_ref()
            .and_then(|m| world.resource::<MultipreviewIndex>().get(&m.root))
            .unwrap_or(&empty);
        let found = discovery::previews(&text, &name, index);
        if found != session.found || changed_file {
            session.found = found;
            reopen(session);
        }
    }
    if session.found.previews.is_empty() {
        session.status = Status::Idle;
        return Ok(());
    }
    let Some(module) = module else {
        return Err("This file isn't in a Gradle build".into());
    };

    // Build when the module changes or code in the build is saved; a
    // failed build waits for a change (or Rebuild).
    let built_for = session.built.as_ref().map(|(m, _, _)| m.clone());
    let mut cause = "saved";
    if built_for.as_ref() != Some(&module)
        && session.failed.as_ref() != Some(&module)
        && session.build.is_none()
        && session.rebuild_at.is_none()
    {
        session.rebuild_at = Some(now);
        cause = "opened";
    }
    if saved_in_module {
        session.failed = None;
        session.rebuild_at = Some(now + SAVE_PAUSE);
    }
    if let Some(at) = session.rebuild_at
        && at <= now
        && session.build.is_none()
    {
        session.rebuild_at = None;
        session.stale = false;
        session.building_since = Some((now, cause));
        info!("compose preview: building {} ({cause})", module.name());
        let building = module.clone();
        let task = world
            .resource_mut::<ManagedWork>()
            .spawn_task(None, "Build Compose previews", move |_| {
                let toolchain = Toolchain::find()?;
                let classpath = project::build(&building, &toolchain)?;
                let host = project::host(&toolchain, &classpath)?;
                Ok((classpath, host, toolchain))
            })
            .map_err(|e| e.to_string())?;
        session.build = Some(task);
        session.status = Status::Building;
    }
    if let Some(result) = session.build.as_ref().and_then(|task| task.try_recv().ok()) {
        session.build = None;
        if let Some((since, cause)) = session.building_since.take() {
            info!(
                "compose preview: built {} ({cause}) in {:.1}s: {}",
                module.name(),
                since.elapsed().as_secs_f32(),
                if result.is_ok() { "ok" } else { "failed" }
            );
        }
        if result.is_err() {
            session.failed = Some(module.clone());
        }
        // The JDK was found on the build's thread: finding it reads the
        // shell's environment, a hitch here.
        let (classpath, host_folder, toolchain) = result?;
        session.host = None;
        let started = Host::start(&toolchain, &host_folder, &classpath);
        if started.is_err() {
            session.failed = Some(module.clone());
        }
        session.host = Some(started?);
        session.built = Some((module.clone(), classpath, host_folder));
        reopen(session);
        session.status = Status::Rendering;
    }
    if session.build.is_some() {
        session.status = Status::Building;
    }
    let Some(host) = session.host.as_mut() else {
        return Ok(());
    };

    // Open what isn't, take replies, ask for frames.
    for shown in &mut session.previews {
        if !shown.opened && !shown.waiting && shown.error.is_none() {
            let function = shown.function.clone();
            let wrap = shown.config.size.is_none();
            host.send(&[
                "open",
                &shown.id,
                &session.found.class,
                &function,
                &shown.size[0].to_string(),
                &shown.size[1].to_string(),
                &shown.density.to_string(),
                &shown.config.font_scale.to_string(),
                if wrap { "1" } else { "0" },
            ])?;
            shown.waiting = true;
        }
    }
    while let Some(reply) = host.reply()? {
        match reply {
            Reply::Done { id } => {
                if let Some(shown) = session.previews.iter_mut().find(|s| s.id == id)
                    && !shown.opened
                {
                    shown.opened = true;
                    shown.waiting = false;
                    shown.frames = 0;
                }
            }
            Reply::Frame {
                id,
                size,
                content,
                rgba,
            } => {
                if let Some(shown) = session.previews.iter_mut().find(|s| s.id == id) {
                    shown.waiting = false;
                    shown.frames += 1;
                    shown.content = content;
                    shown.image = Some(egui::ColorImage::from_rgba_premultiplied(size, &rgba));
                    shown.error = None;
                }
            }
            Reply::Error { id, message } => {
                if let Some(shown) = session.previews.iter_mut().find(|s| s.id == id) {
                    shown.waiting = false;
                    // A failed open stays failed (until restarted); a failed
                    // frame or event leaves the scene to try again.
                    shown.error = Some(short_trace(&message));
                } else if id.is_empty() {
                    return Err(short_trace(&message));
                }
            }
        }
    }
    for shown in &mut session.previews {
        if !shown.opened {
            continue;
        }
        for event in shown.pointer.drain(..) {
            host.send(&[&event])?;
        }
        if shown.waiting {
            continue;
        }
        let live = shown.live(now);
        if live {
            let tick = shown.last_tick.replace(now).unwrap_or(now);
            shown.time += now - tick;
        } else {
            shown.last_tick = None;
        }
        // First frame at 0, then settled; while live, every interval.
        let wanted = match shown.frames {
            0 => true,
            1 if !live => {
                shown.time = shown.time.max(SETTLED);
                true
            }
            _ => live && shown.asked_at.is_none_or(|at| now - at >= FRAME_INTERVAL),
        };
        if wanted {
            host.send(&["frame", &shown.id, &shown.time.as_nanos().to_string()])?;
            shown.waiting = true;
            shown.asked_at = Some(now);
        }
    }
    session.status = if session.build.is_some() {
        Status::Building
    } else {
        Status::Rendering
    };
    Ok(())
}

/// The previews of the file afresh: new scenes for each frame.
fn reopen(session: &mut Session) {
    session.generation += 1;
    let generation = session.generation;
    // A preview made interactive stays so, rebuilt.
    let interactive: Vec<String> = session
        .previews
        .iter()
        .filter(|shown| shown.interactive)
        .map(|shown| shown.title.clone())
        .collect();
    let interactive = &interactive;
    if let Some(host) = session.host.as_mut() {
        for shown in &session.previews {
            let _ = host.send(&["close", &shown.id]);
        }
    }
    session.previews = session
        .found
        .previews
        .iter()
        .flat_map(|preview| {
            let many = preview.configs.len() > 1;
            preview
                .configs
                .iter()
                .enumerate()
                .map(move |(index, config)| {
                    let (width, height) = config.size.unwrap_or((600.0, 1200.0));
                    // Sharp, without a desktop frame becoming huge.
                    let density = (2.0_f32).min(2000.0 / width.max(height));
                    let title = match (&config.name, many) {
                        (Some(name), _) => format!("{} · {name}", preview.function),
                        (None, true) => format!("{} · {}", preview.function, index + 1),
                        (None, false) => preview.function.clone(),
                    };
                    let interactive = interactive.contains(&title);
                    Shown {
                        id: format!("{generation}.{index}:{}", preview.function),
                        function: preview.function.clone(),
                        title,
                        line: preview.line,
                        config: config.clone(),
                        density,
                        size: [
                            (width * density).round().max(1.0) as usize,
                            (height * density).round().max(1.0) as usize,
                        ],
                        opened: false,
                        error: None,
                        time: Duration::ZERO,
                        playing: false,
                        interactive,
                        live_until: None,
                        last_tick: None,
                        waiting: false,
                        asked_at: None,
                        frames: 0,
                        image: None,
                        texture: None,
                        content: [0, 0],
                        pressed: false,
                        pointer: Vec::new(),
                    }
                })
        })
        .collect();
}

/// An exception's message and where it came from in the project, without
/// the host's and the framework's frames.
fn short_trace(trace: &str) -> String {
    let lines: Vec<&str> = trace.lines().map(str::trim_end).collect();
    // The root cause is the most telling.
    let start = lines
        .iter()
        .rposition(|line| line.starts_with("Caused by:"))
        .unwrap_or(0);
    let mut kept: Vec<&str> = Vec::new();
    for line in &lines[start..] {
        let frame = line.trim_start().starts_with("at ");
        if !frame
            || ![
                "java.",
                "jdk.",
                "kotlin.",
                "kotlinx.",
                "androidx.compose.",
                "BedPreviewHost",
                "org.jetbrains.skia",
            ]
            .iter()
            .any(|skip| line.trim_start()[3..].starts_with(skip))
        {
            kept.push(line.trim_start());
        }
        if kept.len() >= 12 {
            break;
        }
    }
    kept.join("\n")
}

impl Panel for ComposePreviewPanel {
    const LABEL: &'static str = "Compose Preview";

    fn draw(ui: &mut egui::Ui, world: &mut World, _context: &UiContext<'_>, panel: Entity) {
        let (pinned, zoom) = world
            .get::<ComposePreviewPanel>(panel)
            .map(|p| (p.pinned.clone(), p.zoom))
            .unwrap_or_default();
        let mut sessions = std::mem::take(&mut world.resource_mut::<Sessions>().0);
        let mut actions = Actions::default();
        if let Some(session) = sessions.get_mut(&panel) {
            draw_session(ui, session, pinned.is_some(), zoom, &mut actions);
        } else {
            ui.weak("Open a Kotlin file with @Preview functions.");
        }
        world.resource_mut::<Sessions>().0 = sessions;
        apply(world, panel, actions);
    }
}

/// What the panel's controls asked for, done after drawing.
#[derive(Default)]
struct Actions {
    pin: Option<Option<String>>,
    zoom: Option<f32>,
    rebuild: bool,
    open_line: Option<(PathBuf, usize)>,
}

fn apply(world: &mut World, panel: Entity, actions: Actions) {
    if let Some(mut component) = world.get_mut::<ComposePreviewPanel>(panel) {
        if let Some(pin) = actions.pin {
            component.pinned = pin;
        }
        if let Some(zoom) = actions.zoom {
            component.zoom = zoom;
        }
    }
    if actions.rebuild
        && let Some(session) = world.resource_mut::<Sessions>().0.get_mut(&panel)
    {
        session.rebuild_at = Some(Instant::now());
        session.built = None;
        session.failed = None;
    }
    if let Some((file, line)) = actions.open_line {
        let options = bedtime_workbench::PathOptions {
            line: Some((line as u32, 0)),
            place: Some(Placement::From(panel)),
            ..default()
        };
        if let Err(error) = world.bedtime_mut().open_path(&file, options) {
            world.bedtime_mut().notify(Notification::warning(error));
        }
    }
}

fn draw_session(
    ui: &mut egui::Ui,
    session: &mut Session,
    pinned: bool,
    zoom: f32,
    actions: &mut Actions,
) {
    let now = Instant::now();
    egui::Frame::NONE.inner_margin(8).show(ui, |ui| {
        ui.horizontal(|ui| {
            let name = session
                .file
                .as_ref()
                .and_then(|f| f.file_name())
                .map_or_else(
                    || "No file".to_owned(),
                    |n| n.to_string_lossy().into_owned(),
                );
            ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate());
            match &session.status {
                Status::Building => {
                    ui.spinner();
                    ui.weak("Building…");
                }
                Status::Rendering
                    if session
                        .previews
                        .iter()
                        .any(|s| !s.opened && s.error.is_none()) =>
                {
                    ui.spinner();
                }
                _ => {}
            }
            if session.stale && session.status != Status::Building {
                ui.label(egui::RichText::new("Out of date").color(ui.visuals().warn_fg_color))
                    .on_hover_text("Code elsewhere in the build changed: Rebuild to see it");
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(pinned, "Pin")
                .on_hover_text("Keep showing this file's previews")
                .clicked()
            {
                actions.pin = Some(if pinned {
                    None
                } else {
                    session
                        .file
                        .as_ref()
                        .map(|f| f.to_string_lossy().into_owned())
                });
            }
            if ui
                .button("Rebuild")
                .on_hover_text("Build the module and render again")
                .clicked()
            {
                actions.rebuild = true;
            }
            let mut shown_zoom = if zoom <= 0.0 { 0.0 } else { zoom };
            let slider = ui.add(
                egui::Slider::new(&mut shown_zoom, 0.0..=2.0)
                    .show_value(false)
                    .custom_formatter(|v, _| {
                        if v <= 0.0 {
                            "Fit".into()
                        } else {
                            format!("{:.0}%", v * 100.0)
                        }
                    }),
            );
            if slider.changed() {
                actions.zoom = Some(shown_zoom);
            }
            slider.on_hover_text("Zoom (left: fit to the panel)");
        });
        if let Status::Failed(error) = &session.status {
            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "The previews couldn't be shown",
                );
                ui.add(egui::Label::new(egui::RichText::new(error).monospace()).selectable(true));
            });
        }
        if session.found.previews.is_empty() {
            ui.add_space(6.0);
            ui.weak("No @Preview functions in this file.");
            return;
        }
        ui.add_space(6.0);
        let available = ui.available_width();
        // One column: each frame fits the panel's width (or is shown at the
        // zoom, scrolled to sideways).
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Android previews are layoutlib's stills: nothing to play.
                let still = session
                    .built
                    .as_ref()
                    .is_some_and(|(_, classpath, _)| classpath.android.is_some());
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 16.0);
                    for shown in &mut session.previews {
                        draw_preview(
                            ui,
                            shown,
                            zoom,
                            available,
                            now,
                            still,
                            session.file.as_deref(),
                            actions,
                        );
                    }
                });
            });
    });
}

fn draw_preview(
    ui: &mut egui::Ui,
    shown: &mut Shown,
    zoom: f32,
    available: f32,
    now: Instant,
    still: bool,
    file: Option<&Path>,
    actions: &mut Actions,
) {
    if let Some(image) = shown.image.take() {
        match &mut shown.texture {
            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
            None => {
                shown.texture = Some(ui.ctx().load_texture(
                    format!("compose-preview-{}", shown.id),
                    image,
                    egui::TextureOptions::LINEAR,
                ))
            }
        }
    }
    // The frame's size in dp: its content's, when it hugs it.
    let content_dp = if shown.content[0] > 0 {
        egui::vec2(
            shown.content[0] as f32 / shown.density,
            shown.content[1] as f32 / shown.density,
        )
    } else {
        let (w, h) = shown.config.size.unwrap_or((200.0, 120.0));
        egui::vec2(w, h)
    };
    let frame_dp = shown
        .config
        .size
        .map_or(content_dp, |(w, h)| egui::vec2(w, h));
    let scale = if zoom > 0.0 {
        zoom
    } else {
        ((available - 24.0) / frame_dp.x).clamp(0.05, 1.0)
    };
    let width = (frame_dp.x * scale).max(160.0);
    ui.vertical(|ui| {
        ui.set_width(width);
        {
            let title = ui.add(
                egui::Label::new(egui::RichText::new(&shown.title).strong())
                    .truncate()
                    .sense(egui::Sense::click()),
            );
            if title.on_hover_text("Go to the function").clicked()
                && let Some(file) = file
            {
                actions.open_line = Some((file.to_owned(), shown.line));
            }
            if !still {
                ui.horizontal(|ui| {
                    let interactive = if shown.interactive {
                        "Stop interactive"
                    } else {
                        "Interactive"
                    };
                    if ui
                        .selectable_label(shown.interactive, interactive)
                        .on_hover_text(
                            "Use it: clicks, drags and scrolling reach it, and it runs live",
                        )
                        .clicked()
                    {
                        shown.interactive = !shown.interactive;
                        shown.pressed = false;
                    }
                    let play = if shown.playing { "Pause" } else { "Play" };
                    if ui
                        .small_button(play)
                        .on_hover_text("Run its animations")
                        .clicked()
                    {
                        shown.playing = !shown.playing;
                    }
                    if ui
                        .small_button("Restart")
                        .on_hover_text("From the start")
                        .clicked()
                    {
                        shown.opened = false;
                        shown.waiting = false;
                        shown.time = Duration::ZERO;
                        shown.frames = 0;
                        shown.error = None;
                    }
                    ui.weak(format!("{:.1}s", shown.time.as_secs_f32()));
                });
            }
            let size = content_dp * scale;
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
            if let Some(background) = shown.config.background {
                let [a, r, g, b] = background.to_be_bytes();
                ui.painter().rect_filled(
                    rect,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(r, g, b, a),
                );
            }
            match &shown.texture {
                Some(texture) => {
                    // The content's part of the frame.
                    let full = texture.size_vec2();
                    let uv = egui::Rect::from_min_max(
                        egui::Pos2::ZERO,
                        egui::pos2(
                            (shown.content[0] as f32 / full.x).min(1.0),
                            (shown.content[1] as f32 / full.y).min(1.0),
                        ),
                    );
                    ui.painter()
                        .image(texture.id(), rect, uv, egui::Color32::WHITE);
                }
                None => {
                    ui.painter()
                        .rect_filled(rect, 4.0, ui.visuals().faint_bg_color);
                    if shown.error.is_none() {
                        ui.put(rect, egui::Spinner::new());
                    }
                }
            }
            ui.painter().rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                egui::StrokeKind::Outside,
            );
            if shown.interactive {
                pointer(ui, shown, &response, rect, scale, now);
            } else if shown.opened && !still {
                response.on_hover_text("A still frame: Interactive to use it");
            }
            if let Some(error) = &shown.error {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(error)
                            .monospace()
                            .small()
                            .color(ui.visuals().error_fg_color),
                    )
                    .selectable(true)
                    .wrap(),
                );
            }
        }
    });
}

/// Clicks, drags and the wheel over a preview, as a finger's: they play it
/// a while, so what they start is seen.
fn pointer(
    ui: &egui::Ui,
    shown: &mut Shown,
    response: &egui::Response,
    rect: egui::Rect,
    scale: f32,
    now: Instant,
) {
    if !shown.opened {
        return;
    }
    let to_scene = |pos: egui::Pos2| {
        let local = (pos - rect.min) / scale * shown.density;
        (local.x, local.y)
    };
    let mut events: Vec<(&str, (f32, f32), (f32, f32))> = Vec::new();
    let (pressed, released, position, scroll) = ui.input(|input| {
        (
            input.pointer.primary_pressed(),
            input.pointer.primary_released(),
            input.pointer.interact_pos(),
            input.smooth_scroll_delta,
        )
    });
    if let Some(pos) = position {
        if pressed && response.hovered() {
            shown.pressed = true;
            events.push(("press", to_scene(pos), (0.0, 0.0)));
        } else if shown.pressed && response.dragged() {
            events.push(("move", to_scene(pos), (0.0, 0.0)));
        }
        if released && shown.pressed {
            shown.pressed = false;
            events.push(("release", to_scene(pos), (0.0, 0.0)));
        }
        if response.hovered() && scroll != egui::Vec2::ZERO {
            // A wheel notch is about 50 points here, one unit to Compose.
            events.push((
                "scroll",
                to_scene(pos),
                (-scroll.x / 50.0, -scroll.y / 50.0),
            ));
        }
    }
    if events.is_empty() {
        return;
    }
    shown.live_until = Some(now + LIVE_AFTER_USE);
    for (kind, (x, y), (dx, dy)) in events {
        let time = shown.time.as_nanos();
        let id = &shown.id;
        // As a finger: a drag scrolls a list.
        shown.pointer.push(format!(
            "pointer\t{id}\t{kind}\t{x}\t{y}\t{time}\t{dx}\t{dy}\t1"
        ));
    }
}
