//! bEd's editor agent: compiled into a Bevy game that bEd runs.
//!
//! bEd builds the game with `bevy` patched to a copy of the facade crate whose
//! `DefaultPlugins` adds `BedAgentPlugin` (this file). The agent connects to
//! bEd over TCP (`BED_EDITOR_PORT`) and serves it: the hierarchy, reflected
//! components and assets, edits, picking, an editor camera, frames of the
//! Scene and Game views, play/pause/step, scenes, and input for the game.
//!
//! Wire format, both ways: `len: u32 LE`, then `kind: u8`, then the payload
//! (`len` counts kind and payload). Kind 0 is a JSON message; kind 1, from the
//! agent only, is a frame: `view: u8`, `width: u32`, `height: u32`, 32 `f32`s
//! (the camera's world-from-view and clip-from-view matrices, column-major),
//! then tightly packed sRGB RGBA rows.

#![allow(dead_code, unused_imports, unused_variables, unused_mut, clippy::all)]

extern crate std;

use crate::app::{App, First, Plugin, PluginGroup, PluginGroupBuilder, Update};
use crate::ecs::prelude::*;
use crate::ecs::schedule::{InternedScheduleLabel, Schedule, ScheduleLabel, Schedules};
use crate::reflect::{
    GetPath, PartialReflect, Reflect, ReflectRef, TypeInfo, TypeRegistration, TypeRegistry,
    enums::{DynamicEnum, DynamicVariant, VariantInfo, VariantType},
    serde::TypedReflectDeserializer,
    std_traits::ReflectDefault,
    structs::DynamicStruct,
    tuple::DynamicTuple,
};
// Bevy's derives name its crates; inside `bevy` itself, these stand for them.
use crate::ecs as bevy_ecs;
use crate::reflect as bevy_reflect;
#[cfg(feature = "bevy_gizmos")]
use crate::gizmos as bevy_gizmos;
use crate::ecs::reflect::{AppTypeRegistry, ReflectComponent};
use crate::math::{Mat4, Quat, Vec2, Vec3, Vec3A};
use crate::transform::components::{GlobalTransform, Transform};
use crate::ecs::name::Name;
use crate::ecs::hierarchy::{ChildOf, Children};
use serde::de::DeserializeSeed;
use serde_json::{Value, json};
use std::{
    any::TypeId,
    boxed::Box,
    collections::{HashMap, HashSet},
    format,
    hash::{Hash, Hasher},
    io::{Read, Write},
    net::TcpStream,
    string::{String, ToString},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
    vec,
    vec::Vec,
};

/// Bevy's `DefaultPlugins`, plus bEd's agent last.
pub struct DefaultPlugins;

impl PluginGroup for DefaultPlugins {
    fn build(self) -> PluginGroupBuilder {
        crate::DefaultPluginsOriginal.build().add(BedAgentPlugin)
    }
}

/// Serves bEd's editor; does nothing when the game wasn't started by bEd.
pub struct BedAgentPlugin;

/// Marks what the agent spawns (cameras, readbacks): hidden from the hierarchy.
#[derive(Component)]
pub struct BedEditorOnly;

/// A game camera the Game view retargeted, with the target it had.
#[cfg(feature = "bevy_render")]
#[derive(Component)]
struct BedRetargeted(crate::camera::RenderTarget);

/// The game camera bEd made the default UI camera (the game's UI goes to the
/// camera that renders to the window, and none does once retargeted).
#[cfg(all(feature = "bevy_render", feature = "bevy_ui"))]
#[derive(Component)]
struct BedUiDefault;

const VIEW_SCENE: u8 = 0;
const VIEW_GAME: u8 = 1;

#[derive(Default)]
struct View {
    width: u32,
    height: u32,
    active: bool,
    #[cfg(feature = "bevy_render")]
    image: Option<crate::asset::Handle<crate::image::Image>>,
    camera: Option<Entity>,
    readback: Option<Entity>,
}

#[derive(Clone, Copy)]
struct EditorCamera {
    translation: Vec3,
    rotation: Quat,
    fov: f32,
    orthographic: bool,
    scale: f32,
}

impl Default for EditorCamera {
    fn default() -> Self {
        Self {
            translation: Vec3::new(-8.0, 6.0, 10.0),
            rotation: Transform::from_xyz(-8.0, 6.0, 10.0)
                .looking_at(Vec3::ZERO, Vec3::Y)
                .rotation,
            fov: 50f32.to_radians(),
            orthographic: false,
            scale: 0.01,
        }
    }
}

struct Link {
    out: Sender<Vec<u8>>,
    frames: [Arc<Mutex<Option<Vec<u8>>>>; 2],
    inbox: Mutex<Receiver<Value>>,
}

#[derive(Resource)]
struct Agent {
    link: Link,
    selected: Vec<Entity>,
    hierarchy_hash: u64,
    hierarchy_at: Instant,
    /// How often the hierarchy is sent: longer when listing it costs more,
    /// so a big world (100k entities) isn't slowed by it.
    hierarchy_every: Duration,
    inspect_every: Duration,
    inspect_cost: Duration,
    /// Per archetype (same components, same answers): kind, label, internal.
    archetype_rows: HashMap<crate::ecs::archetype::ArchetypeId, (&'static str, String, bool)>,
    inspect_hash: u64,
    inspect_at: Instant,
    stats_at: Instant,
    frames: u32,
    /// Frames since the game started.
    age: u32,
    views: [View; 2],
    camera: EditorCamera,
    paused: bool,
    stepping: u32,
    parked: Vec<Schedule>,
    names: HashMap<crate::ecs::component::ComponentId, (String, Option<String>)>,
    handles: Vec<crate::asset::UntypedHandle>,
    gizmos: bool,
    grid: bool,
    cursor: Vec2,
    /// Whether bEd has sent a cursor position yet (the first has no delta).
    cursor_known: bool,
    /// Where bEd says the cursor is over the Game view (physical pixels).
    /// The window only holds it during the frame: Bevy would otherwise warp
    /// the real cursor there, relative to the hidden window.
    cursor_at: Option<Vec2>,
    /// The cursor the game asks for (grab mode, visible), as last told bEd.
    cursor_sent: Option<(String, bool)>,
    /// The game's own cursor options, held back from the hidden window.
    #[cfg(feature = "bevy_window")]
    cursor_stash: Option<crate::window::CursorOptions>,
    /// What was removed or deleted, kept for undo.
    trash: HashMap<u64, Trashed>,
    next_trash: u64,
    started: Instant,
}

impl Plugin for BedAgentPlugin {
    fn build(&self, app: &mut App) {
        let Ok(port) = std::env::var("BED_EDITOR_PORT") else {
            return;
        };
        let stream = match TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap_or(0))) {
            Ok(stream) => stream,
            Err(error) => {
                std::eprintln!("bEd agent: can't reach the editor on port {port}: {error}");
                return;
            }
        };
        let _ = stream.set_nodelay(true);
        let link = connect(stream);
        let embedded = std::env::var("BED_EDITOR_GAME_VIEW").map_or(true, |v| v != "window");

        // The game's window stays hidden while its frames show in bEd.
        if embedded {
            #[cfg(feature = "bevy_window")]
            {
                let world = app.world_mut();
                let mut windows = world.query_filtered::<&mut crate::window::Window, With<crate::window::PrimaryWindow>>();
                for mut window in windows.iter_mut(world) {
                    window.visible = false;
                }
            }
        }

        let now = Instant::now();
        app.insert_resource(Agent {
            link,
            selected: Vec::new(),
            hierarchy_hash: 0,
            hierarchy_at: now,
            hierarchy_every: Duration::from_millis(250),
            inspect_every: Duration::from_millis(100),
            inspect_cost: Duration::ZERO,
            archetype_rows: HashMap::new(),
            inspect_hash: 0,
            inspect_at: now,
            stats_at: now,
            frames: 0,
            age: 0,
            views: Default::default(),
            camera: EditorCamera::default(),
            paused: false,
            stepping: 0,
            parked: Vec::new(),
            names: HashMap::new(),
            handles: Vec::new(),
            gizmos: true,
            grid: true,
            cursor: Vec2::ZERO,
            cursor_known: false,
            cursor_at: None,
            cursor_sent: None,
            #[cfg(feature = "bevy_window")]
            cursor_stash: None,
            trash: HashMap::new(),
            next_trash: 1,
            started: now,
        });
        app.add_systems(
            First,
            agent_first.before(crate::time::TimeSystems),
        );
        app.add_systems(crate::app::Last, agent_last);
        // Games that show their window themselves (after a few frames, say)
        // would undo the hiding: it's hidden again after their systems.
        #[cfg(feature = "bevy_window")]
        if embedded {
            app.add_systems(crate::app::PostUpdate, shield_window);
            app.add_systems(First, give_back_cursor);
            #[cfg(all(feature = "bevy_render", feature = "bevy_picking"))]
            {
                use crate::picking::PickingSystems;
                app.add_systems(
                    crate::app::PreUpdate,
                    point_at_game_view
                        .after(PickingSystems::ProcessInput)
                        .before(PickingSystems::Backend),
                );
            }
        }
        #[cfg(feature = "bevy_gizmos")]
        {
            use crate::gizmos::AppGizmoBuilder;
            app.init_gizmo_group::<BedGizmos>();
            app.add_systems(crate::app::PostUpdate, draw_gizmos.after(crate::transform::TransformSystems::Propagate));
        }
        send_json(
            &app.world().resource::<Agent>().link,
            json!({ "t": "hello", "pid": std::process::id(), "embedded": embedded }),
        );
    }

    #[cfg(feature = "bevy_gizmos")]
    fn finish(&self, app: &mut App) {
        if !app.world().contains_resource::<Agent>() {
            return;
        }
        use crate::gizmos::config::GizmoConfigStore;
        let world = app.world_mut();
        if let Some(mut store) = world.get_resource_mut::<GizmoConfigStore>() {
            let (config, _) = store.config_mut::<BedGizmos>();
            config.render_layers = crate::camera::visibility::RenderLayers::layer(EDITOR_LAYER);
            config.depth_bias = -0.0001;
            config.line.width = 1.5;
        }
    }
}

const EDITOR_LAYER: usize = 31;

#[cfg(feature = "bevy_gizmos")]
#[derive(Default, Reflect, crate::gizmos::config::GizmoConfigGroup)]
struct BedGizmos;

// ---------------------------------------------------------------------------
// Transport

