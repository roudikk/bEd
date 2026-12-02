//! The Bevy Editor: a visual editor for Bevy games, in a bEd panel.
//!
//! bEd builds the workspace's game with its agent inside (a `bevy` patched so
//! `DefaultPlugins` adds it, see `project`), runs it, and talks to it over a
//! socket (`session`). The panel shows the game's world as Unity or Unreal
//! would: a Scene view with an editor camera and gizmos, the Game view (the
//! game's own cameras, playable), the hierarchy, an inspector for every
//! reflected component, resource and asset, play/pause/step, the console,
//! the project's assets and scenes, with undo for every edit.
mod camera;
mod changes;
mod editor;
mod gizmo;
mod inspector;
pub mod project;
pub mod session;
pub mod source;

use bedtime_ui::{UiContext, egui};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionHandler, ActionInvocation, ActionResult, BedtimeWorldExt as _,
    Handler, KeyChord, Modifiers, Panel, PanelInstance, PanelsAppExt as _, Placement, RedoDocument,
    Root, UndoDocument,
    persistence::{PersistenceAppExt as _, ReflectPersist, WorkbenchStore},
};
use bevy::input::keyboard::KeyCode;
use bevy::{math::Vec3, prelude::*};
use camera::EditorCamera;
use inspector::Edit;
use project::Project;
use serde_json::{Value, json};
use session::{Level, Line, Pending, Session};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

pub struct BevyEditorPlugin;

/// Kept with the workspace: whether the editor has opened itself there.
#[derive(
    Resource,
    Clone,
    Debug,
    Default,
    PartialEq,
    serde::Serialize,
    serde::Deserialize,
    bedtime_persistence::Persisted,
)]
#[persisted(key = "bevy_editor")]
pub struct EditorMemory {
    #[serde(default)]
    pub opened: bool,
}

impl Plugin for BevyEditorPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<BevyEditorPanel>()
            .init_resource::<BevyEditor>()
            .init_resource::<EditorMemory>()
            .persist::<EditorMemory, WorkbenchStore>()
            .add_panel::<BevyEditorPanel>()
            .add_action_handler::<RunGame>(
                Handler::new(run_game)
                    .available_when(|world, _| world.resource::<BevyEditor>().project().is_some()),
            )
            .add_action_handler::<StopGame>(Handler::new(stop_game).available_when(|world, _| {
                world
                    .resource::<BevyEditor>()
                    .session
                    .as_ref()
                    .is_some_and(Session::is_live)
            }))
            .add_action_handler::<PauseGame>(
                Handler::new(pause_game)
                    .available_when(|world, _| world.resource::<BevyEditor>().connected()),
            )
            .add_action_handler::<StepGame>(
                Handler::new(step_game)
                    .available_when(|world, _| world.resource::<BevyEditor>().connected()),
            )
            .add_systems(Update, (follow_workspace, pump).chain());
    }
}

macro_rules! action {
    ($name:ident, $key:literal, $label:literal, $keys:expr, $doc:literal) => {
        #[doc = $doc]
        pub struct $name;
        impl Action for $name {
            const KEY: &'static str = $key;
            const LABEL: &'static str = $label;
            const DEFAULT_KEYS: &'static [KeyChord] = $keys;
        }
    };
}

action!(
    RunGame,
    "bevy.run",
    "Bevy: Run Game",
    &[KeyChord::new(Modifiers::NONE, KeyCode::F5)],
    "Build the Bevy project's game with the editor's agent and run it (again)."
);
action!(
    StopGame,
    "bevy.stop",
    "Bevy: Stop Game",
    &[KeyChord::new(Modifiers::SHIFT, KeyCode::F5)],
    "Stop the game (or its build)."
);
action!(
    PauseGame,
    "bevy.pause",
    "Bevy: Pause or Resume Game",
    &[KeyChord::new(Modifiers::NONE, KeyCode::F6)],
    "Pause the game's systems, or let them run on."
);
action!(
    StepGame,
    "bevy.step",
    "Bevy: Step One Frame",
    &[KeyChord::new(Modifiers::NONE, KeyCode::F7)],
    "Run the paused game for one frame."
);

fn run_game(world: &mut World, _: ActionInvocation) -> ActionResult {
    if world
        .query::<&BevyEditorPanel>()
        .iter(world)
        .next()
        .is_none()
    {
        world
            .bedtime_mut()
            .open_panel_at(BevyEditorPanel, Placement::Largest)?;
    }
    world.resource_mut::<BevyEditor>().run();
    Ok(())
}