fn connect(stream: TcpStream) -> Link {
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let (in_tx, in_rx) = mpsc::channel::<Value>();
    let frames: [Arc<Mutex<Option<Vec<u8>>>>; 2] = Default::default();
    let mut reader = stream.try_clone().expect("clone the editor's socket");
    std::thread::Builder::new()
        .name("bed-agent-read".into())
        .spawn(move || {
            let mut header = [0u8; 4];
            loop {
                if reader.read_exact(&mut header).is_err() {
                    break;
                }
                let len = u32::from_le_bytes(header) as usize;
                let mut body = vec![0u8; len];
                if reader.read_exact(&mut body).is_err() {
                    break;
                }
                if body.first() == Some(&0) {
                    if let Ok(value) = serde_json::from_slice::<Value>(&body[1..]) {
                        if in_tx.send(value).is_err() {
                            break;
                        }
                    }
                }
            }
            // The editor went away: so does the game it ran.
            std::process::exit(0);
        })
        .expect("start the agent's reader");
    let slots = frames.clone();
    let mut writer = stream;
    std::thread::Builder::new()
        .name("bed-agent-write".into())
        .spawn(move || {
            loop {
                match out_rx.recv_timeout(Duration::from_millis(2)) {
                    Ok(message) => {
                        if writer.write_all(&message).is_err() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                while let Ok(message) = out_rx.try_recv() {
                    if writer.write_all(&message).is_err() {
                        return;
                    }
                }
                for slot in &slots {
                    let frame = slot.lock().unwrap().take();
                    if let Some(frame) = frame {
                        if writer.write_all(&frame).is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .expect("start the agent's writer");
    Link {
        out: out_tx,
        frames,
        inbox: Mutex::new(in_rx),
    }
}

fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.extend_from_slice(&((payload.len() + 1) as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

fn send_json(link: &Link, value: Value) {
    let _ = link.out.send(packet(0, value.to_string().as_bytes()));
}

// ---------------------------------------------------------------------------
// The frame's work

fn agent_first(world: &mut World) {
    let messages: Vec<Value> = {
        let agent = world.resource::<Agent>();
        let inbox = agent.link.inbox.lock().unwrap();
        inbox.try_iter().collect()
    };
    for message in messages {
        let id = message.get("id").cloned();
        let result = handle(world, &message);
        let agent = world.resource::<Agent>();
        match (id, result) {
            (Some(id), Ok(value)) => send_json(&agent.link, json!({"t": "reply", "id": id, "ok": value})),
            (Some(id), Err(error)) => send_json(&agent.link, json!({"t": "reply", "id": id, "error": error})),
            (None, Err(error)) => send_json(&agent.link, json!({"t": "error", "message": error})),
            (None, Ok(_)) => {}
        }
    }
    run_pause(world);
    #[cfg(feature = "bevy_render")]
    sync_views(world);
}

fn agent_last(world: &mut World) {
    let now = Instant::now();
    {
        let mut agent = world.resource_mut::<Agent>();
        agent.frames += 1;
        agent.age = agent.age.saturating_add(1);
    }
    let (hierarchy_due, inspect_due, stats_due) = {
        let agent = world.resource::<Agent>();
        (
            now.duration_since(agent.hierarchy_at) > agent.hierarchy_every,
            now.duration_since(agent.inspect_at) > agent.inspect_every,
            now.duration_since(agent.stats_at) > Duration::from_millis(500),
        )
    };
    if hierarchy_due {
        world.resource_mut::<Agent>().hierarchy_at = now;
        send_hierarchy(world, false);
    }
    if inspect_due {
        world.resource_mut::<Agent>().inspect_at = now;
        let started = Instant::now();
        send_inspector(world, false);
        let spent = started.elapsed();
        let mut agent = world.resource_mut::<Agent>();
        agent.inspect_cost = spent;
        agent.inspect_every = (spent * 20).clamp(Duration::from_millis(100), Duration::from_secs(5));
    }
    if stats_due {
        let entities = world.entities().count_spawned();
        let two_d = game_is_2d(world);
        let mut agent = world.resource_mut::<Agent>();
        let seconds = now.duration_since(agent.stats_at).as_secs_f32();
        let fps = agent.frames as f32 / seconds.max(0.001);
        agent.frames = 0;
        agent.stats_at = now;
        let paused = agent.paused;
        let inspect_ms = agent.inspect_cost.as_secs_f32() * 1000.0;
        send_json(
            &agent.link,
            json!({"t": "stats", "fps": fps, "entities": entities, "paused": paused, "two_d": two_d, "inspect_ms": inspect_ms}),
        );
    }
}

/// Whether the game looks 2D: 2D cameras and no 3D ones.
fn game_is_2d(world: &mut World) -> Value {
    #[cfg(feature = "bevy_render")]
    {
        use crate::camera::{Camera2d, Camera3d};
        let two = world
            .query_filtered::<(), (With<Camera2d>, Without<BedEditorOnly>)>()
            .iter(world)
            .count();
        let three = world
            .query_filtered::<(), (With<Camera3d>, Without<BedEditorOnly>)>()
            .iter(world)
            .count();
        if two + three > 0 {
            return json!(two > 0 && three == 0);
        }
    }
    Value::Null
}

#[cfg(feature = "bevy_window")]
fn shield_window(world: &mut World) {
    use crate::window::{CursorGrabMode, CursorOptions, PrimaryWindow, Window};
    let mut windows = world.query_filtered::<(&mut Window, Option<&mut CursorOptions>), With<PrimaryWindow>>();
    let mut wanted = None;
    let mut stash = None;
    for (mut window, cursor) in windows.iter_mut(world) {
        if window.visible {
            window.visible = false;
        }
        // Taken back before bevy_winit sees it, or it moves the OS cursor.
        if window.physical_cursor_position().is_some() {
            window.bypass_change_detection().set_physical_cursor_position(None);
        }
        // The game's cursor grab goes to bEd (which grabs within the Game
        // view), not to the hidden window: that would trap the real cursor
        // in a window the size of the screen.
        if let Some(mut cursor) = cursor {
            let grab = match cursor.grab_mode {
                CursorGrabMode::None => "none",
                CursorGrabMode::Confined => "confined",
                CursorGrabMode::Locked => "locked",
            };
            wanted = Some((grab.to_string(), cursor.visible));
            if cursor.grab_mode != CursorGrabMode::None || !cursor.visible {
                stash = Some(cursor.clone());
                cursor.grab_mode = CursorGrabMode::None;
                cursor.visible = true;
            }
        }
    }
    let mut agent = world.resource_mut::<Agent>();
    agent.cursor_stash = stash;
    if wanted.is_some() && wanted != agent.cursor_sent {
        let (grab, visible) = wanted.clone().unwrap();
        agent.cursor_sent = wanted;
        send_json(&agent.link, json!({"t": "cursor", "grab": grab, "visible": visible}));
    }
}

/// The game sees its own cursor options again, for its frame.
fn give_back_cursor(world: &mut World) {
    use crate::window::{CursorOptions, PrimaryWindow, Window};
    let at = world.resource::<Agent>().cursor_at;
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    for mut window in windows.iter_mut(world) {
        window
            .bypass_change_detection()
            .set_physical_cursor_position(at.map(|p| p.as_dvec2()));
    }
    let Some(stash) = world.resource_mut::<Agent>().cursor_stash.take() else {
        return;
    };
    let mut windows = world.query_filtered::<&mut CursorOptions, With<PrimaryWindow>>();
    for mut cursor in windows.iter_mut(world) {
        *cursor = stash.clone();
    }
}

/// A removed component or deleted entities, to put back.
enum Trashed {
    Component {
        entity: Entity,
        reflect: ReflectComponent,
        value: Box<dyn Reflect>,
    },
    Entities(Vec<Saved>),
}

/// An entity's reflected components and its children's, for undoing a delete.
struct Saved {
    parent: Option<Entity>,
    components: Vec<(ReflectComponent, Box<dyn Reflect>)>,
    children: Vec<Saved>,
}

fn save(world: &World, source: Entity, registry: &TypeRegistry) -> Option<Saved> {
    let entity = world.get_entity(source).ok()?;
    let mut components = Vec::new();
    for id in entity.archetype().components().iter().copied() {
        let Some(type_id) = world.components().get_info(id).and_then(|i| i.type_id()) else {
            continue;
        };
        if type_id == TypeId::of::<ChildOf>() || type_id == TypeId::of::<Children>() {
            continue;
        }
        let Some(reflect) = registry.get(type_id).and_then(|r| r.data::<ReflectComponent>()) else {
            continue;
        };
        if let Ok(value) = world.get_reflect(source, type_id) {
            if let Ok(copy) = value.reflect_clone() {
                components.push((reflect.clone(), copy));
            }
        }
    }
    let children = world
        .get::<Children>(source)
        .map(|c| c.iter().filter_map(|child| save(world, child, registry)).collect())
        .unwrap_or_default();
    Some(Saved {
        parent: world.get::<ChildOf>(source).map(ChildOf::parent),
        components,
        children,
    })
}

fn restore_saved(world: &mut World, saved: &Saved, parent: Option<Entity>, registry: &TypeRegistry) -> Entity {
    let id = world.spawn_empty().id();
    {
        let mut entity = world.entity_mut(id);
        for (reflect, value) in &saved.components {
            reflect.insert(&mut entity, value.as_partial_reflect(), registry);
        }
    }
    if let Some(parent) = parent.or(saved.parent).filter(|p| world.get_entity(*p).is_ok()) {
        world.entity_mut(id).insert(ChildOf(parent));
    }
    for child in &saved.children {
        restore_saved(world, child, Some(id), registry);
    }
    id
}

fn put_in_trash(world: &mut World, trashed: Trashed) -> u64 {
    let mut agent = world.resource_mut::<Agent>();
    let id = agent.next_trash;
    agent.next_trash += 1;
    agent.trash.insert(id, trashed);
    // A long session's deletions needn't all be kept.
    if agent.trash.len() > 200 {
        if let Some(&oldest) = agent.trash.keys().min() {
            agent.trash.remove(&oldest);
        }
    }
    id
}

// ---------------------------------------------------------------------------
// Requests

fn entity(value: &Value) -> Result<Entity, String> {
    value
        .as_u64()
        .and_then(Entity::try_from_bits)
        .ok_or_else(|| "not an entity".to_string())
}

fn field<'a>(message: &'a Value, name: &str) -> Result<&'a Value, String> {
    message.get(name).ok_or_else(|| format!("missing `{name}`"))
}

fn text<'a>(message: &'a Value, name: &str) -> Result<&'a str, String> {
    field(message, name)?
        .as_str()
        .ok_or_else(|| format!("`{name}` isn't text"))
}

fn handle(world: &mut World, message: &Value) -> Result<Value, String> {
    let kind = message.get("t").and_then(Value::as_str).unwrap_or("");
    match kind {
        "select" => {
            let selected = field(message, "entities")?
                .as_array()
                .map(|all| all.iter().filter_map(|e| entity(e).ok()).collect())
                .unwrap_or_default();
            world.resource_mut::<Agent>().selected = selected;
            send_inspector(world, true);
            Ok(Value::Null)
        }
        "refresh" => {
            send_hierarchy(world, true);
            send_inspector(world, true);
            Ok(Value::Null)
        }
        "set" => {
            for edit in batch(message) {
                set(world, edit)?;
            }
            send_inspector(world, true);
            Ok(Value::Null)
        }
        "transform" => {
            let target = entity(field(message, "e")?)?;
            let mut entity = world.get_entity_mut(target).map_err(|e| e.to_string())?;
            let Some(mut transform) = entity.get_mut::<Transform>() else {
                return Err("no Transform".into());
            };
            if let Some(v) = vec3(message.get("translation")) {
                transform.translation = v;
            }
            if let Some(q) = quat(message.get("rotation")) {
                transform.rotation = q;
            }
            if let Some(v) = vec3(message.get("scale")) {
                transform.scale = v;
            }
            Ok(Value::Null)
        }
        "insert" => {
            let target = entity(field(message, "e")?)?;
            let path = text(message, "c")?;
            insert_default(world, target, path)?;
            send_inspector(world, true);
            Ok(Value::Null)
        }
        "remove" => {
            let target = entity(field(message, "e")?)?;
            let path = text(message, "c")?;
            // A copy first, to put back on undo.
            let kept = {
                let registry = world.resource::<AppTypeRegistry>().clone();
                let registry = registry.read();
                registration(&registry, path).ok().and_then(|r| {
                    let reflect = r.data::<ReflectComponent>()?.clone();
                    let value = world.get_reflect(target, r.type_id()).ok()?.reflect_clone().ok()?;
                    Some((reflect, value))
                })
            };
            remove_component(world, target, path)?;
            let trash = kept.map(|(reflect, value)| {
                put_in_trash(world, Trashed::Component { entity: target, reflect, value })
            });
            send_inspector(world, true);
            Ok(json!({"trash": trash}))
        }
        "restore" => {
            let id = field(message, "trash")?.as_u64().ok_or("bad trash id")?;
            let trashed = world
                .resource_mut::<Agent>()
                .trash
                .remove(&id)
                .ok_or("that's no longer kept")?;
            let registry = world.resource::<AppTypeRegistry>().clone();
            let registry = registry.read();
            let restored = match trashed {
                Trashed::Component { entity, reflect, value } => {
                    let mut target = world.get_entity_mut(entity).map_err(|e| e.to_string())?;
                    reflect.insert(&mut target, value.as_partial_reflect(), &registry);
                    vec![entity.to_bits()]
                }
                Trashed::Entities(saved) => saved
                    .iter()
                    .map(|s| restore_saved(world, s, None, &registry).to_bits())
                    .collect(),
            };
            drop(registry);
            send_hierarchy(world, true);
            send_inspector(world, true);
            Ok(json!({"entities": restored}))
        }
        "spawn" => {
            let name = message.get("name").and_then(Value::as_str).unwrap_or("Entity").to_string();
            let mut spawned = world.spawn((Name::new(name), Transform::default()));
            #[cfg(feature = "bevy_render")]
            spawned.insert(crate::camera::visibility::Visibility::default());
            if let Some(parent) = message.get("parent").and_then(|p| entity(p).ok()) {
                spawned.insert(ChildOf(parent));
            }
            if let Some(v) = vec3(message.get("translation")) {
                spawned.get_mut::<Transform>().unwrap().translation = v;
            }
            let id = spawned.id();
            send_hierarchy(world, true);
            Ok(json!(id.to_bits()))
        }
        "despawn" => {
            let targets = entities(message);
            let saved: Vec<Saved> = {
                let registry = world.resource::<AppTypeRegistry>().clone();
                let registry = registry.read();
                targets.iter().filter_map(|t| save(world, *t, &registry)).collect()
            };
            for target in targets {
                if let Ok(entity) = world.get_entity_mut(target) {
                    entity.despawn();
                }
            }
            let trash = put_in_trash(world, Trashed::Entities(saved));
            world.resource_mut::<Agent>().selected.clear();
            send_hierarchy(world, true);
            Ok(json!({"trash": trash}))
        }
        "duplicate" => {
            let mut copies = Vec::new();
            for target in entities(message) {
                copies.push(duplicate(world, target, None)?.to_bits());
            }
            send_hierarchy(world, true);
            Ok(json!(copies))
        }
        "reparent" => {
            let parent = message.get("parent").and_then(|p| entity(p).ok());
            for target in entities(message) {
                if Some(target) == parent {
                    continue;
                }
                let mut entity = world.get_entity_mut(target).map_err(|e| e.to_string())?;
                match parent {
                    Some(parent) => {
                        // Keep where it is in the world.
                        let global = entity.get::<GlobalTransform>().copied();
                        entity.insert(ChildOf(parent));
                        if let (Some(global), Some(parent_global)) =
                            (global, world.get::<GlobalTransform>(parent).copied())
                        {
                            let local = global.reparented_to(&parent_global);
                            if let Some(mut transform) = world.get_mut::<Transform>(target) {
                                *transform = local;
                            }
                        }
                    }
                    None => {
                        let global = entity.get::<GlobalTransform>().copied();
                        entity.remove::<ChildOf>();
                        if let (Some(global), Some(mut transform)) =
                            (global, world.get_mut::<Transform>(target))
                        {
                            *transform = global.compute_transform();
                        }
                    }
                }
            }
            send_hierarchy(world, true);
            Ok(Value::Null)
        }
        "rename" => {
            let target = entity(field(message, "e")?)?;
            let name = text(message, "name")?.to_string();
            world
                .get_entity_mut(target)
                .map_err(|e| e.to_string())?
                .insert(Name::new(name));
            send_hierarchy(world, true);
            Ok(Value::Null)
        }
        "transform_of" => {
            let target = entity(field(message, "e")?)?;
            let t = world.get::<Transform>(target).ok_or("no Transform")?;
            Ok(json!({
                "translation": t.translation.to_array(),
                "rotation": t.rotation.to_array(),
                "scale": t.scale.to_array(),
            }))
        }
        "game_camera" => {
            // The game's main 3D camera (lowest order), for the Scene view to
            // start where the game looks from.
            use crate::camera::{Camera, Camera3d};
            let mut cameras = world.query_filtered::<(&Camera, &GlobalTransform), (With<Camera3d>, Without<BedEditorOnly>)>();
            let best = cameras
                .iter(world)
                .filter(|(c, _)| c.is_active)
                .min_by_key(|(c, _)| c.order)
                .map(|(_, g)| g.compute_transform());
            Ok(best.map_or(Value::Null, |t| {
                json!({"translation": t.translation.to_array(), "rotation": t.rotation.to_array()})
            }))
        }
        "types" => Ok(types(world)),
        "resources" => Ok(resources(world)),
        "play" => {
            world.resource_mut::<Agent>().paused = false;
            Ok(Value::Null)
        }
        "pause" => {
            world.resource_mut::<Agent>().paused = true;
            Ok(Value::Null)
        }
        "step" => {
            let mut agent = world.resource_mut::<Agent>();
            agent.paused = true;
            agent.stepping += message.get("frames").and_then(Value::as_u64).unwrap_or(1) as u32;
            Ok(Value::Null)
        }
        "timescale" => {
            let scale = message.get("scale").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            world
                .resource_mut::<crate::time::Time<crate::time::Virtual>>()
                .set_relative_speed(scale.max(0.0));
            Ok(Value::Null)
        }
        "camera" => {
            let mut agent = world.resource_mut::<Agent>();
            if let Some(v) = vec3(message.get("translation")) {
                agent.camera.translation = v;
            }
            if let Some(q) = quat(message.get("rotation")) {
                agent.camera.rotation = q;
            }
            if let Some(f) = message.get("fov").and_then(Value::as_f64) {
                agent.camera.fov = f as f32;
            }
            if let Some(o) = message.get("orthographic").and_then(Value::as_bool) {
                agent.camera.orthographic = o;
            }
            if let Some(s) = message.get("scale").and_then(Value::as_f64) {
                agent.camera.scale = s as f32;
            }
            if let Some(g) = message.get("gizmos").and_then(Value::as_bool) {
                agent.gizmos = g;
            }
            if let Some(g) = message.get("grid").and_then(Value::as_bool) {
                agent.grid = g;
            }
            Ok(Value::Null)
        }
        "views" => {
            let mut agent = world.resource_mut::<Agent>();
            for (index, key) in ["scene", "game"].iter().enumerate() {
                if let Some(view) = message.get(*key) {
                    let v = &mut agent.views[index];
                    v.width = view.get("w").and_then(Value::as_u64).unwrap_or(0).clamp(0, 8192) as u32;
                    v.height = view.get("h").and_then(Value::as_u64).unwrap_or(0).clamp(0, 8192) as u32;
                    v.active = view.get("active").and_then(Value::as_bool).unwrap_or(false);
                }
            }
            Ok(Value::Null)
        }
        "pick" => {
            let x = message.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let y = message.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            #[cfg(feature = "bevy_render")]
            {
                let picked = pick(world, Vec2::new(x, y));
                return Ok(picked.map_or(Value::Null, |e| json!(e.to_bits())));
            }
            #[allow(unreachable_code)]
            Ok(Value::Null)
        }
        "focus" => {
            // Where the editor camera should look to frame an entity.
            let target = entity(field(message, "e")?)?;
            Ok(bounds(world, target).map_or(Value::Null, |(center, radius)| {
                json!({"center": [center.x, center.y, center.z], "radius": radius})
            }))
        }
        "input" => {
            #[cfg(feature = "bevy_window")]
            for event in field(message, "events")?.as_array().into_iter().flatten() {
                input(world, event);
            }
            Ok(Value::Null)
        }
        "save_scene" => save_scene(world, message),
        "load_scene" => load_asset(world, message, true),
        "spawn_asset" => load_asset(world, message, false),
        "set_asset" => {
            for edit in batch(message) {
                set_asset(world, edit)?;
            }
            send_inspector(world, true);
            Ok(Value::Null)
        }
        "set_resource" => {
            for edit in batch(message) {
                set_resource(world, edit)?;
            }
            Ok(Value::Null)
        }
        "resource" => {
            let path = text(message, "c")?;
            resource_node(world, path)
        }
        "exit" => {
            std::process::exit(0);
        }
        other => Err(format!("unknown request `{other}`")),
    }
}

fn batch(message: &Value) -> Vec<&Value> {
    match message.get("edits").and_then(Value::as_array) {
        Some(edits) => edits.iter().collect(),
        None => vec![message],
    }
}

fn entities(message: &Value) -> Vec<Entity> {
    if let Some(all) = message.get("entities").and_then(Value::as_array) {
        return all.iter().filter_map(|e| entity(e).ok()).collect();
    }
    message.get("e").and_then(|e| entity(e).ok()).into_iter().collect()
}

fn vec3(value: Option<&Value>) -> Option<Vec3> {
    let a = value?.as_array()?;
    Some(Vec3::new(
        a.first()?.as_f64()? as f32,
        a.get(1)?.as_f64()? as f32,
        a.get(2)?.as_f64()? as f32,
    ))
}

fn quat(value: Option<&Value>) -> Option<Quat> {
    let a = value?.as_array()?;
    Some(
        Quat::from_xyzw(
            a.first()?.as_f64()? as f32,
            a.get(1)?.as_f64()? as f32,
            a.get(2)?.as_f64()? as f32,
            a.get(3)?.as_f64()? as f32,
        )
        .normalize(),
    )
}

// ---------------------------------------------------------------------------
// Play, pause and step

/// While paused, `Update` and the fixed loop are parked out of the schedules
/// (so nothing the game does runs) and virtual time stands still; transforms
/// still propagate and the editor's views still render. A step runs them once.
fn run_pause(world: &mut World) {
    let (paused, stepping, parked) = {
        let agent = world.resource::<Agent>();
        (agent.paused, agent.stepping, !agent.parked.is_empty())
    };
    let run = !paused || stepping > 0;
    if stepping > 0 {
        world.resource_mut::<Agent>().stepping -= 1;
    }
    let labels: [InternedScheduleLabel; 2] = [Update.intern(), crate::app::RunFixedMainLoop.intern()];
    if run && parked {
        let schedules = core::mem::take(&mut world.resource_mut::<Agent>().parked);
        let mut all = world.resource_mut::<Schedules>();
        for schedule in schedules {
            all.insert(schedule);
        }
    } else if !run && !parked {
        let mut taken = Vec::new();
        {
            let mut all = world.resource_mut::<Schedules>();
            for label in labels {
                if let Some(schedule) = all.remove(label) {
                    taken.push(schedule);
                }
            }
        }
        world.resource_mut::<Agent>().parked = taken;
    }
    let mut time = world.resource_mut::<crate::time::Time<crate::time::Virtual>>();
    if run && time.is_paused() && (paused || stepping > 0 || parked) {
        time.unpause();
    } else if !run && !time.is_paused() {
        time.pause();
    }
}

// ---------------------------------------------------------------------------
// The hierarchy

const INTERNAL: &[&str] = &[
    "IsResource",
    "Observer",
    "SystemIdMarker",
    "RegisteredSystem",
    "Monitor",
    "PointerId",
    "BedEditorOnly",
    "Readback",
    "GamepadSettings",
    "OnSpawn",
    "ObservedBy",
    "ComputedNode",
];

/// Bevy's own bookkeeping: resources, observers, one-shot systems, monitors,
/// pointers. Hidden unless asked for.
fn is_internal(world: &World, target: Entity) -> bool {
    let Ok(entity) = world.get_entity(target) else {
        return true;
    };
    if entity.contains::<crate::ecs::resource::IsResource>()
        || entity.contains::<crate::ecs::observer::Observer>()
        || entity.contains::<crate::ecs::system::SystemIdMarker>()
    {
        return true;
    }
    #[cfg(feature = "bevy_window")]
    if entity.contains::<crate::window::Monitor>() {
        return true;
    }
    #[cfg(feature = "bevy_picking")]
    if entity.contains::<crate::picking::pointer::PointerId>() {
        return true;
    }
    false
}

fn component_name(world: &World, id: crate::ecs::component::ComponentId) -> (String, Option<String>) {
    let Some(info) = world.components().get_info(id) else {
        return (format!("#{}", id.index()), None);
    };
    if let Some(type_id) = info.type_id() {
        let registry = world.resource::<AppTypeRegistry>().read();
        if let Some(registration) = registry.get(type_id) {
            let table = registration.type_info().type_path_table();
            return (table.short_path().to_string(), Some(table.path().to_string()));
        }
    }
    let name = info.name().to_string();
    let short = short_name(&name);
    // Without Bevy's `debug` feature, unreflected types have no name.
    if short.is_empty() || name.starts_with('<') {
        (format!("Component #{}", id.index()), None)
    } else {
        (short, None)
    }
}

/// `a::b::C<d::E>` → `C<E>`.
fn short_name(path: &str) -> String {
    let mut out = String::new();
    let mut segment = String::new();
    for c in path.chars() {
        match c {
            ':' => segment.clear(),
            '<' | '>' | ',' | ' ' | '(' | ')' | '[' | ']' | ';' | '&' => {
                out.push_str(&segment);
                segment.clear();
                out.push(c);
            }
            _ => segment.push(c),
        }
    }
    out.push_str(&segment);
    out
}

fn names_of(world: &mut World, target: Entity) -> Vec<(String, Option<String>)> {
    let ids: Vec<_> = match world.get_entity(target) {
        Ok(entity) => entity.archetype().components().iter().copied().collect(),
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let cached = world.resource::<Agent>().names.get(&id).cloned();
        let name = match cached {
            Some(name) => name,
            None => {
                let name = component_name(world, id);
                world.resource_mut::<Agent>().names.insert(id, name.clone());
                name
            }
        };
        out.push(name);
    }
    out
}

fn icon(names: &[(String, Option<String>)]) -> &'static str {
    let has = |n: &str| names.iter().any(|(short, _)| short == n);
    if has("Camera3d") || has("Camera2d") || has("Camera") {
        "camera"
    } else if has("DirectionalLight") || has("PointLight") || has("SpotLight") || has("RectLight") {
        "light"
    } else if has("Window") {
        "window"
    } else if has("Text") || has("Text2d") {
        "text"
    } else if has("Node") {
        "ui"
    } else if has("Mesh3d") {
        "mesh"
    } else if has("Sprite") || has("Mesh2d") {
        "sprite"
    } else if names.iter().any(|(short, _)| short.ends_with("Player") && short.starts_with("Audio")) {
        "audio"
    } else if names.iter().any(|(short, _)| short.contains("WorldAssetRoot") || short.contains("DynamicWorldRoot") || short.contains("SceneRoot")) {
        "scene"
    } else {
        "entity"
    }
}

fn label(names: &[(String, Option<String>)]) -> String {
    for preferred in [
        "Camera3d", "Camera2d", "DirectionalLight", "PointLight", "SpotLight", "Window",
        "Text", "Text2d", "Node", "Mesh3d", "Sprite", "Mesh2d", "AudioPlayer",
    ] {
        if names.iter().any(|(short, _)| short == preferred) {
            return preferred.to_string();
        }
    }
    names
        .iter()
        .map(|(short, _)| short.as_str())
        .find(|short| {
            !short.starts_with("Component #")
                && !matches!(*short, "Transform" | "GlobalTransform" | "TransformTreeChanged" | "Visibility" | "InheritedVisibility" | "ViewVisibility" | "ChildOf" | "Children")
        })
        .unwrap_or("Entity")
        .to_string()
}

fn send_hierarchy(world: &mut World, force: bool) {
    let started = Instant::now();
    // Each entity's place among its siblings, in one pass over the parents.
    let mut order: HashMap<Entity, usize> = HashMap::new();
    for children in world.query::<&Children>().iter(world) {
        for (i, child) in children.iter().enumerate() {
            order.insert(child, i);
        }
    }
    let mut all: Vec<(Entity, Option<Entity>)> = world
        .query::<(Entity, Option<&ChildOf>)>()
        .iter(world)
        .map(|(e, parent)| (e, parent.map(ChildOf::parent)))
        .collect();
    all.sort_by_key(|(e, _)| e.index());
    let mut rows = Vec::with_capacity(all.len());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (target, parent) in all {
        let Ok(entity) = world.get_entity(target) else {
            continue;
        };
        let archetype = entity.archetype().id();
        // What's the same for every entity with these components, worked out
        // once per archetype rather than once per entity.
        let cached = world.resource::<Agent>().archetype_rows.get(&archetype).cloned();
        let (kind, label_text, internal) = match cached {
            Some(row) => row,
            None => {
                let editor_only = world.get::<BedEditorOnly>(target).is_some();
                let names = names_of(world, target);
                let internal = editor_only
                    || is_internal(world, target)
                    || names.iter().any(|(short, _)| {
                        INTERNAL.contains(&short.as_str()) || short.ends_with("GizmoRenderer")
                    });
                let row = (icon(&names), label(&names), internal);
                world.resource_mut::<Agent>().archetype_rows.insert(archetype, row.clone());
                row
            }
        };
        if internal && world.get::<BedEditorOnly>(target).is_some() {
            continue;
        }
        let name = world.get::<Name>(target).map(|n| n.as_str());
        // Bevy names its gizmo renderers.
        let internal = internal || name.is_some_and(|n| n.ends_with("GizmoRenderer"));
        let shown = name.unwrap_or(label_text.as_str());
        let place = order.get(&target).copied().unwrap_or(0);
        let visible = component_visible(world, target);
        (target.to_bits(), parent.map(Entity::to_bits), shown, kind, internal, place, visible.as_bool(), name.is_some()).hash(&mut hasher);
        rows.push(json!([
            target.to_bits(),
            parent.map_or(Value::Null, |p| json!(p.to_bits())),
            shown,
            kind,
            internal,
            place,
            visible,
            name.is_some(),
        ]));
    }
    let hash = hasher.finish();
    let mut agent = world.resource_mut::<Agent>();
    // At most about 5% of the game's time on this.
    agent.hierarchy_every = (started.elapsed() * 20).clamp(Duration::from_millis(250), Duration::from_secs(10));
    if !force && hash == agent.hierarchy_hash {
        return;
    }
    agent.hierarchy_hash = hash;
    // Written out off the game's thread: a big world's rows take a while.
    let out = agent.link.out.clone();
    std::thread::spawn(move || {
        let message = json!({"t": "hierarchy", "rows": rows});
        let _ = out.send(packet(0, message.to_string().as_bytes()));
    });
    let spent = started.elapsed();
    agent.hierarchy_every = (spent * 20).clamp(Duration::from_millis(250), Duration::from_secs(10));
}

fn component_visible(world: &World, target: Entity) -> Value {
    #[cfg(feature = "bevy_render")]
    {
        use crate::camera::visibility::Visibility;
        return match world.get::<Visibility>(target) {
            Some(Visibility::Hidden) => json!(false),
            Some(_) => json!(true),
            None => Value::Null,
        };
    }
    #[allow(unreachable_code)]
    Value::Null
}

// ---------------------------------------------------------------------------
// The inspector

struct Context<'a> {
    registry: &'a TypeRegistry,
    world: &'a World,
    handles: Vec<crate::asset::UntypedHandle>,
    assets_left: u32,
    /// Values left to send; past it, the rest are elided.
    nodes_left: u32,
}

fn send_inspector(world: &mut World, force: bool) {
    let selected = world.resource::<Agent>().selected.clone();
    let Some(&target) = selected.first() else {
        let mut agent = world.resource_mut::<Agent>();
        if force || agent.inspect_hash != 1 {
            agent.inspect_hash = 1;
            send_json(&agent.link, json!({"t": "inspect", "e": null}));
        }
        return;
    };
    if world.get_entity(target).is_err() {
        let mut agent = world.resource_mut::<Agent>();
        agent.selected.retain(|e| *e != target);
        send_json(&agent.link, json!({"t": "inspect", "e": null}));
        agent.inspect_hash = 1;
        return;
    }
    let names = names_of(world, target);
    let ids: Vec<_> = world
        .entity(target)
        .archetype()
        .components()
        .iter()
        .copied()
        .collect();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut cx = Context {
        registry: &registry,
        world,
        handles: Vec::new(),
        assets_left: 8,
        nodes_left: 4000,
    };
    let mut components = Vec::new();
    for (id, (short, path)) in ids.into_iter().zip(names) {
        let info = world.components().get_info(id);
        let type_id = info.and_then(|i| i.type_id());
        let mut value = Value::Null;
        let mut reflected = false;
        if let Some(type_id) = type_id {
            if let Ok(reflect) = world.get_reflect(target, type_id) {
                reflected = true;
                value = node(reflect.as_partial_reflect(), &mut cx, 0);
            }
        }
        let insertable = path.as_deref().and_then(|p| registry.get_with_type_path(p)).is_some_and(|r| r.data::<ReflectComponent>().is_some());
        components.push(json!({
            "name": short,
            "path": path,
            "reflected": reflected,
            "removable": insertable || info.is_some(),
            "id": id.index(),
            "value": value,
        }));
    }
    components.sort_by_key(|c| order_of(c["name"].as_str().unwrap_or("")));
    let handles = core::mem::take(&mut cx.handles);
    let global = world
        .get::<GlobalTransform>(target)
        .map(|g| json!(g.to_matrix().to_cols_array()));
    let parent = world
        .get::<ChildOf>(target)
        .and_then(|c| world.get::<GlobalTransform>(c.parent()))
        .map(|g| json!(g.to_matrix().to_cols_array()));
    let message = json!({
        "t": "inspect",
        "e": target.to_bits(),
        "components": components,
        "global": global,
        "parent": parent,
    });
    let text = message.to_string();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    let hash = hasher.finish();
    drop(registry);
    let mut agent = world.resource_mut::<Agent>();
    agent.handles = handles;
    if !force && hash == agent.inspect_hash {
        return;
    }
    agent.inspect_hash = hash;
    let _ = agent.link.out.send(packet(0, text.as_bytes()));
}

/// Name and Transform first, as editors show them; the rest as they come.
fn order_of(name: &str) -> u8 {
    match name {
        "Name" => 0,
        "Transform" => 1,
        "GlobalTransform" => 200,
        "TransformTreeChanged" | "InheritedVisibility" | "ViewVisibility" => 201,
        _ => 100,
    }
}

fn node(value: &dyn PartialReflect, cx: &mut Context, depth: u32) -> Value {
    let ty = value.reflect_short_type_path();
    if depth > 12 || cx.nodes_left == 0 {
        return json!({"k": "o", "ty": ty, "v": "…"});
    }
    cx.nodes_left -= 1;
    if let Some(handle) = handle_node(value, cx, depth) {
        return handle;
    }
    // A colour, in whichever space: also as sRGBA, for a colour picker.
    #[cfg(feature = "bevy_color")]
    let srgba = value
        .try_downcast_ref::<crate::color::Color>()
        .map(|c| {
            let c = c.to_srgba();
            [c.red, c.green, c.blue, c.alpha]
        });
    #[cfg(not(feature = "bevy_color"))]
    let srgba: Option<[f32; 4]> = None;
    if let Some(srgba) = srgba {
        let mut out = node_inner(value, cx, depth);
        out["rgba"] = json!(srgba);
        return out;
    }
    node_inner(value, cx, depth)
}

fn node_inner(value: &dyn PartialReflect, cx: &mut Context, depth: u32) -> Value {
    let ty = value.reflect_short_type_path();
    match value.reflect_ref() {
        ReflectRef::Struct(s) => {
            let mut fields = Vec::with_capacity(s.field_len());
            for i in 0..s.field_len() {
                if let (Some(name), Some(field)) = (s.name_at(i), s.field_at(i)) {
                    fields.push(json!([name, node(field, cx, depth + 1)]));
                }
            }
            json!({"k": "st", "ty": ty, "f": fields})
        }
        ReflectRef::TupleStruct(t) => {
            let fields: Vec<Value> = (0..t.field_len())
                .filter_map(|i| t.field(i))
                .map(|f| node(f, cx, depth + 1))
                .collect();
            json!({"k": "tu", "ty": ty, "f": fields})
        }
        ReflectRef::Tuple(t) => {
            let fields: Vec<Value> = (0..t.field_len())
                .filter_map(|i| t.field(i))
                .map(|f| node(f, cx, depth + 1))
                .collect();
            json!({"k": "tu", "ty": ty, "f": fields})
        }
        ReflectRef::List(l) => {
            let items: Vec<Value> = l.iter().take(200).map(|f| node(f, cx, depth + 1)).collect();
            json!({"k": "l", "ty": ty, "f": items, "n": l.len()})
        }
        ReflectRef::Array(a) => {
            let items: Vec<Value> = a.iter().take(200).map(|f| node(f, cx, depth + 1)).collect();
            json!({"k": "l", "ty": ty, "f": items, "n": a.len(), "fixed": true})
        }
        ReflectRef::Set(s) => {
            let items: Vec<Value> = s.iter().take(200).map(|f| node(f, cx, depth + 1)).collect();
            json!({"k": "l", "ty": ty, "f": items, "n": s.len(), "fixed": true})
        }
        ReflectRef::Map(m) => {
            let items: Vec<Value> = m
                .iter()
                .take(200)
                .map(|(k, v)| json!([short_debug(k), node(v, cx, depth + 1)]))
                .collect();
            json!({"k": "m", "ty": ty, "f": items, "n": m.len()})
        }
        ReflectRef::Enum(e) => {
            let variants: Vec<&str> = match e.get_represented_type_info() {
                Some(TypeInfo::Enum(info)) => info.variant_names().to_vec(),
                _ => Vec::new(),
            };
            let mut fields = Vec::new();
            for i in 0..e.field_len() {
                if let Some(field) = e.field_at(i) {
                    let name = e.name_at(i).map_or_else(|| i.to_string(), str::to_string);
                    fields.push(json!([name, node(field, cx, depth + 1)]));
                }
            }
            let shape = match e.variant_type() {
                VariantType::Unit => "unit",
                VariantType::Tuple => "tuple",
                VariantType::Struct => "struct",
            };
            json!({"k": "en", "ty": ty, "v": e.variant_name(), "vs": variants, "f": fields, "shape": shape})
        }
        ReflectRef::Opaque(o) => opaque(o, cx, depth),
        #[allow(unreachable_patterns)]
        _ => json!({"k": "o", "ty": ty, "v": short_debug(value)}),
    }
}

fn opaque(o: &dyn PartialReflect, cx: &mut Context, depth: u32) -> Value {
    let ty = o.reflect_short_type_path();
    macro_rules! number {
        ($($t:ty => $k:literal),*) => {$(
            if let Some(v) = o.try_downcast_ref::<$t>() {
                return json!({"k": $k, "ty": ty, "v": *v});
            }
        )*};
    }
    number!(f32 => "f", f64 => "f", i8 => "i", i16 => "i", i32 => "i", i64 => "i", isize => "i", u8 => "u", u16 => "u", u32 => "u", u64 => "u", usize => "u");
    if let Some(v) = o.try_downcast_ref::<bool>() {
        return json!({"k": "b", "ty": ty, "v": *v});
    }
    if let Some(v) = o.try_downcast_ref::<String>() {
        return json!({"k": "s", "ty": ty, "v": v});
    }
    if let Some(v) = o.try_downcast_ref::<Name>() {
        return json!({"k": "s", "ty": ty, "v": v.as_str()});
    }
    if let Some(v) = o.try_downcast_ref::<std::borrow::Cow<'static, str>>() {
        return json!({"k": "s", "ty": ty, "v": v.as_ref()});
    }
    if let Some(v) = o.try_downcast_ref::<Entity>() {
        return json!({"k": "e", "ty": ty, "v": v.to_bits()});
    }
    if let Some(v) = o.try_downcast_ref::<std::path::PathBuf>() {
        return json!({"k": "s", "ty": ty, "v": v.to_string_lossy()});
    }
    json!({"k": "o", "ty": ty, "v": short_debug(o)})
}

/// An asset handle: its path, and (a few levels down at most) the asset.
fn handle_node(o: &dyn PartialReflect, cx: &mut Context, depth: u32) -> Option<Value> {
    let ty = o.reflect_short_type_path();
    if let Some(info) = o.get_represented_type_info() {
        if let Some(registration) = cx.registry.get(info.type_id()) {
            if let Some(reflect_handle) = registration.data::<crate::asset::ReflectHandle>() {
                if let Some(handle) = o.try_as_reflect().and_then(|r| reflect_handle.downcast_handle_untyped(r.as_any())) {
                    let path = cx
                        .world
                        .get_resource::<crate::asset::AssetServer>()
                        .and_then(|server| server.get_path(handle.id()))
                        .map(|p| p.to_string());
                    let mut out = json!({"k": "h", "ty": ty, "v": path.clone().unwrap_or_else(|| "(made at run time)".to_string())});
                    let asset_type = reflect_handle.asset_type_id();
                    if cx.assets_left > 0 && depth < 4 {
                        if let Some(asset_registration) = cx.registry.get(asset_type) {
                            if let Some(reflect_asset) = asset_registration.data::<crate::asset::ReflectAsset>() {
                                if let Some(asset) = reflect_asset.get(cx.world, handle.id()) {
                                    cx.assets_left -= 1;
                                    let index = cx.handles.len();
                                    cx.handles.push(handle.clone());
                                    let content = node(asset.as_partial_reflect(), cx, depth + 1);
                                    out["asset"] = content;
                                    out["hid"] = json!(index);
                                    out["aty"] = json!(asset_registration.type_info().type_path_table().short_path());
                                }
                            }
                        }
                    }
                    return Some(out);
                }
            }
        }
    }
    None
}

/// `{value:?}`, cut at 160 bytes. Formatting stops there: a big value
/// (vertex data, a long list) costs no more than a small one.
fn short_debug(value: &dyn PartialReflect) -> String {
    struct Capped(String);
    impl core::fmt::Write for Capped {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let room = 160usize.saturating_sub(self.0.len());
            if s.len() <= room {
                self.0.push_str(s);
                return Ok(());
            }
            let mut cut = room.saturating_sub(3);
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            self.0.push_str(&s[..cut]);
            self.0.push('…');
            Err(core::fmt::Error)
        }
    }
    let mut out = Capped(String::new());
    let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{value:?}"));
    out.0
}

// ---------------------------------------------------------------------------
// Edits

fn set(world: &mut World, edit: &Value) -> Result<(), String> {
    let target = entity(field(edit, "e")?)?;
    let type_path = text(edit, "c")?;
    let path = edit.get("p").and_then(Value::as_str).unwrap_or("");
    let value = field(edit, "v")?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registration(&registry, type_path)?;
    let type_id = registration.type_id();
    // Mutate in place when the component allows it…
    if let Ok(mut component) = world.get_reflect_mut(target, type_id) {
        let root = component.as_partial_reflect_mut();
        let field = if path.is_empty() {
            root
        } else {
            crate::reflect::ReflectPath::reflect_element_mut(path, root).map_err(|e| e.to_string())?
        };
        return assign(field, value, &registry);
    }
    // …else (an immutable component) replace it with an edited copy.
    let reflect_component = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| format!("{type_path} can't be edited (no ReflectComponent)"))?;
    let current = world
        .get_reflect(target, type_id)
        .map_err(|e| e.to_string())?;
    let mut copy = current.reflect_clone().map_err(|e| e.to_string())?;
    {
        let root = copy.as_partial_reflect_mut();
        let field = if path.is_empty() {
            root
        } else {
            crate::reflect::ReflectPath::reflect_element_mut(path, root).map_err(|e| e.to_string())?
        };
        assign(field, value, &registry)?;
    }
    let mut entity = world.entity_mut(target);
    reflect_component.insert(&mut entity, copy.as_partial_reflect(), &registry);
    Ok(())
}

fn set_asset(world: &mut World, edit: &Value) -> Result<(), String> {
    let index = field(edit, "hid")?.as_u64().ok_or("bad handle")? as usize;
    let path = edit.get("p").and_then(Value::as_str).unwrap_or("");
    let value = field(edit, "v")?;
    let handle = world
        .resource::<Agent>()
        .handles
        .get(index)
        .cloned()
        .ok_or("the asset isn't shown anymore")?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry
        .get(handle.type_id())
        .ok_or("the asset type isn't registered")?;
    let reflect_asset = registration
        .data::<crate::asset::ReflectAsset>()
        .ok_or("the asset type isn't reflected")?;
    let asset = reflect_asset
        .get_mut(world, handle.id())
        .ok_or("the asset is gone")?;
    let root = asset.as_partial_reflect_mut();
    let field = if path.is_empty() {
        root
    } else {
        crate::reflect::ReflectPath::reflect_element_mut(path, root).map_err(|e| e.to_string())?
    };
    assign(field, value, &registry)
}

fn set_resource(world: &mut World, edit: &Value) -> Result<(), String> {
    let type_path = text(edit, "c")?;
    let path = edit.get("p").and_then(Value::as_str).unwrap_or("");
    let value = field(edit, "v")?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registration(&registry, type_path)?;
    let entity = resource_entity(world, registration.type_id()).ok_or("no such resource")?;
    let mut resource = world
        .get_reflect_mut(entity, registration.type_id())
        .map_err(|e| e.to_string())?;
    let root = resource.as_partial_reflect_mut();
    let field = if path.is_empty() {
        root
    } else {
        crate::reflect::ReflectPath::reflect_element_mut(path, root).map_err(|e| e.to_string())?
    };
    assign(field, value, &registry)
}