fn stop_game(world: &mut World, _: ActionInvocation) -> ActionResult {
    world.resource_mut::<BevyEditor>().stop();
    Ok(())
}

fn pause_game(world: &mut World, _: ActionInvocation) -> ActionResult {
    let mut editor = world.resource_mut::<BevyEditor>();
    let paused = editor.stats.paused;
    editor.send(json!({"t": if paused { "play" } else { "pause" }}));
    editor.stats.paused = !paused;
    Ok(())
}

fn step_game(world: &mut World, _: ActionInvocation) -> ActionResult {
    let mut editor = world.resource_mut::<BevyEditor>();
    editor.send(json!({"t": "step", "frames": 1}));
    editor.stats.paused = true;
    Ok(())
}

impl bedtime_workbench::ShowPanel for BevyEditorPanel {
    const SHOW: &'static str = "bevy.editor.show";
    const SHOW_LABEL: &'static str = "Bevy Editor";
}

/// The Bevy Editor's panel. What it shows lives in `BevyEditor`: one game
/// per window, whichever panel shows it.
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default, Persist)]
#[require(
    PanelInstance = PanelInstance::of::<Self>(),
    ActionHandler<UndoDocument> = ActionHandler::new(Handler::new(undo)),
    ActionHandler<RedoDocument> = ActionHandler::new(Handler::new(redo)),
)]
pub struct BevyEditorPanel;

impl Panel for BevyEditorPanel {
    const LABEL: &'static str = "Bevy Editor";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        editor::draw(ui, world, context, panel);
    }
}

fn undo(world: &mut World, _: ActionInvocation) -> ActionResult {
    let mut editor = world.resource_mut::<BevyEditor>();
    let Some(step) = editor.undo.pop() else {
        return Err("Nothing to undo".into());
    };
    editor.apply_step(&step, true);
    editor.redo.push(step);
    Ok(())
}

fn redo(world: &mut World, _: ActionInvocation) -> ActionResult {
    let mut editor = world.resource_mut::<BevyEditor>();
    let Some(step) = editor.redo.pop() else {
        return Err("Nothing to redo".into());
    };
    editor.apply_step(&step, false);
    editor.undo.push(step);
    Ok(())
}

/// The project, as far as it's known.
pub enum Detected {
    None,
    Loading(std::sync::Mutex<mpsc::Receiver<Result<Project, String>>>),
    Bevy(Project),
    NotBevy(String),
}

#[derive(Clone, Debug)]
pub struct Row {
    pub entity: u64,
    pub parent: Option<u64>,
    pub name: String,
    pub kind: String,
    pub internal: bool,
    pub order: u64,
    pub visible: Option<bool>,
    pub named: bool,
}

#[derive(Clone, Debug)]
pub struct Component {
    pub name: String,
    pub path: Option<String>,
    pub reflected: bool,
    pub removable: bool,
    pub id: u64,
    pub value: Value,
}