/// A type by its path, or its short name when that's unambiguous.
fn registration<'a>(registry: &'a TypeRegistry, path: &str) -> Result<&'a TypeRegistration, String> {
    registry
        .get_with_type_path(path)
        .or_else(|| registry.get_with_short_type_path(path))
        .ok_or_else(|| format!("{path} isn't registered (or its short name is ambiguous)"))
}

fn resource_entity(world: &World, type_id: TypeId) -> Option<Entity> {
    let component = world.components().get_valid_id(type_id)?;
    world.resource_entities().get(component)
}

/// Sets `target` from JSON: numbers, booleans, text, entities and enum
/// variants directly, anything else through its reflected deserializer.
fn assign(target: &mut dyn PartialReflect, value: &Value, registry: &TypeRegistry) -> Result<(), String> {
    macro_rules! number {
        ($($t:ty),*) => {$(
            if let Some(slot) = target.try_downcast_mut::<$t>() {
                let n = value.as_f64().ok_or("expected a number")?;
                *slot = n as $t;
                return Ok(());
            }
        )*};
    }
    number!(f32, f64, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
    if let Some(slot) = target.try_downcast_mut::<bool>() {
        *slot = value.as_bool().ok_or("expected true or false")?;
        return Ok(());
    }
    if let Some(slot) = target.try_downcast_mut::<String>() {
        *slot = value.as_str().ok_or("expected text")?.to_string();
        return Ok(());
    }
    if let Some(slot) = target.try_downcast_mut::<Name>() {
        *slot = Name::new(value.as_str().ok_or("expected text")?.to_string());
        return Ok(());
    }
    if let Some(slot) = target.try_downcast_mut::<Entity>() {
        *slot = entity(value)?;
        return Ok(());
    }
    #[cfg(feature = "bevy_color")]
    if let Some(rgba) = value.get("$srgba").and_then(Value::as_array) {
        let slot = target
            .try_downcast_mut::<crate::color::Color>()
            .ok_or("not a colour")?;
        let c = |i: usize| rgba.get(i).and_then(Value::as_f64).unwrap_or(1.0) as f32;
        *slot = crate::color::Color::srgba(c(0), c(1), c(2), c(3));
        return Ok(());
    }
    if let Some(variant) = value.get("$variant").and_then(Value::as_str) {
        let dynamic = variant_with_defaults(target, variant, registry)?;
        return target.try_apply(&dynamic).map_err(|e| e.to_string());
    }
    let type_id = target
        .get_represented_type_info()
        .ok_or("the field's type is unknown")?
        .type_id();
    let registration = registry.get(type_id).ok_or("the field's type isn't registered")?;
    let deserializer = TypedReflectDeserializer::new(registration, registry);
    let parsed = deserializer
        .deserialize(value.clone())
        .map_err(|e| e.to_string())?;
    target.try_apply(parsed.as_ref()).map_err(|e| e.to_string())
}

fn default_of(type_id: TypeId, registry: &TypeRegistry) -> Option<Box<dyn PartialReflect>> {
    let registration = registry.get(type_id)?;
    if let Some(default) = registration.data::<ReflectDefault>() {
        return Some(default.default().into_partial_reflect());
    }
    // Structs without Default: their fields' defaults.
    match registration.type_info() {
        TypeInfo::Struct(info) => {
            let mut dynamic = DynamicStruct::default();
            for field in info.iter() {
                dynamic.insert_boxed(field.name(), default_of(field.type_id(), registry)?);
            }
            dynamic.set_represented_type(Some(registration.type_info()));
            Some(Box::new(dynamic))
        }
        TypeInfo::Enum(info) => {
            let first = info.variant_at(0)?;
            let variant = variant_value(first, registry)?;
            let mut dynamic = DynamicEnum::new(first.name(), variant);
            dynamic.set_represented_type(Some(registration.type_info()));
            Some(Box::new(dynamic))
        }
        _ => None,
    }
}

fn variant_value(info: &VariantInfo, registry: &TypeRegistry) -> Option<DynamicVariant> {
    Some(match info {
        VariantInfo::Unit(_) => DynamicVariant::Unit,
        VariantInfo::Tuple(tuple) => {
            let mut dynamic = DynamicTuple::default();
            for field in tuple.iter() {
                dynamic.insert_boxed(default_of(field.type_id(), registry)?);
            }
            DynamicVariant::Tuple(dynamic)
        }
        VariantInfo::Struct(fields) => {
            let mut dynamic = DynamicStruct::default();
            for field in fields.iter() {
                dynamic.insert_boxed(field.name(), default_of(field.type_id(), registry)?);
            }
            DynamicVariant::Struct(dynamic)
        }
    })
}

fn variant_with_defaults(target: &dyn PartialReflect, variant: &str, registry: &TypeRegistry) -> Result<DynamicEnum, String> {
    let Some(TypeInfo::Enum(info)) = target.get_represented_type_info() else {
        return Err("not an enum".into());
    };
    let variant_info = info.variant(variant).ok_or_else(|| format!("no variant {variant}"))?;
    let value = variant_value(variant_info, registry)
        .ok_or_else(|| format!("{variant}'s fields have no defaults"))?;
    Ok(DynamicEnum::new(variant.to_string(), value))
}

fn insert_default(world: &mut World, target: Entity, type_path: &str) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registration(&registry, type_path)?;
    let reflect_component = registration
        .data::<ReflectComponent>()
        .ok_or("not a reflected component")?;
    let value: Box<dyn PartialReflect> =
        if let Some(from_world) = registration.data::<crate::ecs::reflect::ReflectFromWorld>() {
            from_world.from_world(world).into_partial_reflect()
        } else {
            default_of(registration.type_id(), &registry)
                .ok_or_else(|| format!("{type_path} has no default to insert"))?
        };
    let mut entity = world.get_entity_mut(target).map_err(|e| e.to_string())?;
    reflect_component.insert(&mut entity, value.as_ref(), &registry);
    Ok(())
}