pub struct Inspected {
    pub entity: u64,
    pub components: Vec<Component>,
    /// World transforms: its own, and its parent's (identity for a root).
    pub global: Option<bevy::math::Mat4>,
    pub parent_global: bevy::math::Mat4,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub fps: f32,
    pub entities: u64,
    pub paused: bool,
    pub two_d: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct TypeEntry {
    pub path: String,
    pub name: String,
    pub module: String,
    pub insertable: bool,
}

/// One undoable step.
#[derive(Clone, Debug)]
pub enum Step {
    Edit(Edit),
    Transform {
        entity: u64,
        old: gizmo::Trs,
        new: gizmo::Trs,
    },
    Rename {
        entity: u64,
        old: String,
        new: String,
    },
    Reparent {
        entities: Vec<(u64, Option<u64>)>,
        parent: Option<u64>,
    },
    Insert {
        entity: u64,
        component: String,
    },
    Hide {
        entity: u64,
        old: bool,
    },
    /// A removed component; the game keeps a copy (`trash`) to put back.
    Remove {
        key: u64,
        entity: u64,
        component: String,
        trash: Option<u64>,
    },
    /// Deleted entities, kept the same way.
    Despawn {
        key: u64,
        entities: Vec<u64>,
        trash: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ViewTab {
    #[default]
    Scene,
    Game,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BottomTab {
    #[default]
    Console,
    Assets,
    Changes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LeftTab {
    #[default]
    Hierarchy,
    Resources,
}

/// Everything the editor knows and shows.
#[derive(Resource)]
pub struct BevyEditor {
    pub root: Option<PathBuf>,
    pub detected: Detected,
    pub game: usize,
    pub session: Option<Session>,
    pub console: Vec<Line>,
    pub rows: Vec<Row>,
    pub expanded: HashSet<u64>,
    pub selection: Vec<u64>,
    pub inspected: Option<Inspected>,
    pub stats: Stats,
    pub types: Vec<TypeEntry>,
    pub resources: Vec<TypeEntry>,
    pub resource_view: Option<(String, Value)>,
    pub resource_at: Instant,
    pub camera: EditorCamera,
    pub camera_sent: Option<EditorCamera>,
    pub camera_user_set: bool,
    /// Tries left at starting the Scene view where the game's camera is
    /// (until the game has one, or the view's been moved).
    pub camera_tries: u32,
    pub gizmo: gizmo::Gizmo,
    pub gizmos_visible: bool,
    pub grid: bool,
    pub undo: Vec<Step>,
    pub redo: Vec<Step>,
    pub last_edit_at: Instant,
    pub view_tab: ViewTab,
    pub bottom_tab: BottomTab,
    pub left_tab: LeftTab,
    pub views_sent: Option<Value>,
    pub textures: [Option<egui::TextureHandle>; 2],
    pub frame_sizes: [[u32; 2]; 2],
    pub game_focus: bool,
    pub game_modifiers: egui::Modifiers,
    pub embedded: bool,
    pub release: bool,
    pub time_scale: f32,
    pub show_internal: bool,
    pub hierarchy_filter: String,
    pub console_filter: String,
    pub console_levels: [bool; 4],
    pub add_component_filter: String,
    pub scene_name: String,
    pub renaming: Option<(u64, String)>,
    pub assets: Vec<editor::AssetEntry>,
    pub assets_at: Option<Instant>,
    pub assets_expanded: HashSet<PathBuf>,
    /// Files to open in bEd (a clicked error), after drawing.
    pub open_requests: Vec<(PathBuf, Option<(u32, u32)>)>,
    pub auto_opened: HashSet<PathBuf>,
    pub last_frame: Instant,
    pub scroll_to_selection: bool,
    pub left_width: f32,
    pub right_width: f32,
    pub bottom_height: f32,
    pub resource_filter: String,
    /// Changes written into the code (key=value).
    pub written: HashSet<String>,
    pub expanded_groups: HashSet<String>,
    /// Keys for undo steps a reply fills in.
    pub next_key: u64,
    /// The cursor the game asks for: grab mode ("none", "confined",
    /// "locked") and whether it's visible.
    pub game_cursor: (String, bool),
    /// bEd's own cursor is held for the game (locked or confined).
    pub holding_cursor: bool,
    /// Keys and buttons the game has been told are down.
    pub held: HashSet<String>,
    /// When the panel last drew: a panel that stops drawing (hidden behind
    /// another tab) gives the game's focus and the cursor back.
    pub drawn_at: Instant,
    /// The pointer is over the Game view, as the game was last told.
    pub pointer_in_game: bool,
    /// The project's Rust files, when listed (see `files`).
    pub source_files: std::sync::Arc<std::sync::Mutex<Option<(PathBuf, Vec<PathBuf>, Instant)>>>,
    /// Notifications to show (what Write to code and Go to code did).
    pub notices: Vec<(String, Level)>,
    /// Where each entity's row is in `rows`.
    pub row_index: std::collections::HashMap<u64, usize>,
    /// Bumped whenever `rows` changes.
    pub rows_generation: u64,
    /// The hierarchy's laid-out rows and groups, and what they were for.
    pub hierarchy_cache: Option<(u64, std::sync::Arc<Vec<(usize, usize, bool)>>, std::sync::Arc<Vec<(String, usize)>>)>,
}

impl Default for BevyEditor {
    fn default() -> Self {
        Self {
            root: None,
            detected: Detected::None,
            game: 0,
            session: None,
            console: Vec::new(),
            rows: Vec::new(),
            expanded: HashSet::new(),
            selection: Vec::new(),
            inspected: None,
            stats: Stats::default(),
            types: Vec::new(),
            resources: Vec::new(),
            resource_view: None,
            resource_at: Instant::now(),
            camera: EditorCamera::default(),
            camera_sent: None,
            camera_user_set: false,
            camera_tries: 0,
            gizmo: gizmo::Gizmo::default(),
            gizmos_visible: true,
            grid: true,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit_at: Instant::now(),
            view_tab: ViewTab::Scene,
            bottom_tab: BottomTab::Console,
            left_tab: LeftTab::Hierarchy,
            views_sent: None,
            textures: [None, None],
            frame_sizes: [[0, 0]; 2],
            game_focus: false,
            game_modifiers: egui::Modifiers::NONE,
            embedded: true,
            release: false,
            time_scale: 1.0,
            show_internal: false,
            hierarchy_filter: String::new(),
            console_filter: String::new(),
            console_levels: [true, true, true, true],
            add_component_filter: String::new(),
            scene_name: "scene".into(),
            renaming: None,
            assets: Vec::new(),
            assets_at: None,
            assets_expanded: HashSet::new(),
            open_requests: Vec::new(),
            auto_opened: HashSet::new(),
            last_frame: Instant::now(),
            scroll_to_selection: false,
            left_width: 240.0,
            right_width: 320.0,
            bottom_height: 170.0,
            resource_filter: String::new(),
            written: HashSet::new(),
            expanded_groups: HashSet::new(),
            next_key: 0,
            game_cursor: ("none".into(), true),
            holding_cursor: false,
            held: HashSet::new(),
            drawn_at: Instant::now(),
            pointer_in_game: false,
            source_files: Default::default(),
            notices: Vec::new(),
            row_index: std::collections::HashMap::new(),
            rows_generation: 0,
            hierarchy_cache: None,
        }
    }
}

const CONSOLE_LIMIT: usize = 20_000;

impl BevyEditor {
    pub fn project(&self) -> Option<&Project> {
        match &self.detected {
            Detected::Bevy(project) => Some(project),
            _ => None,
        }
    }

    pub fn connected(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.connected)
    }

    pub fn send(&self, message: Value) {
        if let Some(session) = &self.session {
            session.send(message);
        }
    }

    pub fn request(&mut self, message: Value, pending: Pending) {
        if let Some(session) = &mut self.session {
            session.request(message, pending);
        }
    }

    pub fn say(&mut self, text: impl Into<String>, level: Level) {
        self.console.push(Line::editor(text, level));
    }

    /// Builds and runs the chosen game.
    pub fn run(&mut self) {
        let Some(project) = self.project().cloned() else {
            return;
        };
        let Some(game) = project.games.get(self.game).cloned() else {
            return;
        };
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.reset_world();
        self.console
            .retain(|line| line.source == session::Source::Editor && false);
        self.session = Some(Session::start(project, game, self.embedded, self.release));
    }

    pub fn stop(&mut self) {
        if let Some(session) = &mut self.session {
            session.stop();
        }
        self.reset_world();
    }

    /// After `rows` changes: its index, and the hierarchy laid out again.
    pub fn reindex(&mut self) {
        self.row_index = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.entity, i))
            .collect();
        self.rows_generation += 1;
    }

    fn reset_world(&mut self) {
        self.rows.clear();
        self.reindex();
        self.inspected = None;
        self.stats = Stats::default();
        self.views_sent = None;
        self.camera_sent = None;
        self.game_focus = false;
        self.resource_view = None;
        self.types.clear();
        self.resources.clear();
        self.undo.clear();
        self.redo.clear();
    }

    pub fn select(&mut self, entities: Vec<u64>) {
        if entities != self.selection {
            self.gizmo.drag = None;
        }
        // Show it in the tree: its ancestors open.
        for entity in &entities {
            let mut parent = self.row(*entity).and_then(|r| r.parent);
            while let Some(p) = parent {
                self.expanded.insert(p);
                parent = self.row(p).and_then(|r| r.parent);
            }
        }
        self.scroll_to_selection = true;
        self.selection = entities;
        self.send(json!({"t": "select", "entities": self.selection}));
    }

    /// Sends edits, and keeps them for undo (a drag's edits as one step).
    pub fn apply_edits(&mut self, edits: Vec<Edit>) {
        for edit in edits {
            self.send(edit.message(&edit.new));
            let now = Instant::now();
            let merged = match self.undo.last_mut() {
                Some(Step::Edit(last))
                    if last.target == edit.target
                        && last.path == edit.path
                        && (edit.continuing || last.continuing)
                        && now.duration_since(self.last_edit_at) < Duration::from_millis(800) =>
                {
                    last.new = edit.new.clone();
                    last.continuing = edit.continuing;
                    true
                }
                _ => false,
            };
            if !merged {
                self.undo.push(Step::Edit(edit));
                if self.undo.len() > 500 {
                    self.undo.remove(0);
                }
            }
            self.redo.clear();
            self.last_edit_at = now;
        }
    }

    fn step_mut(&mut self, key: u64) -> Option<&mut Step> {
        self.undo
            .iter_mut()
            .chain(self.redo.iter_mut())
            .find(|step| match step {
                Step::Remove { key: k, .. } | Step::Despawn { key: k, .. } => *k == key,
                _ => false,
            })
    }

    /// Removes a component, so that undo puts it back.
    pub fn remove_component(&mut self, entity: u64, component: String) {
        self.next_key += 1;
        let key = self.next_key;
        self.request(
            json!({"t": "remove", "e": entity, "c": component}),
            Pending::Trashed { key },
        );
        self.record(Step::Remove {
            key,
            entity,
            component,
            trash: None,
        });
    }

    /// Deletes entities (and their children), so that undo brings them back.
    pub fn despawn(&mut self, entities: Vec<u64>) {
        if entities.is_empty() {
            return;
        }
        self.next_key += 1;
        let key = self.next_key;
        self.request(
            json!({"t": "despawn", "entities": entities}),
            Pending::Trashed { key },
        );
        self.selection.retain(|e| !entities.contains(e));
        self.inspected = None;
        self.record(Step::Despawn {
            key,
            entities,
            trash: None,
        });
    }

    pub fn record(&mut self, step: Step) {
        self.undo.push(step);
        self.redo.clear();
    }

    fn apply_step(&mut self, step: &Step, undoing: bool) {
        match step {
            Step::Edit(edit) => {
                let value = if undoing { &edit.old } else { &edit.new };
                self.send(edit.message(value));
            }
            Step::Transform { entity, old, new } => {
                let t = if undoing { old } else { new };
                self.send(transform_message(*entity, t));
            }
            Step::Rename { entity, old, new } => {
                let name = if undoing { old } else { new };
                self.send(json!({"t": "rename", "e": entity, "name": name}));
            }
            Step::Reparent { entities, parent } => {
                if undoing {
                    for (entity, old_parent) in entities {
                        self.send(
                            json!({"t": "reparent", "entities": [entity], "parent": old_parent}),
                        );
                    }
                } else {
                    let all: Vec<u64> = entities.iter().map(|(e, _)| *e).collect();
                    self.send(json!({"t": "reparent", "entities": all, "parent": parent}));
                }
            }
            Step::Insert { entity, component } => {
                let kind = if undoing { "remove" } else { "insert" };
                self.send(json!({"t": kind, "e": entity, "c": component}));
            }
            Step::Hide { entity, old } => {
                let visible = if undoing { *old } else { !*old };
                self.send(visibility_message(*entity, visible));
            }
            Step::Remove {
                key,
                entity,
                component,
                trash,
            } => {
                if undoing {
                    match trash {
                        Some(trash) => self.send(json!({"t": "restore", "trash": trash})),
                        None => self.say(
                            format!(
                                "{} isn't reflected, so it can't be put back",
                                crate::changes::short_type(component)
                            ),
                            Level::Warning,
                        ),
                    }
                } else {
                    let key = *key;
                    self.request(
                        json!({"t": "remove", "e": entity, "c": component}),
                        Pending::Trashed { key },
                    );
                }
            }
            Step::Despawn {
                key,
                entities,
                trash,
            } => {
                let key = *key;
                if undoing {
                    if let Some(trash) = trash {
                        self.request(
                            json!({"t": "restore", "trash": trash}),
                            Pending::Restored { key },
                        );
                    }
                } else {
                    self.request(
                        json!({"t": "despawn", "entities": entities}),
                        Pending::Trashed { key },
                    );
                }
            }
        }
        self.send(json!({"t": "refresh"}));
    }

    pub fn row(&self, entity: u64) -> Option<&Row> {
        self.row_index.get(&entity).and_then(|&i| self.rows.get(i))
    }

    fn handle(&mut self, message: Value) {
        match message["t"].as_str().unwrap_or("") {
            "hello" => {
                self.views_sent = None;
                self.camera_sent = None;
                self.send(json!({"t": "timescale", "scale": self.time_scale}));
                self.camera_tries = 20;
                // The code's files listed ahead of a first Write to code.
                if let Some(root) = self.project().map(|p| p.root.clone())
                    && self
                        .source_files
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_none_or(|(r, ..)| *r != root)
                {
                    let shared = self.source_files.clone();
                    std::thread::spawn(move || {
                        let files = crate::source::rust_files(std::slice::from_ref(&root));
                        *shared.lock().unwrap() = Some((root, files, Instant::now()));
                    });
                }
                self.request(json!({"t": "types"}), Pending::Types);
                if !self.selection.is_empty() {
                    self.send(json!({"t": "select", "entities": self.selection}));
                }
            }
            "hierarchy" => {
                self.rows = message["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| {
                        let r = r.as_array()?;
                        Some(Row {
                            entity: r.first()?.as_u64()?,
                            parent: r.get(1).and_then(Value::as_u64),
                            name: r.get(2)?.as_str()?.to_string(),
                            kind: r.get(3)?.as_str()?.to_string(),
                            internal: r.get(4)?.as_bool()?,
                            order: r.get(5).and_then(Value::as_u64).unwrap_or(0),
                            visible: r.get(6).and_then(Value::as_bool),
                            named: r.get(7).and_then(Value::as_bool).unwrap_or(false),
                        })
                    })
                    .collect();
                self.reindex();
                let before = self.selection.len();
                let index = &self.row_index;
                self.selection.retain(|e| index.contains_key(e));
                if self.selection.len() != before {
                    self.send(json!({"t": "select", "entities": self.selection}));
                }
            }
            "inspect" => {
                self.inspected = message["e"].as_u64().map(|entity| Inspected {
                    entity,
                    components: message["components"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| Component {
                            name: c["name"].as_str().unwrap_or("?").to_string(),
                            path: c["path"].as_str().map(str::to_string),
                            reflected: c["reflected"].as_bool().unwrap_or(false),
                            removable: c["removable"].as_bool().unwrap_or(false),
                            id: c["id"].as_u64().unwrap_or(0),
                            value: c["value"].clone(),
                        })
                        .collect(),
                    global: matrix(&message["global"]),
                    parent_global: matrix(&message["parent"]).unwrap_or(bevy::math::Mat4::IDENTITY),
                });
            }
            "stats" => {
                self.stats = Stats {
                    fps: message["fps"].as_f64().unwrap_or(0.0) as f32,
                    entities: message["entities"].as_u64().unwrap_or(0),
                    paused: message["paused"].as_bool().unwrap_or(false),
                    two_d: message["two_d"].as_bool(),
                };
                if let Some(two_d) = self.stats.two_d
                    && !self.camera_user_set
                    && self.camera.two_d != two_d
                {
                    self.camera.two_d = two_d;
                    self.camera_user_set = true;
                }
                // The Scene view starts where the game looks from, if it
                // hasn't been moved: a world far from the origin (or around
                // it, like a planet) is otherwise out of sight.
                let unmoved = self.camera
                    == EditorCamera {
                        two_d: self.camera.two_d,
                        ..EditorCamera::default()
                    };
                if self.camera_tries > 0 && !self.camera.two_d && unmoved {
                    self.camera_tries -= 1;
                    self.request(json!({"t": "game_camera"}), Pending::GameCamera);
                } else if !unmoved {
                    self.camera_tries = 0;
                }
            }
            "reply" => self.reply(&message),
            "cursor" => {
                self.game_cursor = (
                    message["grab"].as_str().unwrap_or("none").to_string(),
                    message["visible"].as_bool().unwrap_or(true),
                );
            }
            "error" => {
                let text = message["message"].as_str().unwrap_or("error").to_string();
                self.say(text, Level::Error);
            }
            _ => {}
        }
    }

    fn reply(&mut self, message: &Value) {
        let Some(pending) = message["id"]
            .as_u64()
            .and_then(|id| self.session.as_mut()?.take_pending(id))
        else {
            return;
        };
        if let Some(error) = message["error"].as_str() {
            self.say(error.to_string(), Level::Error);
            return;
        }
        let ok = &message["ok"];
        if self.pending_reply(&pending, ok) {
            return;
        }
        match pending {
            Pending::Pick { add } => {
                let mut selection = if add {
                    self.selection.clone()
                } else {
                    Vec::new()
                };
                if let Some(entity) = ok.as_u64() {
                    // Clicking a mesh that's part of a named group picks the
                    // group first, as Unity does with prefabs; again, the mesh.
                    let picked = self.pick_target(entity);
                    if add && selection.contains(&picked) {
                        selection.retain(|e| *e != picked);
                    } else {
                        selection.push(picked);
                    }
                }
                self.select(selection);
            }
            Pending::Select => {
                let entities: Vec<u64> = match ok {
                    Value::Array(all) => all.iter().filter_map(Value::as_u64).collect(),
                    other => other.as_u64().into_iter().collect(),
                };
                if !entities.is_empty() {
                    self.select(entities);
                }
            }
            Pending::Types => {
                self.types = type_entries(ok);
            }
            Pending::Resources => {
                self.resources = type_entries(ok);
            }
            Pending::Resource(path) => {
                self.resource_view = Some((path, ok.clone()));
            }
            Pending::GameCamera => {
                let get = |key: &str, n: usize| -> Option<Vec<f32>> {
                    let a = ok[key].as_array()?;
                    (a.len() == n)
                        .then(|| a.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect())
                };
                if let (Some(t), Some(r)) = (get("translation", 3), get("rotation", 4))
                    && self.camera_tries > 0
                {
                    self.camera_tries = 0;
                    self.camera.look_from(
                        Vec3::new(t[0], t[1], t[2]),
                        bevy::math::Quat::from_xyzw(r[0], r[1], r[2], r[3]).normalize(),
                    );
                }
            }
            Pending::Focus => {
                if let Some(center) = ok["center"].as_array() {
                    let c = Vec3::new(
                        center[0].as_f64().unwrap_or(0.0) as f32,
                        center[1].as_f64().unwrap_or(0.0) as f32,
                        center[2].as_f64().unwrap_or(0.0) as f32,
                    );
                    let radius = ok["radius"].as_f64().unwrap_or(1.0) as f32;
                    let height = self.frame_sizes[0][1].max(1) as f32;
                    self.camera.frame(c, radius, height);
                }
            }
            Pending::SceneSaved(path) => {
                let dropped: Vec<&str> = ok["dropped"]
                    .as_array()
                    .map(|d| d.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let mut text = format!("Saved {}", path.display());
                if !dropped.is_empty() {
                    text.push_str(&format!(
                        " (left out what doesn't serialize: {})",
                        dropped.join(", ")
                    ));
                }
                self.say(text, Level::Info);
                self.assets_at = None;
            }
            Pending::Trashed { key } => {
                let trash = ok["trash"].as_u64();
                match self.step_mut(key) {
                    Some(Step::Remove { trash: slot, .. } | Step::Despawn { trash: slot, .. }) => {
                        *slot = trash
                    }
                    _ => {}
                }
            }
            Pending::Restored { key } => {
                let entities: Vec<u64> = ok["entities"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_u64).collect())
                    .unwrap_or_default();
                // Back with new ids: the step deletes those now.
                if let Some(Step::Despawn {
                    entities: slot,
                    trash,
                    ..
                }) = self.step_mut(key)
                {
                    *slot = entities.clone();
                    *trash = None;
                }
                if !entities.is_empty() {
                    self.select(entities);
                }
            }
            Pending::Ignore | Pending::WriteTransform { .. } => {}
        }
    }