fn remove_component(world: &mut World, target: Entity, type_path: &str) -> Result<(), String> {
    let mut id = None;
    {
        let registry = world.resource::<AppTypeRegistry>().read();
        if let Ok(registration) = registration(&registry, type_path) {
            id = world.components().get_valid_id(registration.type_id());
        }
    }
    if id.is_none() {
        if let Some(index) = type_path.strip_prefix('#').and_then(|i| i.parse::<usize>().ok()) {
            id = Some(crate::ecs::component::ComponentId::new(index));
        }
    }
    let id = id.ok_or_else(|| format!("no component {type_path}"))?;
    world
        .get_entity_mut(target)
        .map_err(|e| e.to_string())?
        .remove_by_id(id);
    Ok(())
}

/// Copies an entity's reflected components (and its children, recursively).
fn duplicate(world: &mut World, source: Entity, parent: Option<Entity>) -> Result<Entity, String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let ids: Vec<_> = world
        .get_entity(source)
        .map_err(|e| e.to_string())?
        .archetype()
        .components()
        .iter()
        .copied()
        .collect();
    let mut values = Vec::new();
    for id in ids {
        let Some(type_id) = world.components().get_info(id).and_then(|i| i.type_id()) else {
            continue;
        };
        if type_id == TypeId::of::<ChildOf>() || type_id == TypeId::of::<Children>() {
            continue;
        }
        let Some(registration) = registry.get(type_id) else {
            continue;
        };
        let Some(reflect_component) = registration.data::<ReflectComponent>() else {
            continue;
        };
        let Ok(value) = world.get_reflect(source, type_id) else {
            continue;
        };
        if let Ok(copy) = value.reflect_clone() {
            values.push((reflect_component.clone(), copy));
        }
    }
    let copy = world.spawn_empty().id();
    {
        let mut entity = world.entity_mut(copy);
        for (reflect_component, value) in &values {
            reflect_component.insert(&mut entity, value.as_partial_reflect(), &registry);
        }
    }
    let parent = parent.or_else(|| world.get::<ChildOf>(source).map(ChildOf::parent));
    if let Some(parent) = parent {
        world.entity_mut(copy).insert(ChildOf(parent));
    }
    if let Some(name) = world.get::<Name>(source).map(|n| n.as_str().to_string()) {
        world.entity_mut(copy).insert(Name::new(name));
    }
    let children: Vec<Entity> = world
        .get::<Children>(source)
        .map(|c| c.iter().collect())
        .unwrap_or_default();
    drop(registry);
    for child in children {
        duplicate(world, child, Some(copy))?;
    }
    Ok(copy)
}