    /// A click on an entity inside an already-selected group selects the
    /// entity itself; otherwise its outermost named ancestor below a root
    /// that groups meshes (a glTF scene, a spawned prefab).
    fn pick_target(&self, entity: u64) -> u64 {
        if self.selection.contains(&entity) {
            return entity;
        }
        let mut chain = vec![entity];
        let mut parent = self.row(entity).and_then(|r| r.parent);
        while let Some(p) = parent {
            chain.push(p);
            parent = self.row(p).and_then(|r| r.parent);
        }
        // Already inside the selected group: go one level deeper.
        if let Some(index) = chain.iter().position(|e| self.selection.contains(e))
            && index > 0
        {
            return chain[index - 1];
        }
        // A scene instance root (from a glTF or scene file) is picked whole.
        for &candidate in chain.iter().rev() {
            if self.row(candidate).is_some_and(|r| r.kind == "scene") {
                return candidate;
            }
        }
        entity
    }
}

pub fn transform_message(entity: u64, t: &gizmo::Trs) -> Value {
    json!({
        "t": "transform",
        "e": entity,
        "translation": [t.translation.x, t.translation.y, t.translation.z],
        "rotation": [t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w],
        "scale": [t.scale.x, t.scale.y, t.scale.z],
    })
}

pub fn visibility_message(entity: u64, visible: bool) -> Value {
    json!({
        "t": "set",
        "edits": [{
            "e": entity,
            "c": "Visibility",
            "p": "",
            "v": {"$variant": if visible { "Inherited" } else { "Hidden" }},
        }]
    })
}

fn matrix(value: &Value) -> Option<bevy::math::Mat4> {
    let a = value.as_array()?;
    if a.len() != 16 {
        return None;
    }
    let mut m = [0f32; 16];
    for (i, v) in a.iter().enumerate() {
        m[i] = v.as_f64()? as f32;
    }
    Some(bevy::math::Mat4::from_cols_array(&m))
}

fn type_entries(value: &Value) -> Vec<TypeEntry> {
    let mut entries: Vec<TypeEntry> = value
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| TypeEntry {
            path: t["path"].as_str().unwrap_or("").to_string(),
            name: t["name"].as_str().unwrap_or("").to_string(),
            module: t["module"].as_str().unwrap_or("").to_string(),
            insertable: t["insertable"].as_bool().unwrap_or(true),
        })
        .collect();
    entries.sort_by_key(|a| a.name.to_lowercase());
    entries
}