fn types(world: &World) -> Value {
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut out = Vec::new();
    for registration in registry.iter() {
        if registration.data::<ReflectComponent>().is_none() {
            continue;
        }
        let path = registration.type_info().type_path_table().path();
        if registration.data::<crate::ecs::reflect::ReflectResource>().is_some() {
            continue;
        }
        let insertable = registration.data::<ReflectDefault>().is_some()
            || registration.data::<crate::ecs::reflect::ReflectFromWorld>().is_some()
            || default_of(registration.type_id(), &registry).is_some();
        out.push(json!({
            "path": path,
            "name": registration.type_info().type_path_table().short_path(),
            "module": registration.type_info().type_path_table().module_path(),
            "insertable": insertable,
        }));
    }
    json!(out)
}

fn resources(world: &World) -> Value {
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut out = Vec::new();
    for registration in registry.iter() {
        if registration.data::<crate::ecs::reflect::ReflectResource>().is_none() {
            continue;
        }
        if resource_entity(world, registration.type_id()).is_none() {
            continue;
        }
        out.push(json!({
            "path": registration.type_info().type_path_table().path(),
            "name": registration.type_info().type_path_table().short_path(),
            "module": registration.type_info().type_path_table().module_path(),
        }));
    }
    json!(out)
}

fn resource_node(world: &World, type_path: &str) -> Result<Value, String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registration(&registry, type_path)?;
    let entity = resource_entity(world, registration.type_id()).ok_or("no such resource")?;
    let value = world
        .get_reflect(entity, registration.type_id())
        .map_err(|e| e.to_string())?;
    let mut cx = Context {
        registry: &registry,
        world,
        handles: Vec::new(),
        assets_left: 0,
        nodes_left: 4000,
    };
    Ok(node(value.as_partial_reflect(), &mut cx, 0))
}

// ---------------------------------------------------------------------------
// Scenes and assets

fn save_scene(world: &mut World, message: &Value) -> Result<Value, String> {
    #[cfg(feature = "bevy_world_serialization")]
    {
        use crate::world_serialization::DynamicWorldBuilder;
        let path = std::path::PathBuf::from(text(message, "path")?);
        let roots = entities(message);
        // Everything under the roots.
        let mut all = Vec::new();
        let mut stack = roots.clone();
        while let Some(e) = stack.pop() {
            all.push(e);
            if let Some(children) = world.get::<Children>(e) {
                stack.extend(children.iter());
            }
        }
        let registry = world.resource::<AppTypeRegistry>().clone();
        let mut dynamic = DynamicWorldBuilder::from_world(world, &registry.read())
            .deny_component::<GlobalTransform>()
            .extract_entities(all.into_iter())
            .build();
        // Roots lose their parent outside the scene.
        let root_set: HashSet<Entity> = roots.iter().copied().collect();
        let registry = registry.read();
        let mut dropped = Vec::new();
        for entity in &mut dynamic.entities {
            if root_set.contains(&entity.entity) {
                entity
                    .components
                    .retain(|c| c.get_represented_type_info().map(|i| i.type_id()) != Some(TypeId::of::<ChildOf>()));
            }
            // Keep only what serializes.
            entity.components.retain(|component| {
                // Handles go by path; ones to assets made at run time can't.
                let processor = crate::asset::HandleSerializeProcessor {
                    ephemeral_handle_behavior: crate::asset::EphemeralHandleBehavior::Error,
                };
                let probe = crate::reflect::serde::TypedReflectSerializer::with_processor(
                    component.as_partial_reflect(),
                    &registry,
                    &processor,
                );
                let ok = serde_json::to_value(&probe).is_ok();
                if !ok {
                    dropped.push(component.reflect_short_type_path().to_string());
                }
                ok
            });
        }
        let text = dynamic.serialize(&registry).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        dropped.sort();
        dropped.dedup();
        return Ok(json!({"dropped": dropped}));
    }
    #[allow(unreachable_code)]
    Err("this game's Bevy has no scene support (the `scene` feature)".into())
}

fn load_asset(world: &mut World, message: &Value, _scene: bool) -> Result<Value, String> {
    let path = text(message, "path")?.to_string();
    let translation = vec3(message.get("translation")).unwrap_or(Vec3::ZERO);
    let parent = message.get("parent").and_then(|p| entity(p).ok());
    let lower = path.to_ascii_lowercase();
    let server = world
        .get_resource::<crate::asset::AssetServer>()
        .ok_or("no AssetServer")?
        .clone();
    let name = std::path::Path::new(&path)
        .file_name()
        .map_or_else(|| path.clone(), |n| n.to_string_lossy().to_string());
    let mut spawned = world.spawn((Name::new(name), Transform::from_translation(translation)));
    #[cfg(feature = "bevy_render")]
    spawned.insert(crate::camera::visibility::Visibility::default());
    if let Some(parent) = parent {
        spawned.insert(ChildOf(parent));
    }
    let id = spawned.id();
    #[cfg(feature = "bevy_world_serialization")]
    if lower.ends_with(".scn.ron") || lower.ends_with(".scn") {
        world
            .entity_mut(id)
            .insert(crate::world_serialization::DynamicWorldRoot(server.load(path)));
        send_hierarchy(world, true);
        return Ok(json!(id.to_bits()));
    }
    #[cfg(all(feature = "bevy_gltf", feature = "bevy_world_serialization"))]
    if lower.ends_with(".glb") || lower.ends_with(".gltf") {
        let scene = crate::gltf::GltfAssetLabel::Scene(0).from_asset(path);
        world
            .entity_mut(id)
            .insert(crate::world_serialization::WorldAssetRoot(server.load(scene)));
        send_hierarchy(world, true);
        return Ok(json!(id.to_bits()));
    }
    #[cfg(feature = "bevy_sprite")]
    if [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tga", ".ktx2", ".dds"].iter().any(|e| lower.ends_with(e)) {
        world
            .entity_mut(id)
            .insert(crate::sprite::Sprite::from_image(server.load(path)));
        send_hierarchy(world, true);
        return Ok(json!(id.to_bits()));
    }
    #[cfg(feature = "bevy_audio")]
    if [".ogg", ".wav", ".mp3", ".flac"].iter().any(|e| lower.ends_with(e)) {
        world
            .entity_mut(id)
            .insert(crate::audio::AudioPlayer::<crate::audio::AudioSource>(server.load(path)));
        send_hierarchy(world, true);
        return Ok(json!(id.to_bits()));
    }
    world.entity_mut(id).despawn();
    Err(format!("bEd doesn't know how to place {path}"))
}

// ---------------------------------------------------------------------------
// Bounds and picking

fn bounds(world: &World, target: Entity) -> Option<(Vec3, f32)> {
    let global = world.get::<GlobalTransform>(target)?;
    #[cfg(feature = "bevy_render")]
    if let Some(aabb) = world.get::<crate::camera::primitives::Aabb>(target) {
        let center = global.transform_point(Vec3::from(aabb.center));
        let (scale, _, _) = global.to_scale_rotation_translation();
        let radius = (Vec3::from(aabb.half_extents) * scale.abs()).length();
        return Some((center, radius.max(0.1)));
    }
    // A group: the children's bounds together.
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    let mut stack: Vec<Entity> = world.get::<Children>(target).map(|c| c.iter().collect()).unwrap_or_default();
    let mut any = false;
    while let Some(e) = stack.pop() {
        #[cfg(feature = "bevy_render")]
        if let (Some(aabb), Some(g)) = (world.get::<crate::camera::primitives::Aabb>(e), world.get::<GlobalTransform>(e)) {
            let c = g.transform_point(Vec3::from(aabb.center));
            let (scale, _, _) = g.to_scale_rotation_translation();
            let r = (Vec3::from(aabb.half_extents) * scale.abs()).length();
            min = min.min(c - Vec3::splat(r));
            max = max.max(c + Vec3::splat(r));
            any = true;
        }
        if let Some(children) = world.get::<Children>(e) {
            stack.extend(children.iter());
        }
    }
    if any {
        return Some(((min + max) / 2.0, ((max - min).length() / 2.0).max(0.1)));
    }
    Some((global.translation(), 1.0))
}

#[cfg(feature = "bevy_render")]
fn pick(world: &mut World, cursor: Vec2) -> Option<Entity> {
    use crate::camera::{Camera, primitives::Aabb, visibility::InheritedVisibility};
    let camera = world.resource::<Agent>().views[VIEW_SCENE as usize].camera?;
    let (cam, cam_transform) = (world.get::<Camera>(camera)?, world.get::<GlobalTransform>(camera)?);
    let ray = cam.viewport_to_world(cam_transform, cursor).ok()?;
    let origin = ray.origin;
    let direction = Vec3::from(ray.direction);
    let mut best: Option<(f32, Entity)> = None;
    let mut consider = |t: f32, e: Entity| {
        if t >= 0.0 && best.is_none_or(|(b, _)| t < b) {
            best = Some((t, e));
        }
    };
    let mut query = world.query_filtered::<(Entity, &GlobalTransform, Option<&Aabb>, Option<&InheritedVisibility>), Without<BedEditorOnly>>();
    let parents: HashSet<Entity> = world
        .query::<(Entity, &Children)>()
        .iter(world)
        .map(|(e, _)| e)
        .collect();
    for (e, global, aabb, visibility) in query.iter(world) {
        if visibility.is_some_and(|v| !v.get()) {
            continue;
        }
        match aabb {
            Some(aabb) => {
                let inverse = global.affine().inverse();
                let o = inverse.transform_point3(origin);
                let d = inverse.transform_vector3(direction);
                if let Some(t) = slab(o, d, Vec3::from(aabb.center), Vec3::from(aabb.half_extents)) {
                    consider(t, e);
                }
            }
            None => {
                // Lights, cameras and empties: a small sphere at their origin.
                if parents.contains(&e) {
                    continue;
                }
                let center = global.translation();
                let to = center - origin;
                let along = to.dot(direction);
                let distance = (to - direction * along).length();
                if along > 0.0 && distance < 0.25 + along * 0.01 {
                    consider(along, e);
                }
            }
        }
    }
    best.map(|(_, e)| e)
}

fn slab(origin: Vec3, direction: Vec3, center: Vec3, half: Vec3) -> Option<f32> {
    let min = center - half;
    let max = center + half;
    let inv = Vec3::ONE / direction;
    let t1 = (min - origin) * inv;
    let t2 = (max - origin) * inv;
    let near = t1.min(t2).max_element();
    let far = t1.max(t2).min_element();
    (far >= near.max(0.0)).then_some(near.max(0.0))
}

// ---------------------------------------------------------------------------
// Views: the editor camera, the game's cameras, and frames