/// Follows the workspace: when it's a Bevy project, reads it (in the
/// background) and opens the editor the first time.
fn follow_workspace(world: &mut World) {
    let root = world.get_resource::<Root>().map(|r| r.0.clone());
    let mut editor = world.resource_mut::<BevyEditor>();
    if editor.root != root {
        editor.root = root.clone();
        editor.stop();
        editor.session = None;
        editor.console.clear();
        editor.game = 0;
        editor.assets_at = None;
        editor.detected = match &root {
            Some(root) if project::looks_like_bevy(root) => {
                let (tx, rx) = mpsc::channel();
                let root = root.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(project::load(&root));
                });
                Detected::Loading(std::sync::Mutex::new(rx))
            }
            _ => Detected::None,
        };
    }
    let loaded = match &editor.detected {
        Detected::Loading(rx) => rx.lock().unwrap().try_recv().ok(),
        _ => None,
    };
    let Some(result) = loaded else {
        return;
    };
    match result {
        Ok(project) => {
            if let Some(index) = project.games.iter().position(|g| g.dir == project.root) {
                editor.game = index;
            }
            editor.detected = Detected::Bevy(project);
            let root = editor.root.clone();
            let first_time = root
                .as_ref()
                .is_some_and(|r| editor.auto_opened.insert(r.clone()));
            // Once per workspace: closed, it stays closed (View opens it).
            let first_time = first_time && !world.resource::<EditorMemory>().opened;
            world.resource_mut::<EditorMemory>().opened = true;
            let already_open = world
                .query::<&BevyEditorPanel>()
                .iter(world)
                .next()
                .is_some();
            if first_time && !already_open {
                let _ = world
                    .bedtime_mut()
                    .open_panel_at(BevyEditorPanel, Placement::Largest);
            }
        }
        Err(error) => {
            editor.detected = Detected::NotBevy(error);
        }
    }
}

/// Moves the build and the game along and takes in what the agent sent,
/// whether or not the panel is showing.
fn pump(world: &mut World) {
    {
        let mut editor = world.resource_mut::<BevyEditor>();
        if (editor.game_focus || editor.holding_cursor)
            && editor.drawn_at.elapsed() > Duration::from_millis(250)
        {
            editor::release_game(&mut editor);
            drop(editor);
            editor::hold_cursor(world);
        }
    }
    let mut editor = world.resource_mut::<BevyEditor>();
    let Some(session) = editor.session.as_mut() else {
        return;
    };
    let (lines, messages) = session.poll();
    let was_connected = editor.connected();
    editor.console.extend(lines);
    let len = editor.console.len();
    if len > CONSOLE_LIMIT {
        editor.console.drain(..len - CONSOLE_LIMIT);
    }
    for message in messages {
        editor.handle(message);
    }
    if !was_connected && !editor.connected() {
        return;
    }
    // Keep the camera where bEd has it.
    if editor.connected() && editor.camera_sent != Some(editor.camera) {
        let message = editor.camera.message();
        let mut message = message;
        message["gizmos"] = json!(editor.gizmos_visible);
        message["grid"] = json!(editor.grid);
        editor.send(message);
        editor.camera_sent = Some(editor.camera);
    }
    // The open resource, kept current.
    if let Some((path, _)) = &editor.resource_view
        && editor.left_tab == LeftTab::Resources
        && editor.resource_at.elapsed() > Duration::from_millis(300)
    {
        let path = path.clone();
        editor.resource_at = Instant::now();
        editor.request(
            json!({"t": "resource", "c": path}),
            Pending::Resource(path.clone()),
        );
    }
}