#[cfg(feature = "bevy_render")]
fn target_image(world: &mut World, width: u32, height: u32) -> crate::asset::Handle<crate::image::Image> {
    use crate::render::render_resource::{TextureFormat, TextureUsages};
    let mut image = crate::image::Image::new_target_texture(width, height, TextureFormat::Rgba8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    world.resource_mut::<crate::asset::Assets<crate::image::Image>>().add(image)
}

#[cfg(feature = "bevy_render")]
fn sync_views(world: &mut World) {
    use crate::camera::{Camera, ImageRenderTarget, RenderTarget};
    use crate::render::gpu_readback::Readback;

    for index in 0..2usize {
        let (width, height, active, image, camera, readback) = {
            let v = &world.resource::<Agent>().views[index];
            (v.width, v.height, v.active, v.image.clone(), v.camera, v.readback)
        };
        let wanted = active && width > 0 && height > 0;
        // Resize: a new image, and a new readback on it.
        let size_changed = image.as_ref().is_some_and(|handle| {
            world
                .resource::<crate::asset::Assets<crate::image::Image>>()
                .get(handle)
                .is_none_or(|i| i.width() != width || i.height() != height)
        });
        if (!wanted || size_changed) && readback.is_some() {
            if let Some(readback) = readback {
                if let Ok(e) = world.get_entity_mut(readback) {
                    e.despawn();
                }
            }
            world.resource_mut::<Agent>().views[index].readback = None;
        }
        if !wanted {
            if index == VIEW_SCENE as usize {
                if let Some(camera) = camera {
                    if let Some(mut c) = world.get_mut::<Camera>(camera) {
                        c.is_active = false;
                    }
                }
            } else {
                restore_game_cameras(world);
            }
            continue;
        }
        let image = if image.is_none() || size_changed {
            let handle = target_image(world, width, height);
            world.resource_mut::<Agent>().views[index].image = Some(handle.clone());
            handle
        } else {
            image.unwrap()
        };
        // The Game view at the window's scale, so UI (Bevy's, egui's) lays
        // out and draws at one size.
        let scale_factor = if index == VIEW_GAME as usize { window_scale(world) } else { 1.0 };
        let target = RenderTarget::Image(ImageRenderTarget {
            handle: image.clone(),
            scale_factor,
        });
        if index == VIEW_SCENE as usize {
            // Only once the game's own cameras have settled: plugins such
            // as bevy_egui give their UI to the first camera they see.
            if camera.is_none() && world.resource::<Agent>().age < 10 {
                continue;
            }
            editor_camera(world, camera, target);
        } else {
            retarget_game_cameras(world, &target, width, height);
        }
        if world.resource::<Agent>().views[index].readback.is_none() {
            let view = index as u8;
            let readback = world
                .spawn((BedEditorOnly, Readback::texture(image)))
                .observe(move |event: On<crate::render::gpu_readback::ReadbackComplete>, agent: Res<Agent>, matrices: Option<Res<SceneMatrices>>| {
                    let matrices = match (view, matrices) {
                        (VIEW_SCENE, Some(m)) => m.0,
                        _ => [0.0; 32],
                    };
                    frame(&agent, view, width, height, matrices, &event.data);
                })
                .id();
            world.resource_mut::<Agent>().views[index].readback = Some(readback);
        }
    }
}

/// The primary window's scale factor (1 without one).
fn window_scale(world: &mut World) -> f32 {
    #[cfg(feature = "bevy_window")]
    {
        let mut windows = world.query_filtered::<&crate::window::Window, With<crate::window::PrimaryWindow>>();
        if let Some(window) = windows.iter(world).next() {
            return window.resolution.scale_factor();
        }
    }
    1.0
}

#[cfg(feature = "bevy_render")]
fn frame(agent: &Agent, view: u8, width: u32, height: u32, matrices: [f32; 32], data: &[u8]) {
    let row = width as usize * 4;
    let padded = row.div_ceil(256) * 256;
    if data.len() < padded * (height as usize - 1) + row {
        return;
    }
    let mut out = Vec::with_capacity(row * height as usize + 4 + 1 + 9 + 128);
    let payload_len = 1 + 4 + 4 + 128 + row * height as usize;
    out.extend_from_slice(&((payload_len + 1) as u32).to_le_bytes());
    out.push(1);
    out.push(view);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    for value in matrices {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for y in 0..height as usize {
        out.extend_from_slice(&data[y * padded..y * padded + row]);
    }
    *agent.link.frames[view as usize].lock().unwrap() = Some(out);
}

/// The camera matrices of the Scene view's last frame, for bEd's gizmos.
#[cfg(feature = "bevy_render")]
#[derive(Resource, Default)]
struct SceneMatrices([f32; 32]);

#[cfg(feature = "bevy_render")]
fn editor_camera(world: &mut World, camera: Option<Entity>, target: crate::camera::RenderTarget) {
    use crate::camera::{Camera, Camera2d, Camera3d, OrthographicProjection, PerspectiveProjection, Projection, visibility::RenderLayers};
    let settings = world.resource::<Agent>().camera;
    // 2D games get a 2D camera (sprites only draw in those), 3D ones a 3D one.
    let two_d = settings.orthographic;
    let projection = if two_d {
        Projection::Orthographic(OrthographicProjection {
            scale: settings.scale.max(0.000_01),
            ..OrthographicProjection::default_2d()
        })
    } else {
        Projection::Perspective(PerspectiveProjection {
            fov: settings.fov,
            near: 0.05,
            ..Default::default()
        })
    };
    let transform = Transform {
        translation: settings.translation,
        rotation: settings.rotation,
        scale: Vec3::ONE,
    };
    let existing = camera.filter(|c| {
        world.get_entity(*c).is_ok() && world.get::<Camera2d>(*c).is_some() == two_d
    });
    if existing.is_none() {
        if let Some(old) = camera {
            if let Ok(entity) = world.get_entity_mut(old) {
                entity.despawn();
            }
        }
    }
    let camera = match existing {
        Some(camera) => {
            world.entity_mut(camera).insert((target, transform, projection));
            camera
        }
        None => {
            let base = (
                BedEditorOnly,
                Name::new("bEd editor camera"),
                Camera {
                    order: 1000,
                    ..Default::default()
                },
                RenderLayers::from_layers(&[0, EDITOR_LAYER]),
                transform,
                projection,
                target,
            );
            let id = if two_d {
                world.spawn((base, Camera2d)).id()
            } else {
                world.spawn((base, Camera3d::default())).id()
            };
            world.resource_mut::<Agent>().views[VIEW_SCENE as usize].camera = Some(id);
            id
        }
    };
    if let Some(mut c) = world.get_mut::<Camera>(camera) {
        c.is_active = true;
    }
    // Matrices for the frame to carry.
    let world_from_view = Mat4::from_rotation_translation(settings.rotation, settings.translation);
    let clip_from_view = world
        .get::<Camera>(camera)
        .map(|c| c.clip_from_view())
        .unwrap_or(Mat4::IDENTITY);
    let mut m = [0f32; 32];
    m[..16].copy_from_slice(&world_from_view.to_cols_array());
    m[16..].copy_from_slice(&clip_from_view.to_cols_array());
    world.insert_resource(SceneMatrices(m));
}

#[cfg(feature = "bevy_render")]
fn retarget_game_cameras(world: &mut World, target: &crate::camera::RenderTarget, width: u32, height: u32) {
    use crate::camera::{Camera, RenderTarget};
    use crate::window::{PrimaryWindow, Window, WindowRef};
    let primary = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(world)
        .next();
    // The hidden window takes the view's size, so the game's layout matches.
    if let Some(primary) = primary {
        if let Some(mut window) = world.get_mut::<Window>(primary) {
            if window.resolution.physical_width() != width || window.resolution.physical_height() != height {
                window.resolution.set_physical_resolution(width, height);
            }
        }
    }
    let mut cameras = world.query_filtered::<(Entity, &RenderTarget, Option<&BedRetargeted>), (With<Camera>, Without<BedEditorOnly>)>();
    let mut changes = Vec::new();
    let same_image = |a: &RenderTarget| match (a, target) {
        (RenderTarget::Image(a), RenderTarget::Image(b)) => a.handle.id() == b.handle.id() && a.scale_factor == b.scale_factor,
        _ => false,
    };
    for (entity, current, retargeted) in cameras.iter(world) {
        let to_window = match current {
            RenderTarget::Window(WindowRef::Primary) => true,
            RenderTarget::Window(WindowRef::Entity(e)) => Some(*e) == primary,
            _ => false,
        };
        if to_window {
            changes.push((entity, Some(current.clone())));
        } else if retargeted.is_some() && !same_image(current) {
            // Moved off the image by the game, or onto an old one (the
            // view was resized): onto this one.
            changes.push((entity, None));
        }
    }
    for (entity, original) in changes {
        let mut e = world.entity_mut(entity);
        if let Some(original) = original {
            e.insert(BedRetargeted(original));
        }
        e.insert(target.clone());
    }
    // The game's UI: Bevy puts it on the highest-ordered camera rendering to
    // the window; that's now this one, unless the game named its own.
    #[cfg(feature = "bevy_ui")]
    {
        use crate::ui::IsDefaultUiCamera;
        let named = world
            .query_filtered::<(), (With<IsDefaultUiCamera>, Without<BedUiDefault>)>()
            .iter(world)
            .next()
            .is_some();
        let best = world
            .query_filtered::<(Entity, &Camera), With<BedRetargeted>>()
            .iter(world)
            .max_by_key(|(e, c)| (c.order, *e))
            .map(|(e, _)| e);
        let ours: Vec<Entity> = world.query_filtered::<Entity, With<BedUiDefault>>().iter(world).collect();
        for entity in ours {
            if named || Some(entity) != best {
                world.entity_mut(entity).remove::<(IsDefaultUiCamera, BedUiDefault)>();
            }
        }
        if let (false, Some(best)) = (named, best) {
            if world.get::<BedUiDefault>(best).is_none() {
                world.entity_mut(best).insert((IsDefaultUiCamera, BedUiDefault));
            }
        }
    }
}

/// The mouse pointer on the Game view's image rather than the hidden window,
/// so the game's UI (picked against its camera's target) sees it.
#[cfg(all(feature = "bevy_render", feature = "bevy_picking", feature = "bevy_window"))]
fn point_at_game_view(
    mut pointers: Query<&mut crate::picking::pointer::PointerLocation>,
    cameras: Query<&crate::camera::RenderTarget, With<BedRetargeted>>,
    primary: Query<Entity, With<crate::window::PrimaryWindow>>,
) {
    use crate::camera::NormalizedRenderTarget;
    use crate::ecs::entity::ContainsEntity;
    let Ok(primary) = primary.single() else {
        return;
    };
    let Some(image) = cameras.iter().find_map(|t| t.normalize(Some(primary))) else {
        return;
    };
    for mut pointer in &mut pointers {
        let on_window = pointer.location.as_ref().is_some_and(|l| match &l.target {
            NormalizedRenderTarget::Window(w) => w.entity() == primary,
            _ => false,
        });
        if on_window {
            if let Some(location) = pointer.location.as_mut() {
                location.target = image.clone();
            }
        }
    }
}

#[cfg(feature = "bevy_render")]
fn restore_game_cameras(world: &mut World) {
    #[cfg(feature = "bevy_ui")]
    {
        let ours: Vec<Entity> = world.query_filtered::<Entity, With<BedUiDefault>>().iter(world).collect();
        for entity in ours {
            world.entity_mut(entity).remove::<(crate::ui::IsDefaultUiCamera, BedUiDefault)>();
        }
    }
    let mut cameras = world.query::<(Entity, &BedRetargeted)>();
    let restore: Vec<(Entity, crate::camera::RenderTarget)> = cameras
        .iter(world)
        .map(|(e, r)| (e, r.0.clone()))
        .collect();
    for (entity, original) in restore {
        world.entity_mut(entity).insert(original).remove::<BedRetargeted>();
    }
}

// ---------------------------------------------------------------------------
// Gizmos: the grid and the selection, seen by the editor camera only

#[cfg(feature = "bevy_gizmos")]
fn draw_gizmos(
    agent: Res<Agent>,
    mut gizmos: crate::gizmos::gizmos::Gizmos<BedGizmos>,
    transforms: Query<&GlobalTransform>,
    #[cfg(feature = "bevy_render")] aabbs: Query<&crate::camera::primitives::Aabb>,
    children: Query<&Children>,
) {
    use crate::color::Color;
    if !agent.views[VIEW_SCENE as usize].active || !agent.gizmos {
        return;
    }
    if agent.grid && agent.camera.orthographic {
        // 2D: a grid in the XY plane, its step following the zoom.
        let camera = agent.camera.translation;
        let mut step = 10.0f32;
        while step / agent.camera.scale.max(1e-6) < 24.0 {
            step *= 10.0;
        }
        while step / agent.camera.scale.max(1e-6) > 240.0 {
            step /= 10.0;
        }
        let center = Vec3::new((camera.x / step).round() * step, (camera.y / step).round() * step, 0.0);
        gizmos.grid(crate::math::Isometry3d::from_translation(center), crate::math::UVec2::splat(120), Vec2::splat(step), Color::srgba(1.0, 1.0, 1.0, 0.06));
        gizmos.line(Vec3::new(-1e5, 0.0, 0.0), Vec3::new(1e5, 0.0, 0.0), Color::srgba(0.9, 0.3, 0.3, 0.5));
        gizmos.line(Vec3::new(0.0, -1e5, 0.0), Vec3::new(0.0, 1e5, 0.0), Color::srgba(0.4, 0.8, 0.3, 0.5));
    } else if agent.grid {
        let camera = agent.camera.translation;
        let step = if camera.y.abs() > 40.0 { 10.0 } else { 1.0 };
        let center = Vec3::new((camera.x / step).round() * step, 0.0, (camera.z / step).round() * step);
        let isometry = crate::math::Isometry3d::new(center, Quat::from_rotation_x(core::f32::consts::FRAC_PI_2));
        gizmos.grid(isometry, crate::math::UVec2::splat(80), Vec2::splat(step), Color::srgba(1.0, 1.0, 1.0, 0.06));
        gizmos.line(Vec3::new(-1000.0, 0.0, 0.0), Vec3::new(1000.0, 0.0, 0.0), Color::srgba(0.9, 0.3, 0.3, 0.5));
        gizmos.line(Vec3::new(0.0, 0.0, -1000.0), Vec3::new(0.0, 0.0, 1000.0), Color::srgba(0.3, 0.5, 0.95, 0.5));
    }
    let orange = Color::srgb(1.0, 0.6, 0.1);
    for &selected in &agent.selected {
        // Its boxes and its children's, a few: a root over a big world must
        // not walk all of it every frame.
        let mut stack = vec![selected];
        let mut drawn = 0;
        let mut visited = 0;
        while let Some(e) = stack.pop() {
            visited += 1;
            if visited > 512 {
                break;
            }
            #[cfg(feature = "bevy_render")]
            if let (Ok(aabb), Ok(global)) = (aabbs.get(e), transforms.get(e)) {
                let local = Transform::from_translation(Vec3::from(aabb.center))
                    .with_scale(Vec3::from(aabb.half_extents) * 2.0);
                gizmos.cube(*global * GlobalTransform::from(local), orange);
                drawn += 1;
            }
            if drawn > 64 {
                break;
            }
            if let Ok(c) = children.get(e) {
                stack.extend(c.iter().take(512));
            }
        }
        if drawn == 0 {
            if let Ok(global) = transforms.get(selected) {
                gizmos.sphere(crate::math::Isometry3d::from_translation(global.translation()), 0.25, orange);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Input for the game, from the Game view

#[cfg(feature = "bevy_window")]
fn input(world: &mut World, event: &Value) {
    use crate::input::{
        ButtonState,
        keyboard::{Key, KeyCode, KeyboardInput, NativeKeyCode},
        mouse::{MouseButton, MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel},
        touch::TouchPhase,
    };
    use crate::window::{CursorMoved, PrimaryWindow, WindowEvent, WindowFocused, CursorLeft, CursorEntered};
    let Some(window) = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let state = |pressed: bool| if pressed { ButtonState::Pressed } else { ButtonState::Released };
    match event.get("k").and_then(Value::as_str).unwrap_or("") {
        "move" => {
            // bEd sends pixels; Bevy's cursor events are in logical units.
            let physical = Vec2::new(
                event.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                event.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            );
            let position = physical / window_scale(world).max(0.01);
            let (previous, known) = {
                let agent = world.resource::<Agent>();
                (agent.cursor, agent.cursor_known)
            };
            {
                let mut agent = world.resource_mut::<Agent>();
                agent.cursor = position;
                agent.cursor_known = true;
                agent.cursor_at = Some(physical);
            }
            // The first position isn't a move from the corner.
            let delta = if known { position - previous } else { Vec2::ZERO };
            let moved = CursorMoved { window, position, delta: Some(delta) };
            world.write_message(WindowEvent::CursorMoved(moved.clone()));
            world.write_message(moved);
            world.write_message(MouseMotion { delta });
            if let Some(mut w) = world.get_mut::<crate::window::Window>(window) {
                w.bypass_change_detection().set_physical_cursor_position(Some(physical.as_dvec2()));
            }
        }
        "button" => {
            let button = match event.get("b").and_then(Value::as_u64).unwrap_or(0) {
                0 => MouseButton::Left,
                1 => MouseButton::Right,
                2 => MouseButton::Middle,
                3 => MouseButton::Back,
                _ => MouseButton::Forward,
            };
            let pressed = event.get("down").and_then(Value::as_bool).unwrap_or(false);
            let message = MouseButtonInput { button, state: state(pressed), window };
            world.write_message(WindowEvent::MouseButtonInput(message));
            world.write_message(message);
        }
        "motion" => {
            // Raw movement while bEd holds the mouse for the game (a locked
            // cursor): what first-person cameras read.
            let delta = Vec2::new(
                event.get("dx").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                event.get("dy").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            );
            world.write_message(MouseMotion { delta });
        }
        "wheel" => {
            let message = MouseWheel {
                unit: MouseScrollUnit::Pixel,
                x: event.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                y: event.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                window,
                phase: TouchPhase::Moved,
            };
            world.write_message(WindowEvent::MouseWheel(message));
            world.write_message(message);
        }
        "key" => {
            let pressed = event.get("down").and_then(Value::as_bool).unwrap_or(false);
            let name = event.get("code").and_then(Value::as_str).unwrap_or("");
            let key_code = key_code(name);
            let text = event.get("text").and_then(Value::as_str).and_then(|t| match Key::Character(t.into()) {
                    Key::Character(t) => Some(t),
                    _ => None,
                });
            let logical_key = match (&text, key_code) {
                (Some(t), _) => Key::Character(t.clone()),
                (None, code) => logical(code),
            };
            let message = KeyboardInput {
                key_code,
                logical_key,
                state: state(pressed),
                text: if pressed { text } else { None },
                repeat: event.get("repeat").and_then(Value::as_bool).unwrap_or(false),
                window,
            };
            world.write_message(WindowEvent::KeyboardInput(message.clone()));
            world.write_message(message);
        }
        "focus" => {
            let focused = event.get("on").and_then(Value::as_bool).unwrap_or(false);
            if let Some(mut w) = world.get_mut::<crate::window::Window>(window) {
                w.focused = focused;
            }
            world.write_message(WindowFocused { window, focused });
            if !focused {
                world.write_message(crate::input::keyboard::KeyboardFocusLost);
            }
        }
        "leave" => {
            {
                let mut agent = world.resource_mut::<Agent>();
                agent.cursor_known = false;
                agent.cursor_at = None;
            }
            world.write_message(CursorLeft { window });
            if let Some(mut w) = world.get_mut::<crate::window::Window>(window) {
                w.bypass_change_detection().set_physical_cursor_position(None);
            }
        }
        _ => {}
    }
}

#[cfg(feature = "bevy_window")]
fn key_code(name: &str) -> crate::input::keyboard::KeyCode {
    use crate::input::keyboard::{KeyCode, NativeKeyCode};
    use crate::reflect::FromReflect;
    let dynamic = DynamicEnum::new(name.to_string(), DynamicVariant::Unit);
    KeyCode::from_reflect(&dynamic).unwrap_or(KeyCode::Unidentified(NativeKeyCode::Unidentified))
}

#[cfg(feature = "bevy_window")]
fn logical(key: crate::input::keyboard::KeyCode) -> crate::input::keyboard::Key {
    use crate::input::keyboard::{Key, KeyCode};
    match key {
        KeyCode::ShiftLeft | KeyCode::ShiftRight => Key::Shift,
        KeyCode::ControlLeft | KeyCode::ControlRight => Key::Control,
        KeyCode::SuperLeft | KeyCode::SuperRight => Key::Super,
        KeyCode::AltLeft | KeyCode::AltRight => Key::Alt,
        KeyCode::Enter | KeyCode::NumpadEnter => Key::Enter,
        KeyCode::Escape => Key::Escape,
        KeyCode::Tab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Space => Key::Space,
        KeyCode::ArrowUp => Key::ArrowUp,
        KeyCode::ArrowDown => Key::ArrowDown,
        KeyCode::ArrowLeft => Key::ArrowLeft,
        KeyCode::ArrowRight => Key::ArrowRight,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        _ => Key::Unidentified(crate::input::keyboard::NativeKey::Unidentified),
    }
}
