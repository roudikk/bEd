//! The panel: toolbar, hierarchy, Scene and Game views, inspector, console
//! and assets.
use crate::{
    BevyEditor, BottomTab, Detected, LeftTab, Row, Step, ViewTab,
    camera::Projector,
    gizmo::{self, Outcome, Trs},
    inspector::{self, Inspecting, Target},
    session::{Level, Pending, Phase, Source},
    transform_message, visibility_message,
};
use bedtime_ui::{BuiltinIcon, UiContext, egui};
use bedtime_workbench::{BedtimeWorldExt as _, PathOptions};
use bevy::{
    math::{Mat4, Vec2, Vec3},
    prelude::*,
};
use egui::{Color32, RichText, Sense};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub path: PathBuf,
    /// From the assets folder, with `/`: what the game loads it by.
    pub relative: String,
    pub depth: usize,
    pub folder: bool,
}

/// What a drag from the hierarchy or the assets carries.
#[derive(Clone, Debug)]
enum Payload {
    Entities(Vec<u64>),
    Asset(String),
}

pub fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
    let focused = world
        .get::<bedtime_ui::layouts::PanelPresentation>(panel)
        .is_some_and(|p| p.focused);
    world.resource_scope(|_world, mut editor: Mut<BevyEditor>| {
        let editor = &mut *editor;
        match &editor.detected {
            Detected::None => {
                placeholder(
                    ui,
                    context,
                    "Open a Bevy project's folder",
                    "The Bevy Editor runs a Cargo workspace's Bevy game and edits its world.",
                );
                return;
            }
            Detected::Loading(_) => {
                placeholder(ui, context, "Reading the project…", "cargo metadata");
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                return;
            }
            Detected::NotBevy(reason) => {
                let reason = reason.clone();
                placeholder(ui, context, "Not a Bevy project", &reason);
                return;
            }
            Detected::Bevy(_) => {}
        }
        let live = editor.session.as_ref().is_some_and(|s| s.is_live());
        if live {
            ui.ctx().request_repaint();
        }
        keys(ui, editor, focused);
        layout(ui, context, editor);
    });
    world.resource_mut::<BevyEditor>().drawn_at = Instant::now();
    hold_cursor(world);
    let notices = std::mem::take(&mut world.resource_mut::<BevyEditor>().notices);
    for (text, level) in notices {
        use bedtime_workbench::Notification;
        world.bedtime_mut().notify(match level {
            Level::Error => Notification::error(text),
            Level::Warning => Notification::warning(text),
            _ => Notification::info(text),
        });
    }
    // Files to open (a clicked error, a script).
    let requests = std::mem::take(&mut world.resource_mut::<BevyEditor>().open_requests);
    for (path, line) in requests {
        let options = PathOptions {
            line: line.map(|(l, c)| (l.saturating_sub(1), c.saturating_sub(1))),
            ..Default::default()
        };
        if let Err(error) = world.bedtime_mut().open_path(&path, options) {
            world.resource_mut::<BevyEditor>().say(
                format!("Couldn't open {}: {error}", path.display()),
                Level::Error,
            );
        }
    }
}

/// The panel's regions: toolbar, then hierarchy | views | inspector over the
/// console, each split by a divider that drags. Laid out by hand so each
/// region keeps its size whatever its content asks for.
fn layout(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let gap = 6.0;
    // Tall enough for a button at the current font, with room around it.
    let toolbar_height = (ui.text_style_height(&egui::TextStyle::Button)
        + ui.spacing().button_padding.y * 2.0
        + 12.0)
        .max(32.0)
        .ceil();
    let toolbar_rect =
        egui::Rect::from_min_size(full.min, egui::vec2(full.width(), toolbar_height));
    let body = egui::Rect::from_min_max(
        egui::pos2(full.left(), toolbar_rect.bottom() + 2.0),
        full.max,
    );
    editor.bottom_height = editor
        .bottom_height
        .clamp(60.0, (body.height() - 140.0).max(60.0));
    let bottom_rect = egui::Rect::from_min_max(
        egui::pos2(body.left(), body.bottom() - editor.bottom_height),
        body.max,
    );
    let top = egui::Rect::from_min_max(body.min, egui::pos2(body.right(), bottom_rect.top() - gap));
    // The views keep at least a third of the width.
    let max_side = (top.width() * 0.3).max(160.0);
    // Each bound at least its minimum: a narrow panel mustn't invert them.
    editor.left_width = editor.left_width.clamp(160.0, max_side.max(160.0));
    editor.right_width = editor.right_width.clamp(240.0, max_side.max(240.0));
    let left_rect = egui::Rect::from_min_max(
        top.min,
        egui::pos2(top.left() + editor.left_width, top.bottom()),
    );
    let right_rect = egui::Rect::from_min_max(
        egui::pos2(top.right() - editor.right_width, top.top()),
        top.max,
    );
    let center_rect = egui::Rect::from_min_max(
        egui::pos2(left_rect.right() + gap, top.top()),
        egui::pos2(right_rect.left() - gap, top.bottom()),
    );

    region(ui, toolbar_rect, "bevy-toolbar", |ui| {
        toolbar(ui, context, editor)
    });
    region(ui, left_rect, "bevy-left", |ui| left(ui, context, editor));
    region(ui, center_rect, "bevy-views", |ui| {
        views(ui, context, editor)
    });
    region(ui, right_rect, "bevy-right", |ui| {
        inspector_panel(ui, context, editor)
    });
    region(ui, bottom_rect, "bevy-bottom", |ui| {
        bottom(ui, context, editor)
    });

    // The dividers.
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    let divider = |ui: &mut egui::Ui, rect: egui::Rect, id: &str, vertical: bool| -> f32 {
        let response = ui.interact(rect, ui.id().with(id), Sense::drag());
        let hot = response.hovered() || response.dragged();
        if hot {
            ui.ctx().set_cursor_icon(if vertical {
                egui::CursorIcon::ResizeHorizontal
            } else {
                egui::CursorIcon::ResizeVertical
            });
        }
        let stroke = if hot {
            ui.visuals().selection.stroke
        } else {
            line
        };
        if vertical {
            ui.painter().vline(rect.center().x, rect.y_range(), stroke);
        } else {
            ui.painter().hline(rect.x_range(), rect.center().y, stroke);
        }
        if vertical {
            response.drag_delta().x
        } else {
            response.drag_delta().y
        }
    };
    let left_divider = egui::Rect::from_min_max(
        egui::pos2(left_rect.right(), top.top()),
        egui::pos2(center_rect.left(), top.bottom()),
    );
    let right_divider = egui::Rect::from_min_max(
        egui::pos2(center_rect.right(), top.top()),
        egui::pos2(right_rect.left(), top.bottom()),
    );
    let bottom_divider = egui::Rect::from_min_max(
        egui::pos2(body.left(), top.bottom()),
        egui::pos2(body.right(), bottom_rect.top()),
    );
    editor.left_width += divider(ui, left_divider, "bevy-split-left", true);
    editor.right_width -= divider(ui, right_divider, "bevy-split-right", true);
    editor.bottom_height -= divider(ui, bottom_divider, "bevy-split-bottom", false);
    ui.painter()
        .hline(full.x_range(), toolbar_rect.bottom() + 1.0, line);
}

fn region(ui: &mut egui::Ui, rect: egui::Rect, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    let inner = rect.shrink2(egui::vec2(10.0, 6.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    // Room between things: rows, buttons, fields.
    let spacing = child.spacing_mut();
    spacing.item_spacing = egui::vec2(8.0, 6.0);
    spacing.button_padding = egui::vec2(
        spacing.button_padding.x.max(6.0),
        spacing.button_padding.y.max(3.0),
    );
    add(&mut child);
}

/// While the game has the focus and wants the cursor grabbed, bEd's own
/// window grabs it (so it can't wander off the Game view, or out of bEd),
/// and a locked cursor's movement goes to the game as raw motion.
pub(crate) fn hold_cursor(world: &mut World) {
    use bevy::window::{CursorGrabMode, CursorOptions, Window};
    let (want, mode, visible) = {
        let editor = world.resource::<BevyEditor>();
        let (grab, visible) = editor.game_cursor.clone();
        let want = editor.game_focus && editor.connected() && (grab != "none" || !visible);
        let mode = match grab.as_str() {
            "locked" => CursorGrabMode::Locked,
            "confined" => CursorGrabMode::Confined,
            // Hidden but free: kept in bEd's window all the same.
            _ => CursorGrabMode::Confined,
        };
        (want, mode, visible)
    };
    let holding = world.resource::<BevyEditor>().holding_cursor;
    if want != holding || want {
        let mut windows = world.query::<(&Window, &mut CursorOptions)>();
        for (window, mut cursor) in windows.iter_mut(world) {
            if !window.focused {
                continue;
            }
            let (grab_mode, show) = if want {
                (mode, visible)
            } else {
                (CursorGrabMode::None, true)
            };
            if cursor.grab_mode != grab_mode || cursor.visible != show {
                cursor.grab_mode = grab_mode;
                cursor.visible = show;
            }
        }
        world.resource_mut::<BevyEditor>().holding_cursor = want;
    }
    if want && mode == CursorGrabMode::Locked {
        let delta = world
            .get_resource::<bevy::input::mouse::AccumulatedMouseMotion>()
            .map(|m| m.delta)
            .unwrap_or_default();
        if delta != bevy::math::Vec2::ZERO {
            world.resource::<BevyEditor>().send(json!({
                "t": "input",
                "events": [{"k": "motion", "dx": delta.x, "dy": delta.y}],
            }));
        }
    }
}

fn placeholder(ui: &mut egui::Ui, context: &UiContext<'_>, title: &str, detail: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.35);
        let ui_weak = ui.visuals().weak_text_color();
        let mut frame = context.frame(ui);
        frame.icon(BuiltinIcon::Box, 40.0, ui_weak);
        ui.add_space(8.0);
        ui.heading(title);
        ui.weak(detail);
    });
}

fn keys(ui: &mut egui::Ui, editor: &mut BevyEditor, focused: bool) {
    if !focused || editor.game_focus || ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let input = ui.input(|i| {
        (
            i.key_pressed(egui::Key::W),
            i.key_pressed(egui::Key::E),
            i.key_pressed(egui::Key::R),
            i.key_pressed(egui::Key::F),
            i.key_pressed(egui::Key::Delete),
            i.modifiers.command && i.key_pressed(egui::Key::D),
            i.pointer.button_down(egui::PointerButton::Secondary),
            i.key_pressed(egui::Key::F2),
        )
    });
    let (w, e, r, f, delete, duplicate, flying, rename) = input;
    // While flying (right mouse held), W/E/… move the camera instead.
    if !flying {
        if w {
            editor.gizmo.mode = gizmo::Mode::Move;
        }
        if e {
            editor.gizmo.mode = gizmo::Mode::Rotate;
        }
        if r {
            editor.gizmo.mode = gizmo::Mode::Scale;
        }
        if f {
            focus_selection(editor);
        }
    }
    if delete && !editor.selection.is_empty() {
        let selection = editor.selection.clone();
        editor.despawn(selection);
        editor.selection.clear();
        editor.inspected = None;
    }
    if duplicate && !editor.selection.is_empty() {
        let selection = editor.selection.clone();
        editor.request(
            json!({"t": "duplicate", "entities": selection}),
            Pending::Select,
        );
    }
    if rename && let Some(&entity) = editor.selection.first() {
        let name = editor
            .row(entity)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        editor.renaming = Some((entity, name));
    }
}

fn focus_selection(editor: &mut BevyEditor) {
    if let Some(&entity) = editor.selection.first() {
        editor.request(json!({"t": "focus", "e": entity}), Pending::Focus);
    }
}

// ---------------------------------------------------------------------------
// The toolbar

fn toolbar(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let games: Vec<String> = editor
            .project()
            .map(|p| p.games.iter().map(|g| g.label()).collect())
            .unwrap_or_default();
        let mut game = editor.game;
        egui::ComboBox::from_id_salt("bevy-game")
            .selected_text(games.get(game).cloned().unwrap_or_default())
            .truncate()
            .show_ui(ui, |ui| {
                for (i, label) in games.iter().enumerate() {
                    ui.selectable_value(&mut game, i, label);
                }
            });
        editor.game = game;
        ui.separator();

        let phase = editor.session.as_ref().map(|s| s.phase.clone());
        let running = matches!(phase, Some(Phase::Running | Phase::Starting));
        let building = matches!(phase, Some(Phase::Building { .. }));
        let mut frame = context.frame(ui);
        if running || building {
            if frame
                .icon_button(BuiltinIcon::Stop)
                .on_hover_text("Stop (Shift+F5)")
                .clicked()
            {
                editor.stop();
            }
        } else if frame
            .icon_button(BuiltinIcon::Play)
            .on_hover_text("Build and run (F5)")
            .clicked()
        {
            editor.run();
        }
        let paused = editor.stats.paused;
        let mut frame = context.frame(ui);
        let pause = frame
            .icon_button(if paused {
                BuiltinIcon::Play
            } else {
                BuiltinIcon::Pause
            })
            .on_hover_text(if paused {
                "Resume"
            } else {
                "Pause: the game's Update and fixed systems stop; edits still show"
            });
        if pause.clicked() && running {
            editor.send(json!({"t": if paused { "play" } else { "pause" }}));
            editor.stats.paused = !paused;
        }
        let mut frame = context.frame(ui);
        if frame
            .icon_button(BuiltinIcon::ChevronRight)
            .on_hover_text("Step one frame")
            .clicked()
            && running
        {
            editor.send(json!({"t": "step", "frames": 1}));
            editor.stats.paused = true;
        }
        let mut frame = context.frame(ui);
        if frame
            .icon_button(BuiltinIcon::RotateCcw)
            .on_hover_text("Rebuild and restart")
            .clicked()
        {
            editor.run();
        }
        ui.separator();
        // The word only when there's room for it and the status after.
        if ui.available_width() > 520.0 {
            ui.label(RichText::new("Speed").weak());
        }
        let mut scale = editor.time_scale;
        if ui
            .add(
                egui::DragValue::new(&mut scale)
                    .speed(0.01)
                    .range(0.0..=10.0)
                    .suffix("×")
                    .max_decimals(2),
            )
            .changed()
        {
            editor.time_scale = scale;
            editor.send(json!({"t": "timescale", "scale": scale}));
        }
        let mut frame = context.frame(ui);
        if frame
            .icon_button(BuiltinIcon::Save)
            .on_hover_text("Save the selection (or the whole scene) as a scene file")
            .clicked()
        {
            egui::Popup::toggle_id(ui.ctx(), egui::Id::new("bevy-save-scene"));
        }
        save_scene_popup(ui, editor);
        ui.menu_button("⚙", |ui| {
            let mut embedded = editor.embedded;
            if ui
                .checkbox(&mut embedded, "Show the game in the editor")
                .on_hover_text("In the Game view (else in its own window). From the next run.")
                .changed()
            {
                editor.embedded = embedded;
            }
            let mut release = editor.release;
            if ui.checkbox(&mut release, "Release build").changed() {
                editor.release = release;
            }
        })
        .response
        .on_hover_text("Run options");
        ui.separator();
        status(ui, editor);
    });
}

fn status(ui: &mut egui::Ui, editor: &BevyEditor) {
    let Some(session) = &editor.session else {
        ui.weak("Not running");
        return;
    };
    match &session.phase {
        Phase::Building { compiled, current } => {
            ui.spinner();
            let what = current.split(' ').next().unwrap_or("");
            ui.label(format!("Building… {compiled} crates {what}"));
        }
        Phase::Starting => {
            ui.spinner();
            ui.label("Starting…");
        }
        Phase::Running => {
            let fps = editor.stats.fps;
            let color = if fps >= 55.0 {
                Color32::from_rgb(120, 200, 110)
            } else if fps >= 30.0 {
                Color32::from_rgb(230, 190, 80)
            } else {
                Color32::from_rgb(230, 90, 80)
            };
            // As much as fits: the dot and fps always, then the word,
            // then the entity count.
            let room = ui.available_width();
            ui.label(RichText::new("●").color(if editor.stats.paused {
                Color32::from_rgb(230, 190, 80)
            } else {
                Color32::from_rgb(120, 200, 110)
            }));
            let word = if editor.stats.paused {
                "Paused"
            } else {
                "Playing"
            };
            if room > 220.0 || !session.with_agent {
                ui.label(word);
            }
            if session.with_agent {
                ui.label(
                    RichText::new(format!("{fps:.0} fps"))
                        .color(color)
                        .monospace(),
                )
                .on_hover_text(format!("{word}, {} entities", editor.stats.entities));
                if room > 360.0 {
                    ui.weak(format!("{} entities", editor.stats.entities));
                }
            }
        }
        Phase::Exited(code) => {
            match code {
                Some(0) | None => ui.weak("Stopped"),
                Some(code) => ui.label(
                    RichText::new(format!("Exited ({code})")).color(Color32::from_rgb(230, 90, 80)),
                ),
            };
        }
        Phase::Failed(reason) => {
            ui.label(RichText::new(reason).color(Color32::from_rgb(230, 90, 80)));
        }
    }
}

fn save_scene_popup(ui: &mut egui::Ui, editor: &mut BevyEditor) {
    let id = egui::Id::new("bevy-save-scene");
    if !egui::Popup::is_id_open(ui.ctx(), id) {
        return;
    }
    let anchor = ui.min_rect();
    egui::Area::new(id.with("area"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(anchor.right() - 150.0, anchor.bottom() + 4.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(280.0);
                let what = if editor.selection.is_empty() {
                    "the whole scene".to_string()
                } else {
                    format!("{} selected", editor.selection.len())
                };
                ui.label(format!("Save {what} to assets/scenes/"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut editor.scene_name).desired_width(170.0));
                    ui.weak(".scn.ron");
                });
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        save_scene(editor);
                        egui::Popup::close_id(ui.ctx(), id);
                    }
                    if ui.button("Cancel").clicked() {
                        egui::Popup::close_id(ui.ctx(), id);
                    }
                });
            });
        });
}

fn save_scene(editor: &mut BevyEditor) {
    let Some(game) = editor
        .project()
        .and_then(|p| p.games.get(editor.game))
        .cloned()
    else {
        return;
    };
    let name = editor
        .scene_name
        .trim()
        .trim_end_matches(".scn.ron")
        .to_string();
    let name = if name.is_empty() {
        "scene".to_string()
    } else {
        name
    };
    let path = game
        .dir
        .join("assets")
        .join("scenes")
        .join(format!("{name}.scn.ron"));
    let entities: Vec<u64> = if editor.selection.is_empty() {
        editor
            .rows
            .iter()
            .filter(|r| r.parent.is_none() && !r.internal && r.kind != "window")
            .map(|r| r.entity)
            .collect()
    } else {
        editor.selection.clone()
    };
    editor.request(
        json!({"t": "save_scene", "entities": entities, "path": path.to_string_lossy()}),
        Pending::SceneSaved(path),
    );
}

// ---------------------------------------------------------------------------
// Hierarchy and resources

fn left(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut editor.left_tab, LeftTab::Hierarchy, "Hierarchy");
        if ui
            .selectable_value(&mut editor.left_tab, LeftTab::Resources, "Resources")
            .clicked()
        {
            editor.request(json!({"t": "resources"}), Pending::Resources);
        }
    });
    ui.separator();
    match editor.left_tab {
        LeftTab::Hierarchy => hierarchy(ui, context, editor),
        LeftTab::Resources => resources(ui, editor),
    }
}

/// The hierarchy's rows in order, with their depth and whether they have
/// children; and the groups (unnamed look-alikes under one row).
fn hierarchy_rows(editor: &BevyEditor) -> (Vec<(usize, usize, bool)>, Vec<(String, usize)>) {
    let mut children: HashMap<Option<u64>, Vec<usize>> = HashMap::new();
    let present: std::collections::HashSet<u64> = editor.rows.iter().map(|r| r.entity).collect();
    for (i, row) in editor.rows.iter().enumerate() {
        if row.internal && !editor.show_internal {
            continue;
        }
        let parent = row.parent.filter(|p| present.contains(p));
        children.entry(parent).or_default().push(i);
    }
    for list in children.values_mut() {
        list.sort_by_key(|&i| (editor.rows[i].order, editor.rows[i].entity & 0xffff_ffff));
    }
    let filter = editor.hierarchy_filter.to_lowercase();
    let matches = |row: &Row| {
        filter.is_empty() || row.name.to_lowercase().contains(&filter) || row.kind.contains(&filter)
    };
    // With a filter: what matches, and its ancestors.
    let mut keep = std::collections::HashSet::new();
    if !filter.is_empty() {
        for row in &editor.rows {
            if matches(row) {
                let mut e = Some(row.entity);
                while let Some(id) = e {
                    if !keep.insert(id) {
                        break;
                    }
                    e = editor.row(id).and_then(|r| r.parent);
                }
            }
        }
    }
    let mut flat: Vec<(usize, usize, bool)> = Vec::new();
    fn walk(
        parent: Option<u64>,
        depth: usize,
        children: &HashMap<Option<u64>, Vec<usize>>,
        editor: &BevyEditor,
        keep: &std::collections::HashSet<u64>,
        filtering: bool,
        out: &mut Vec<(usize, usize, bool)>,
    ) {
        let Some(list) = children.get(&parent) else {
            return;
        };
        for &i in list {
            let row = &editor.rows[i];
            if filtering && !keep.contains(&row.entity) {
                continue;
            }
            let has_children = children.contains_key(&Some(row.entity));
            out.push((i, depth, has_children));
            if has_children && (filtering || editor.expanded.contains(&row.entity)) {
                walk(
                    Some(row.entity),
                    depth + 1,
                    children,
                    editor,
                    keep,
                    filtering,
                    out,
                );
            }
        }
    }
    walk(
        None,
        0,
        &children,
        editor,
        &keep,
        !filter.is_empty(),
        &mut flat,
    );
    // Many unnamed entities alike at the top (one per deck, per enemy…):
    // under one row, `ChannelDashboard ×4`, opened to see them.
    let mut groups: Vec<(String, usize)> = Vec::new();
    if filter.is_empty() {
        let mut blocks: Vec<Vec<(usize, usize, bool)>> = Vec::new();
        for &entry in &flat {
            if entry.1 == 0 || blocks.is_empty() {
                blocks.push(Vec::new());
            }
            blocks.last_mut().unwrap().push(entry);
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for block in &blocks {
            let row = &editor.rows[block[0].0];
            if !row.named {
                *counts.entry(row.name.clone()).or_default() += 1;
            }
        }
        let grouped = |block: &Vec<(usize, usize, bool)>| {
            let row = &editor.rows[block[0].0];
            (!row.named && counts.get(&row.name).copied().unwrap_or(0) >= 3)
                .then(|| row.name.clone())
        };
        let mut out = Vec::new();
        let mut done = std::collections::HashSet::new();
        for block in &blocks {
            match grouped(block) {
                None => out.extend(block.iter().copied()),
                Some(name) => {
                    if !done.insert(name.clone()) {
                        continue;
                    }
                    out.push((GROUP + groups.len(), 0, true));
                    groups.push((name.clone(), counts[&name]));
                    if editor.expanded_groups.contains(&name) {
                        for member in blocks.iter().filter(|b| grouped(b).as_ref() == Some(&name)) {
                            out.extend(member.iter().map(|&(i, d, c)| (i, d + 1, c)));
                        }
                    }
                }
            }
        }
        flat = out;
    }
    (flat, groups)
}

fn hierarchy(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    // Right to left: the buttons keep their room, the search takes the rest.
    // One row tall (a layout of its own would take the whole height).
    let row = egui::vec2(
        ui.available_width(),
        ui.spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Body) + 8.0),
    );
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            let mut frame = context.frame(ui);
            let filter =
                frame
                    .icon_button(BuiltinIcon::Filter)
                    .on_hover_text(if editor.show_internal {
                        "Hide Bevy's internal entities"
                    } else {
                        "Show Bevy's internal entities (resources, observers, systems)"
                    });
            if filter.clicked() {
                editor.show_internal = !editor.show_internal;
            }
            let mut frame = context.frame(ui);
            if frame
                .icon_button(BuiltinIcon::Plus)
                .on_hover_text("New entity")
                .clicked()
            {
                let parent = editor.selection.first().copied();
                editor.request(
                    json!({"t": "spawn", "name": "Entity", "parent": parent}),
                    Pending::Select,
                );
            }
            ui.add(
                egui::TextEdit::singleline(&mut editor.hierarchy_filter)
                    .hint_text("Search")
                    .desired_width(ui.available_width()),
            );
        },
    );
    ui.add_space(4.0);
    if !editor.connected() {
        ui.add_space(8.0);
        ui.weak("Run the game to see its world.");
        return;
    }
    // The tree, as rows to draw: worked out again only when the rows, the
    // filter or what's open change (a big world has 100k+ rows).
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        editor.rows_generation.hash(&mut h);
        editor.hierarchy_filter.hash(&mut h);
        editor.show_internal.hash(&mut h);
        let mut open: Vec<u64> = editor.expanded.iter().copied().collect();
        open.sort_unstable();
        open.hash(&mut h);
        let mut groups_open: Vec<&String> = editor.expanded_groups.iter().collect();
        groups_open.sort();
        groups_open.hash(&mut h);
        h.finish()
    };
    let (flat, groups) = match &editor.hierarchy_cache {
        Some((k, flat, groups)) if *k == key => (flat.clone(), groups.clone()),
        _ => {
            let (flat, groups) = hierarchy_rows(editor);
            let (flat, groups) = (std::sync::Arc::new(flat), std::sync::Arc::new(groups));
            editor.hierarchy_cache = Some((key, flat.clone(), groups.clone()));
            (flat, groups)
        }
    };

    let row_height = 20.0;
    let mut clicked: Option<(u64, egui::Modifiers)> = None;
    let mut toggled: Option<u64> = None;
    let mut dropped: Option<(Vec<u64>, Option<u64>)> = None;
    let mut menu: Option<(u64, &'static str)> = None;
    let mut double: Option<u64> = None;
    let mut visibility: Option<(u64, bool)> = None;
    let mut toggled_group: Option<String> = None;
    let scroll_to = editor
        .scroll_to_selection
        .then(|| editor.selection.first().copied())
        .flatten()
        .and_then(|e| {
            flat.iter()
                .position(|(i, _, _)| *i < GROUP && editor.rows[*i].entity == e)
        });
    editor.scroll_to_selection = false;
    let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    if let Some(index) = scroll_to {
        let offset = (index as f32 * row_height - ui.available_height() / 2.0).max(0.0);
        area = area.vertical_scroll_offset(offset);
    }
    let output = area.show_rows(ui, row_height, flat.len(), |ui, range| {
        for &(i, depth, has_children) in &flat[range] {
            if i >= GROUP {
                let (name, count) = &groups[i - GROUP];
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), row_height),
                    Sense::click(),
                );
                let open = editor.expanded_groups.contains(name);
                let painter = ui.painter_at(rect);
                if response.hovered() {
                    painter.rect_filled(rect, 3.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                painter.text(
                    egui::pos2(rect.left() + 11.0, rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    if open { "▾" } else { "▸" },
                    egui::FontId::proportional(12.0),
                    ui.visuals().weak_text_color(),
                );
                painter.text(
                    egui::pos2(rect.left() + 22.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    format!("{name}  ×{count}"),
                    egui::FontId::proportional(13.0),
                    ui.visuals().weak_text_color(),
                );
                let label = format!("{name} ×{count}");
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, &label)
                });
                if response.clicked() {
                    toggled_group = Some(name.clone());
                }
                continue;
            }
            let row = &editor.rows[i];
            let selected = editor.selection.contains(&row.entity);
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), row_height),
                Sense::click_and_drag(),
            );
            let label = row.name.clone();
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    true,
                    selected,
                    &label,
                )
            });
            let painter = ui.painter_at(rect);
            let visuals = ui.visuals().clone();
            if selected {
                painter.rect_filled(rect, 3.0, visuals.selection.bg_fill);
            } else if response.hovered() {
                painter.rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
            }
            if let Some(payload) = response.dnd_hover_payload::<Payload>()
                && matches!(*payload, Payload::Entities(_))
            {
                painter.rect_stroke(
                    rect,
                    3.0,
                    egui::Stroke::new(1.5, visuals.selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            let x = rect.left() + 4.0 + depth as f32 * 14.0;
            if has_children {
                let arrow_rect = egui::Rect::from_min_size(
                    egui::pos2(x, rect.top()),
                    egui::vec2(14.0, row_height),
                );
                let open = editor.expanded.contains(&row.entity) || !editor.hierarchy_filter.is_empty();
                painter.text(
                    arrow_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if open { "▾" } else { "▸" },
                    egui::FontId::proportional(12.0),
                    visuals.weak_text_color(),
                );
                if response.clicked()
                    && response
                        .interact_pointer_pos()
                        .is_some_and(|p| arrow_rect.contains(p))
                {
                    toggled = Some(row.entity);
                }
            }
            let icon_x = x + 16.0;
            let (glyph, tint) = kind_glyph(&row.kind);
            painter.text(
                egui::pos2(icon_x + 6.0, rect.center().y),
                egui::Align2::CENTER_CENTER,
                glyph,
                egui::FontId::proportional(12.0),
                tint,
            );
            let mut name_color = if row.named {
                visuals.text_color()
            } else {
                visuals.weak_text_color()
            };
            if row.visible == Some(false) {
                name_color = name_color.gamma_multiply(0.5);
            }
            if editor
                .renaming
                .as_ref()
                .is_some_and(|(e, _)| *e == row.entity)
            {
                let text_rect = egui::Rect::from_min_max(
                    egui::pos2(icon_x + 16.0, rect.top() + 1.0),
                    egui::pos2(rect.right() - 24.0, rect.bottom() - 1.0),
                );
                let mut done = None;
                if let Some((_, name)) = editor.renaming.as_mut() {
                    let edit = ui.put(text_rect, egui::TextEdit::singleline(name));
                    edit.request_focus();
                    if edit.lost_focus() {
                        done = Some((
                            name.clone(),
                            !ui.input(|i| i.key_pressed(egui::Key::Escape)),
                        ));
                    }
                }
                if let Some((name, commit)) = done {
                    let entity = row.entity;
                    let old = row.name.clone();
                    editor.renaming = None;
                    if commit && name != old && !name.trim().is_empty() {
                        editor.send(json!({"t": "rename", "e": entity, "name": name}));
                        editor.record(Step::Rename {
                            entity,
                            old,
                            new: name,
                        });
                    }
                    return;
                }
            } else {
                painter.text(
                    egui::pos2(icon_x + 16.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &row.name,
                    egui::FontId::proportional(13.0),
                    name_color,
                );
            }
            // The eye, for what can be hidden.
            if let Some(visible) = row.visible {
                let eye = egui::Rect::from_center_size(
                    egui::pos2(rect.right() - 12.0, rect.center().y),
                    egui::vec2(16.0, 16.0),
                );
                if response.hovered() || !visible {
                    painter.text(
                        eye.center(),
                        egui::Align2::CENTER_CENTER,
                        if visible { "◉" } else { "◌" },
                        egui::FontId::proportional(11.0),
                        visuals.weak_text_color(),
                    );
                }
                if response.clicked()
                    && response
                        .interact_pointer_pos()
                        .is_some_and(|p| eye.contains(p))
                {
                    visibility = Some((row.entity, !visible));
                    continue;
                }
            }
            if response.clicked() && toggled != Some(row.entity) {
                clicked = Some((row.entity, ui.input(|i| i.modifiers)));
            }
            if response.double_clicked() {
                double = Some(row.entity);
            }
            if response.drag_started() {
                let dragged = if selected {
                    editor.selection.clone()
                } else {
                    vec![row.entity]
                };
                response.dnd_set_drag_payload(Payload::Entities(dragged));
            }
            if let Some(payload) = response.dnd_release_payload::<Payload>()
                && let Payload::Entities(entities) = &*payload
            {
                dropped = Some((entities.clone(), Some(row.entity)));
            }
            let entity = row.entity;
            response.context_menu(|ui| {
                for (label, action) in [
                    ("Rename", "rename"),
                    ("Duplicate", "duplicate"),
                    ("New child", "child"),
                    ("Frame in Scene view", "focus"),
                    ("Unparent", "unparent"),
                    ("Save as scene…", "save"),
                    ("Go to code", "code"),
                    ("Copy entity id", "copy"),
                    ("Delete", "delete"),
                ] {
                    if ui.button(label).clicked() {
                        menu = Some((entity, action));
                        ui.close();
                    }
                }
            });
        }
    });
    // Dropping on the empty space below: back to the top level.
    let rest = ui.allocate_response(
        ui.available_size().max(egui::vec2(1.0, 1.0)),
        Sense::click(),
    );
    if let Some(payload) = rest.dnd_release_payload::<Payload>()
        && let Payload::Entities(entities) = &*payload
    {
        dropped = Some((entities.clone(), None));
    }
    if rest.clicked() {
        editor.select(Vec::new());
    }
    let _ = output;

    if let Some(name) = toggled_group {
        if !editor.expanded_groups.remove(&name) {
            editor.expanded_groups.insert(name);
        }
    }
    if let Some(entity) = toggled
        && !editor.expanded.remove(&entity)
    {
        editor.expanded.insert(entity);
    }
    if let Some((entity, modifiers)) = clicked {
        let mut selection = editor.selection.clone();
        if modifiers.command {
            if let Some(index) = selection.iter().position(|e| *e == entity) {
                selection.remove(index);
            } else {
                selection.push(entity);
            }
        } else if modifiers.shift && !selection.is_empty() {
            let order: Vec<u64> = flat
                .iter()
                .filter(|(i, _, _)| *i < GROUP)
                .map(|(i, _, _)| editor.rows[*i].entity)
                .collect();
            let anchor = order.iter().position(|e| *e == selection[0]);
            let target = order.iter().position(|e| *e == entity);
            if let (Some(a), Some(b)) = (anchor, target) {
                let (lo, hi) = (a.min(b), a.max(b));
                let first = selection[0];
                selection = vec![first];
                selection.extend(order[lo..=hi].iter().filter(|e| **e != first));
            }
        } else {
            selection = vec![entity];
        }
        editor.select(selection);
    }
    if let Some(entity) = double {
        editor.select(vec![entity]);
        focus_selection(editor);
    }
    if let Some((entity, visible)) = visibility {
        editor.send(visibility_message(entity, visible));
        editor.record(Step::Hide {
            entity,
            old: !visible,
        });
    }
    if let Some((entities, parent)) = dropped {
        // Not into itself or its own descendants.
        let mut valid = Vec::new();
        for entity in entities {
            let mut cursor = parent;
            let mut cycle = false;
            while let Some(p) = cursor {
                if p == entity {
                    cycle = true;
                    break;
                }
                cursor = editor.row(p).and_then(|r| r.parent);
            }
            if !cycle {
                valid.push((entity, editor.row(entity).and_then(|r| r.parent)));
            }
        }
        if !valid.is_empty() {
            let all: Vec<u64> = valid.iter().map(|(e, _)| *e).collect();
            editor.send(json!({"t": "reparent", "entities": all, "parent": parent}));
            if let Some(p) = parent {
                editor.expanded.insert(p);
            }
            editor.record(Step::Reparent {
                entities: valid,
                parent,
            });
        }
    }
    if let Some((entity, action)) = menu {
        match action {
            "rename" => {
                let name = editor
                    .row(entity)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                editor.renaming = Some((entity, name));
            }
            "duplicate" => editor.request(
                json!({"t": "duplicate", "entities": [entity]}),
                Pending::Select,
            ),
            "child" => {
                editor.expanded.insert(entity);
                editor.request(
                    json!({"t": "spawn", "name": "Entity", "parent": entity}),
                    Pending::Select,
                );
            }
            "focus" => {
                editor.select(vec![entity]);
                focus_selection(editor);
            }
            "unparent" => {
                let old = editor.row(entity).and_then(|r| r.parent);
                editor.send(json!({"t": "reparent", "entities": [entity], "parent": null}));
                editor.record(Step::Reparent {
                    entities: vec![(entity, old)],
                    parent: None,
                });
            }
            "save" => {
                editor.select(vec![entity]);
                editor.scene_name = editor
                    .row(entity)
                    .map(|r| r.name.to_lowercase().replace(' ', "_"))
                    .unwrap_or_else(|| "scene".into());
                egui::Popup::open_id(ui.ctx(), egui::Id::new("bevy-save-scene"));
            }
            "copy" => ui.ctx().copy_text(inspector::entity_label(entity)),
            "code" => editor.go_to_entity(entity),
            "delete" => {
                editor.despawn(vec![entity]);
                editor.selection.retain(|e| *e != entity);
            }
            _ => {}
        }
    }
}

/// Indices from here up in the hierarchy's rows are groups, not entities.
const GROUP: usize = usize::MAX / 2;

fn kind_glyph(kind: &str) -> (&'static str, Color32) {
    match kind {
        "camera" => ("📷", Color32::from_rgb(150, 190, 240)),
        "light" => ("☀", Color32::from_rgb(240, 210, 100)),
        "mesh" => ("■", Color32::from_rgb(130, 180, 240)),
        "sprite" => ("◆", Color32::from_rgb(200, 150, 240)),
        "ui" => ("▭", Color32::from_rgb(150, 220, 200)),
        "text" => ("T", Color32::from_rgb(200, 200, 200)),
        "window" => ("▣", Color32::from_rgb(160, 160, 160)),
        "audio" => ("♪", Color32::from_rgb(240, 160, 120)),
        "scene" => ("❖", Color32::from_rgb(120, 210, 140)),
        _ => ("○", Color32::from_rgb(150, 150, 150)),
    }
}

fn resources(ui: &mut egui::Ui, editor: &mut BevyEditor) {
    if !editor.connected() {
        ui.weak("Run the game to see its resources.");
        return;
    }
    let mut refresh = false;
    // One row tall (a layout of its own would take the whole height).
    let row = egui::vec2(
        ui.available_width(),
        ui.spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Body) + 8.0),
    );
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            refresh = ui.button("Refresh").clicked();
            ui.add(
                egui::TextEdit::singleline(&mut editor.resource_filter)
                    .hint_text("Search resources")
                    .desired_width(ui.available_width()),
            );
        },
    );
    ui.add_space(4.0);
    if refresh
        || editor.resources.is_empty() && editor.resource_at.elapsed() > Duration::from_secs(2)
    {
        editor.resource_at = Instant::now();
        editor.request(json!({"t": "resources"}), Pending::Resources);
    }
    let open = editor.resource_view.as_ref().map(|(p, _)| p.clone());
    let mut chosen = None;
    let filter = editor.resource_filter.to_lowercase();
    // The game's own first, then Bevy's.
    let mut entries: Vec<&crate::TypeEntry> = editor
        .resources
        .iter()
        .filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter))
        .collect();
    entries.sort_by_key(|e| (e.module.starts_with("bevy"), e.name.to_lowercase()));
    egui::ScrollArea::vertical()
        .id_salt("bevy-resources")
        .max_height(ui.available_height() * 0.45)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for entry in entries {
                let selected = open.as_deref() == Some(entry.path.as_str());
                if ui
                    .add(egui::Button::selectable(selected, &entry.name).truncate())
                    .on_hover_text(&entry.path)
                    .clicked()
                {
                    chosen = Some(entry.path.clone());
                }
            }
        });
    if let Some(path) = chosen {
        editor.request(
            json!({"t": "resource", "c": path}),
            Pending::Resource(path.clone()),
        );
        editor.resource_view = Some((path, Value::Null));
    }
    ui.separator();
    let Some((path, value)) = editor.resource_view.clone() else {
        return;
    };
    ui.label(RichText::new(path.rsplit("::").next().unwrap_or(&path)).strong());
    let mut edits = Vec::new();
    let mut select = None;
    egui::ScrollArea::vertical()
        .id_salt("bevy-resource-value")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut cx = Inspecting {
                target: Target::Resource {
                    resource: path.clone(),
                },
                edits: &mut edits,
                select: &mut select,
                read_only: false,
            };
            inspector::fields_ui(ui, &value, "", &mut cx);
        });
    if !edits.is_empty() {
        editor.apply_edits(edits);
        editor.resource_at = Instant::now() - Duration::from_millis(250);
    }
    if let Some(entity) = select {
        editor.left_tab = LeftTab::Hierarchy;
        editor.select(vec![entity]);
    }
}

// ---------------------------------------------------------------------------
// The inspector

fn inspector_panel(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Inspector").strong());
    });
    ui.separator();
    let Some(entity) = editor.inspected.as_ref().map(|i| i.entity) else {
        ui.weak(if editor.connected() {
            "Select an entity."
        } else {
            "Nothing selected."
        });
        return;
    };
    let name = editor
        .row(entity)
        .map(|r| r.name.clone())
        .unwrap_or_default();
    let named = editor.row(entity).is_some_and(|r| r.named);
    // The header: name, id, visibility.
    ui.horizontal(|ui| {
        let (glyph, tint) = kind_glyph(editor.row(entity).map_or("", |r| r.kind.as_str()));
        let size = ui.text_style_height(&egui::TextStyle::Body);
        ui.label(RichText::new(glyph).color(tint).size(size));
        let id_text = inspector::entity_label(entity);
        let id_width = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(
                id_text.clone(),
                egui::TextStyle::Small.resolve(ui.style()),
                Color32::WHITE,
            )
            .size()
            .x
        });
        let mut text = if named { name.clone() } else { String::new() };
        let response = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text(&name)
                .desired_width(
                    (ui.available_width() - id_width - ui.spacing().item_spacing.x * 2.0).max(40.0),
                )
                .font(egui::TextStyle::Body),
        );
        if response.lost_focus() && text != name && !text.trim().is_empty() {
            editor.send(json!({"t": "rename", "e": entity, "name": text}));
            editor.record(Step::Rename {
                entity,
                old: name.clone(),
                new: text,
            });
        }
        ui.label(RichText::new(id_text).small().weak());
    });
    ui.add_space(4.0);
    if editor.selection.len() > 1 {
        ui.weak(format!(
            "{} selected; showing the first",
            editor.selection.len()
        ));
    }
    ui.add_space(4.0);
    let mut edits = Vec::new();
    let mut select = None;
    let mut remove = None;
    let mut go_to: Option<String> = None;
    let components = editor
        .inspected
        .as_ref()
        .map(|i| i.components.clone())
        .unwrap_or_default();
    egui::ScrollArea::vertical()
        .id_salt("bevy-inspector")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for component in &components {
                if component.name == "Name" {
                    continue;
                }
                let id = ui.make_persistent_id(("bevy-component", &component.name));
                let open_default = !matches!(
                    component.name.as_str(),
                    "GlobalTransform" | "TransformTreeChanged" | "InheritedVisibility" | "ViewVisibility" | "VisibilityClass" | "Aabb" | "ChildOf" | "Children"
                ) && component.reflected;
                let state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open_default);
                // Each component a card: a faint band, with room inside it
                // and between cards.
                egui::Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let header = state.show_header(ui, |ui| {
                    let label = RichText::new(&component.name).strong();
                    let label = if component.reflected { label } else { label.weak() };
                    ui.label(label).on_hover_text(component.path.clone().unwrap_or_else(|| "Not reflected: register it with #[derive(Reflect)] and #[reflect(Component)] to edit it".into()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // The game's own types: open their code.
                        // (Not one without a type name: there's nothing to look for.)
                        let ours = component
                            .path
                            .as_deref()
                            .is_some_and(|p| !p.starts_with("bevy") && !p.starts_with("core::") && !p.starts_with("alloc::"));
                        if ours
                            && ui
                                .small_button("</>")
                                .on_hover_text(if component.reflected {
                                    "Go to its code"
                                } else {
                                    "Go to its code: derive Reflect and add #[reflect(Component)] to edit it here"
                                })
                                .clicked()
                        {
                            go_to = Some(component.name.clone());
                        }
                        if component.removable {
                            let mut frame = context.frame(ui);
                            if frame.icon_button(BuiltinIcon::Close).on_hover_text("Remove").clicked() {
                                remove = Some(component.path.clone().unwrap_or_else(|| format!("#{}", component.id)));
                            }
                        }
                    });
                });
                header.body(|ui| {
                    if !component.reflected {
                        ui.weak("Not reflected, so bEd can't see inside it. To edit it here, add Reflect to its derives and #[reflect(Component)] (</> opens its code).");
                        return;
                    }
                    let Some(path) = &component.path else {
                        return;
                    };
                    let read_only = matches!(component.name.as_str(), "GlobalTransform" | "InheritedVisibility" | "ViewVisibility" | "ChildOf" | "Children" | "TransformTreeChanged");
                    let mut cx = Inspecting {
                        target: Target::Component { entity, component: path.clone() },
                        edits: &mut edits,
                        select: &mut select,
                        read_only,
                    };
                    inspector::fields_ui(ui, &component.value, "", &mut cx);
                });
                    });
                ui.add_space(6.0);
            }
            ui.add_space(8.0);
            add_component(ui, editor, entity);
        });
    if !edits.is_empty() {
        editor.apply_edits(edits);
    }
    if let Some(entity) = select {
        editor.select(vec![entity]);
    }
    if let Some(name) = go_to {
        editor.go_to_type(&name);
    }
    if let Some(component) = remove {
        editor.remove_component(entity, component);
    }
}

fn add_component(ui: &mut egui::Ui, editor: &mut BevyEditor, entity: u64) {
    let id = egui::Id::new("bevy-add-component");
    let response = ui.add_sized(
        [ui.available_width(), 24.0],
        egui::Button::new("Add Component"),
    );
    if response.clicked() && editor.types.is_empty() {
        editor.request(json!({"t": "types"}), Pending::Types);
    }
    let mut chosen = None;
    egui::Popup::from_toggle_button_response(&response)
        .id(id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(260.0);
            let search = ui.add(
                egui::TextEdit::singleline(&mut editor.add_component_filter)
                    .hint_text("Search components"),
            );
            search.request_focus();
            let filter = editor.add_component_filter.to_lowercase();
            let present: Vec<String> = editor
                .inspected
                .as_ref()
                .map(|i| i.components.iter().filter_map(|c| c.path.clone()).collect())
                .unwrap_or_default();
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    // The game's own components first.
                    let mut entries: Vec<&crate::TypeEntry> = editor
                        .types
                        .iter()
                        .filter(|t| t.insertable && !present.contains(&t.path))
                        .filter(|t| {
                            filter.is_empty()
                                || t.name.to_lowercase().contains(&filter)
                                || t.module.to_lowercase().contains(&filter)
                        })
                        .collect();
                    entries.sort_by_key(|t| (t.module.starts_with("bevy_"), t.name.to_lowercase()));
                    for entry in entries.into_iter().take(300) {
                        let response = ui
                            .selectable_label(false, &entry.name)
                            .on_hover_text(&entry.path);
                        if response.clicked() {
                            chosen = Some(entry.path.clone());
                        }
                    }
                });
        });
    if let Some(path) = chosen {
        egui::Popup::close_id(ui.ctx(), id);
        editor.add_component_filter.clear();
        editor.send(json!({"t": "insert", "e": entity, "c": path}));
        editor.record(Step::Insert {
            entity,
            component: path,
        });
    }
}

// ---------------------------------------------------------------------------
// Scene and Game views

fn views(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.selectable_value(&mut editor.view_tab, ViewTab::Scene, "Scene");
        ui.selectable_value(&mut editor.view_tab, ViewTab::Game, "Game");
        ui.selectable_value(&mut editor.view_tab, ViewTab::Split, "Both");
        ui.separator();
        if matches!(editor.view_tab, ViewTab::Game | ViewTab::Split) && editor.game_focus {
            ui.add(
                egui::Label::new(
                    RichText::new("Game has the keyboard: click outside it to release")
                        .color(Color32::from_rgb(230, 190, 80)),
                )
                .truncate(),
            );
        }
    });
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let (scene_rect, game_rect) = match editor.view_tab {
        ViewTab::Scene => (Some(rect), None),
        ViewTab::Game => (None, Some(rect)),
        ViewTab::Split => {
            let (a, b) = rect.split_left_right_at_fraction(0.5);
            (
                Some(a.shrink2(egui::vec2(1.0, 0.0))),
                Some(b.shrink2(egui::vec2(1.0, 0.0))),
            )
        }
    };
    let embedded = editor.session.as_ref().is_some_and(|s| s.embedded);
    let ppp = ui.ctx().pixels_per_point();
    let size = |r: Option<egui::Rect>| {
        r.map(|r| {
            [
                (r.width() * ppp).round().max(1.0) as u32,
                (r.height() * ppp).round().max(1.0) as u32,
            ]
        })
    };
    let scene_size = size(scene_rect);
    let game_size = if embedded { size(game_rect) } else { None };
    let views = json!({
        "t": "views",
        "scene": {"w": scene_size.map_or(0, |s| s[0]), "h": scene_size.map_or(0, |s| s[1]), "active": scene_size.is_some()},
        "game": {"w": game_size.map_or(0, |s| s[0]), "h": game_size.map_or(0, |s| s[1]), "active": game_size.is_some()},
    });
    if editor.connected() && editor.views_sent.as_ref() != Some(&views) {
        editor.send(views.clone());
        editor.views_sent = Some(views);
    }
    if let Some(rect) = scene_rect {
        editor.frame_sizes[0] = scene_size.unwrap_or([1, 1]);
        scene_view(ui, context, editor, rect);
    }
    if let Some(rect) = game_rect {
        game_view(ui, editor, rect, embedded);
    }
    if let Some(rect) = game_rect.filter(|_| editor.game_focus) {
        // A click elsewhere gives the keyboard back (not while the game
        // holds the cursor: then it can't be elsewhere), as does bEd
        // losing the focus.
        let elsewhere = ui.input(|i| i.pointer.any_pressed()) && !ui.rect_contains_pointer(rect);
        let unfocused = !ui.input(|i| i.focused);
        if elsewhere && !editor.holding_cursor || unfocused {
            release_game(editor);
        }
    }
}

/// Copies the newest frame from the game into the view's texture.
fn upload(
    ui: &egui::Ui,
    editor: &mut BevyEditor,
    view: usize,
) -> Option<(egui::TextureId, [u32; 2])> {
    let frame = editor
        .session
        .as_ref()
        .and_then(|s| s.frames[view].lock().unwrap().take());
    if let Some(frame) = frame {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.rgba,
        );
        match &mut editor.textures[view] {
            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
            None => {
                editor.textures[view] = Some(ui.ctx().load_texture(
                    format!("bevy-view-{view}"),
                    image,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
    }
    if !editor.connected() {
        return None;
    }
    editor.textures[view].as_ref().map(|t| {
        let size = t.size();
        (t.id(), [size[0] as u32, size[1] as u32])
    })
}

fn paint_frame(
    painter: &egui::Painter,
    rect: egui::Rect,
    texture: Option<(egui::TextureId, [u32; 2])>,
) {
    painter.rect_filled(rect, 0.0, Color32::from_gray(24));
    if let Some((id, _)) = texture {
        painter.image(
            id,
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

fn empty_view_text(ui: &egui::Ui, painter: &egui::Painter, rect: egui::Rect, editor: &BevyEditor) {
    let text = match editor.session.as_ref().map(|s| &s.phase) {
        None | Some(Phase::Exited(_)) => "Press ▶ to build and run the game",
        Some(Phase::Building { .. }) => "Building…",
        Some(Phase::Starting) => "Starting the game…",
        Some(Phase::Running) => "Waiting for the first frame…",
        Some(Phase::Failed(_)) => "The game isn't running: see the console",
    };
    let color = ui.visuals().weak_text_color();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = painter.layout(
        text.to_string(),
        font,
        color,
        (rect.width() - 32.0).max(40.0),
    );
    let at = rect.center() - galley.size() / 2.0;
    painter.galley(at, galley, color);
}

fn scene_view(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    editor: &mut BevyEditor,
    rect: egui::Rect,
) {
    let _ = context;
    let response = ui.interact(rect, ui.id().with("bevy-scene"), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Scene view"));
    let painter = ui.painter_at(rect);
    let texture = upload(ui, editor, 0);
    paint_frame(&painter, rect, texture);
    if texture.is_none() {
        empty_view_text(ui, &painter, rect, editor);
        return;
    }
    let projector = Projector::new(
        &editor.camera,
        Vec2::new(rect.min.x, rect.min.y),
        Vec2::new(rect.width(), rect.height()),
    );
    let dt = editor.last_frame.elapsed().as_secs_f32().min(0.1);
    editor.last_frame = Instant::now();

    // The gizmo first: it takes the drag when the pointer's on a handle.
    let mut gizmo_busy = false;
    if editor.gizmos_visible
        && let Some((entity, world)) = selected_world(editor)
    {
        let ctrl = ui.input(|i| i.modifiers.command);
        match editor
            .gizmo
            .show(&painter, &response, &projector, world, ctrl)
        {
            Outcome::Moved(next) => {
                let parent = editor
                    .inspected
                    .as_ref()
                    .map_or(Mat4::IDENTITY, |i| i.parent_global);
                let local = Trs::from_matrix(parent.inverse() * next.matrix());
                editor.send(transform_message(entity, &local));
                gizmo_busy = true;
            }
            Outcome::Finished => {
                if let Some(drag) = editor.gizmo_last_drag() {
                    let parent = editor
                        .inspected
                        .as_ref()
                        .map_or(Mat4::IDENTITY, |i| i.parent_global);
                    let old = Trs::from_matrix(parent.inverse() * drag.start_local.matrix());
                    let new = Trs::from_matrix(parent.inverse() * drag.current_world.matrix());
                    editor.record(Step::Transform { entity, old, new });
                    // Until the game's echo arrives, show it there.
                    if let Some(inspected) = editor.inspected.as_mut() {
                        inspected.global = Some(drag.current_world.matrix());
                    }
                }
                gizmo_busy = true;
            }
            Outcome::None => {
                gizmo_busy = editor.gizmo.is_dragging() || editor.gizmo.is_hovered();
            }
        }
    }

    // The camera: right drag looks (and WASD flies), middle drag pans,
    // Alt+left drag orbits, the wheel dollies.
    let (alt, delta) = ui.input(|i| (i.modifiers.alt, i.pointer.delta()));
    let delta = Vec2::new(delta.x, delta.y);
    let mut camera = editor.camera;
    if response.dragged_by(egui::PointerButton::Secondary) {
        if camera.two_d {
            camera.pan(delta, rect.height());
        } else {
            camera.look(delta);
            let fly = ui.input(|i| {
                let axis = |pos: egui::Key, neg: egui::Key| {
                    (i.key_down(pos) as i32 - i.key_down(neg) as i32) as f32
                };
                Vec3::new(
                    axis(egui::Key::D, egui::Key::A),
                    axis(egui::Key::E, egui::Key::Q),
                    axis(egui::Key::S, egui::Key::W),
                ) * if i.modifiers.shift { 3.0 } else { 1.0 }
            });
            camera.fly(fly, dt);
        }
    } else if response.dragged_by(egui::PointerButton::Middle) {
        camera.pan(delta, rect.height());
    } else if response.dragged_by(egui::PointerButton::Primary)
        && alt
        && !gizmo_busy
        && !camera.two_d
    {
        camera.orbit(delta);
    }
    if response.hovered() {
        let (scroll, flying) = ui.input(|i| {
            (
                i.smooth_scroll_delta.y,
                i.pointer.button_down(egui::PointerButton::Secondary),
            )
        });
        if scroll != 0.0 {
            if flying {
                camera.speed = (camera.speed * (1.0 + scroll * 0.002)).clamp(0.2, 500.0);
            } else {
                let at = response.hover_pos().map_or(Vec2::ZERO, |p| {
                    Vec2::new(p.x - rect.center().x, p.y - rect.center().y)
                        * ui.ctx().pixels_per_point()
                });
                camera.dolly(scroll, at);
            }
        }
    }
    editor.camera = camera;

    // A click picks what's under the pointer.
    if response.clicked_by(egui::PointerButton::Primary)
        && !gizmo_busy
        && let Some(pos) = response.interact_pointer_pos()
    {
        let ppp = ui.ctx().pixels_per_point();
        let x = (pos.x - rect.min.x) * ppp;
        let y = (pos.y - rect.min.y) * ppp;
        let add = ui.input(|i| i.modifiers.command || i.modifiers.shift);
        editor.request(json!({"t": "pick", "x": x, "y": y}), Pending::Pick { add });
    }
    if response.double_clicked() {
        focus_selection(editor);
    }
    // Assets dropped into the scene, where they land on the ground.
    if let Some(payload) = response.dnd_release_payload::<Payload>()
        && let (Payload::Asset(path), Some(pos)) = (&*payload, response.hover_pos())
    {
        let point = projector.ground(Vec2::new(pos.x, pos.y));
        editor.request(
            json!({"t": "spawn_asset", "path": path, "translation": [point.x, point.y, point.z]}),
            Pending::Select,
        );
    }
    if response
        .dnd_hover_payload::<Payload>()
        .is_some_and(|p| matches!(*p, Payload::Asset(_)))
    {
        painter.rect_stroke(
            rect.shrink(2.0),
            4.0,
            egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
            egui::StrokeKind::Inside,
        );
    }
    // Hints, and an axis widget in the corner.
    axes(&painter, &projector, rect);
    scene_tools(ui, editor, rect);
    painter.text(
        rect.left_bottom() + egui::vec2(8.0, -8.0),
        egui::Align2::LEFT_BOTTOM,
        if editor.camera.two_d {
            "Drag right/middle: pan · Wheel: zoom · F: frame"
        } else {
            "Right-drag look · WASD fly · Middle pan · Alt orbit · F frame"
        },
        egui::FontId::proportional(11.0),
        Color32::from_white_alpha(110),
    );
}

impl BevyEditor {
    fn gizmo_last_drag(&self) -> Option<gizmo::Drag> {
        self.gizmo.last_drag
    }
}

/// The Scene view's tools, over its top-left corner: the gizmo's mode and
/// space, snapping, the grid, gizmos, and 2D.
fn scene_tools(ui: &mut egui::Ui, editor: &mut BevyEditor, rect: egui::Rect) {
    // Two groups: side by side when both fit, else the second under the
    // first. Their text never wraps.
    let area = egui::Rect::from_min_max(
        rect.min + egui::vec2(8.0, 8.0),
        rect.max - egui::vec2(8.0, 8.0),
    );
    let group = |ui: &mut egui::Ui, at: egui::Pos2, salt: &str| {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(salt)
                .max_rect(egui::Rect::from_min_max(
                    at,
                    egui::pos2(at.x.max(area.right()) + 400.0, area.bottom()),
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        child.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        child
    };
    let mut first = group(ui, area.min, "bevy-scene-tools");
    let ui_first = &mut first;
    let back = Color32::from_black_alpha(150);
    let first_rect = egui::Frame::NONE
        .fill(back)
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(4, 2))
        .show(ui_first, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (mode, glyph, tip) in [
                (gizmo::Mode::Move, "✥", "Move (W)"),
                (gizmo::Mode::Rotate, "⟳", "Rotate (E)"),
                (gizmo::Mode::Scale, "⤢", "Scale (R)"),
            ] {
                if ui
                    .selectable_label(editor.gizmo.mode == mode, glyph)
                    .on_hover_text(tip)
                    .clicked()
                {
                    editor.gizmo.mode = mode;
                }
            }
            let space = match editor.gizmo.space {
                gizmo::Space::World => "World",
                gizmo::Space::Local => "Local",
            };
            if ui
                .selectable_label(false, space)
                .on_hover_text("Which axes the gizmo uses")
                .clicked()
            {
                editor.gizmo.space = match editor.gizmo.space {
                    gizmo::Space::World => gizmo::Space::Local,
                    gizmo::Space::Local => gizmo::Space::World,
                };
            }
            ui.toggle_value(&mut editor.gizmo.snap, "Snap")
                .on_hover_text("Moves by 0.5, turns by 15°, scales by 0.1 (Ctrl inverts)");
        })
        .response
        .rect;
    let width_id = egui::Id::new("bevy-scene-tools-second");
    let second_width: f32 = ui.data(|d| d.get_temp(width_id)).unwrap_or(160.0);
    let at = if first_rect.right() + 6.0 + second_width <= area.right() {
        egui::pos2(first_rect.right() + 6.0, first_rect.top())
    } else {
        egui::pos2(area.left(), first_rect.bottom() + 6.0)
    };
    let mut second = group(ui, at, "bevy-scene-tools-2");
    let second_rect = egui::Frame::NONE
        .fill(back)
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(4, 2))
        .show(&mut second, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut grid = editor.grid;
            if ui.toggle_value(&mut grid, "Grid").changed() {
                editor.grid = grid;
                editor.camera_sent = None;
            }
            let mut gizmos = editor.gizmos_visible;
            if ui
                .toggle_value(&mut gizmos, "Gizmos")
                .on_hover_text("The grid, the selection and the handles")
                .changed()
            {
                editor.gizmos_visible = gizmos;
                editor.camera_sent = None;
            }
            let mut two_d = editor.camera.two_d;
            if ui
                .toggle_value(&mut two_d, "2D")
                .on_hover_text("An orthographic camera looking down Z, for 2D games")
                .changed()
            {
                editor.camera.two_d = two_d;
                editor.camera_user_set = true;
            }
        })
        .response
        .rect;
    ui.data_mut(|d| d.insert_temp(width_id, second_rect.width()));
}

fn selected_world(editor: &BevyEditor) -> Option<(u64, Trs)> {
    let inspected = editor.inspected.as_ref()?;
    if editor.selection.first() != Some(&inspected.entity) {
        return None;
    }
    // Only what has a Transform moves.
    if !inspected.components.iter().any(|c| c.name == "Transform") {
        return None;
    }
    Some((inspected.entity, Trs::from_matrix(inspected.global?)))
}

fn axes(painter: &egui::Painter, projector: &Projector, rect: egui::Rect) {
    let center = egui::pos2(rect.right() - 40.0, rect.top() + 40.0);
    let view = projector.clip_from_world;
    let _ = view;
    let to_view = |axis: Vec3| {
        // The axis's direction on screen, from the camera's rotation.
        let a = projector.to_screen(projector.eye + projector.forward * 10.0);
        let b = projector.to_screen(projector.eye + projector.forward * 10.0 + axis);
        match (a, b) {
            (Some(a), Some(b)) => (b - a).normalize_or_zero(),
            _ => Vec2::ZERO,
        }
    };
    for (axis, label, color) in [
        (Vec3::X, "X", Color32::from_rgb(232, 72, 85)),
        (Vec3::Y, "Y", Color32::from_rgb(120, 200, 70)),
        (Vec3::Z, "Z", Color32::from_rgb(70, 140, 240)),
    ] {
        let d = to_view(axis) * 22.0;
        let end = center + egui::vec2(d.x, d.y);
        painter.line_segment([center, end], egui::Stroke::new(2.0, color));
        painter.text(
            end + egui::vec2(d.x, d.y) * 0.25,
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(10.0),
            color,
        );
    }
}

fn game_view(ui: &mut egui::Ui, editor: &mut BevyEditor, rect: egui::Rect, embedded: bool) {
    let response = ui.interact(rect, ui.id().with("bevy-game"), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Game view"));
    let painter = ui.painter_at(rect);
    if !embedded && editor.session.as_ref().is_some_and(|s| s.is_live()) {
        painter.rect_filled(rect, 0.0, Color32::from_gray(24));
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "The game is in its own window",
            egui::FontId::proportional(15.0),
            ui.visuals().weak_text_color(),
        );
        return;
    }
    let texture = upload(ui, editor, 1);
    paint_frame(&painter, rect, texture);
    if texture.is_none() {
        empty_view_text(ui, &painter, rect, editor);
        return;
    }
    if editor.game_focus {
        painter.rect_stroke(
            rect.shrink(1.0),
            0.0,
            egui::Stroke::new(2.0, Color32::from_rgb(230, 190, 80)),
            egui::StrokeKind::Inside,
        );
        let hint = "Shift+Esc gives the mouse and keyboard back";
        let at = rect.center_top() + egui::vec2(0.0, 8.0);
        let galley = painter.layout_no_wrap(
            hint.into(),
            egui::FontId::proportional(11.0),
            Color32::from_white_alpha(200),
        );
        let back = egui::Rect::from_center_size(
            at + egui::vec2(0.0, galley.size().y / 2.0),
            galley.size() + egui::vec2(12.0, 4.0),
        );
        painter.rect_filled(back, 4.0, Color32::from_black_alpha(140));
        painter.galley(back.min + egui::vec2(6.0, 2.0), galley, Color32::WHITE);
        // A hidden cursor stays hidden over the game.
        if !editor.game_cursor.1 && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
    }
    if response.clicked() && !editor.game_focus {
        editor.game_focus = true;
        editor.send(json!({"t": "input", "events": [{"k": "focus", "on": true}]}));
        return;
    }
    if !editor.game_focus {
        if response.hovered() {
            painter.text(
                rect.center_bottom() + egui::vec2(0.0, -12.0),
                egui::Align2::CENTER_BOTTOM,
                "Click to play",
                egui::FontId::proportional(12.0),
                Color32::from_white_alpha(150),
            );
        }
        return;
    }
    forward_input(ui, editor, rect);
}

pub(crate) fn release_game(editor: &mut BevyEditor) {
    editor.game_focus = false;
    let mut events = Vec::new();
    for (pressed, code) in [
        (editor.game_modifiers.shift, "ShiftLeft"),
        (editor.game_modifiers.ctrl, "ControlLeft"),
        (editor.game_modifiers.alt, "AltLeft"),
    ] {
        if pressed {
            events.push(json!({"k": "key", "code": code, "down": false}));
        }
    }
    // Whatever's held is let go: a key down as the focus left would stay
    // down in the game forever (a camera that never stops moving).
    for held in editor.held.drain() {
        if let Some(code) = held.strip_prefix("k:") {
            events.push(json!({"k": "key", "code": code, "down": false}));
        } else if let Some(b) = held.strip_prefix("b:").and_then(|b| b.parse::<u64>().ok()) {
            events.push(json!({"k": "button", "b": b, "down": false}));
        }
    }
    editor.game_modifiers = egui::Modifiers::NONE;
    editor.pointer_in_game = false;
    // The cursor leaves the game too: one left resting at its edge would
    // keep an edge-scrolling camera moving.
    events.push(json!({"k": "leave"}));
    events.push(json!({"k": "focus", "on": false}));
    editor.send(json!({"t": "input", "events": events}));
}

/// Mouse and keys over the Game view go to the game, in its pixels.
fn forward_input(ui: &mut egui::Ui, editor: &mut BevyEditor, rect: egui::Rect) {
    let ppp = ui.ctx().pixels_per_point();
    let to_game = |p: egui::Pos2| ((p.x - rect.min.x) * ppp, (p.y - rect.min.y) * ppp);
    let mut events = Vec::new();
    let (raw, modifiers) = ui.input(|i| (i.events.clone(), i.modifiers));
    // Shift+Esc always gets out.
    if raw.iter().any(|e| {
        matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, modifiers, .. } if modifiers.shift)
    }) {
        release_game(editor);
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))));
        return;
    }
    let locked = editor.holding_cursor && editor.game_cursor.0 == "locked";
    for event in raw {
        match event {
            // A locked cursor doesn't move; the game gets raw motion.
            egui::Event::PointerMoved(_) if locked => {}
            egui::Event::PointerMoved(p) if rect.contains(p) || editor.holding_cursor => {
                let p = p.clamp(rect.min, rect.max - egui::vec2(1.0, 1.0));
                let (x, y) = to_game(p);
                editor.pointer_in_game = true;
                events.push(json!({"k": "move", "x": x, "y": y}));
            }
            egui::Event::PointerMoved(_) if editor.pointer_in_game => {
                editor.pointer_in_game = false;
                events.push(json!({"k": "leave"}));
            }
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } if rect.contains(pos) || !pressed || editor.holding_cursor => {
                let b = match button {
                    egui::PointerButton::Primary => 0,
                    egui::PointerButton::Secondary => 1,
                    egui::PointerButton::Middle => 2,
                    egui::PointerButton::Extra1 => 3,
                    egui::PointerButton::Extra2 => 4,
                };
                if pressed {
                    editor.held.insert(format!("b:{b}"));
                } else {
                    editor.held.remove(&format!("b:{b}"));
                }
                events.push(json!({"k": "button", "b": b, "down": pressed}));
            }
            egui::Event::MouseWheel { delta, unit, .. } => {
                let scale = match unit {
                    egui::MouseWheelUnit::Point => ppp,
                    egui::MouseWheelUnit::Line => 40.0,
                    egui::MouseWheelUnit::Page => 400.0,
                };
                events.push(json!({"k": "wheel", "x": delta.x * scale, "y": delta.y * scale}));
            }
            egui::Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                ..
            } => {
                if let Some(code) = key_code(physical_key.unwrap_or(key)) {
                    if pressed {
                        editor.held.insert(format!("k:{code}"));
                    } else {
                        editor.held.remove(&format!("k:{code}"));
                    }
                    events
                        .push(json!({"k": "key", "code": code, "down": pressed, "repeat": repeat}));
                }
            }
            egui::Event::Text(text) => {
                events
                    .push(json!({"k": "key", "code": "Unidentified", "down": true, "text": text}));
                events.push(json!({"k": "key", "code": "Unidentified", "down": false}));
            }
            egui::Event::PointerGone => {
                editor.pointer_in_game = false;
                events.push(json!({"k": "leave"}));
            }
            _ => {}
        }
    }
    for (now, before, code) in [
        (modifiers.shift, editor.game_modifiers.shift, "ShiftLeft"),
        (modifiers.ctrl, editor.game_modifiers.ctrl, "ControlLeft"),
        (modifiers.alt, editor.game_modifiers.alt, "AltLeft"),
    ] {
        if now != before {
            events.push(json!({"k": "key", "code": code, "down": now}));
        }
    }
    editor.game_modifiers = modifiers;
    if !events.is_empty() {
        editor.send(json!({"t": "input", "events": events}));
    }
    // The game has the keys: nothing else in bEd acts on them.
    ui.input_mut(|i| {
        i.events
            .retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
    });
}

/// egui's key as Bevy's `KeyCode` variant name.
fn key_code(key: egui::Key) -> Option<&'static str> {
    use egui::Key::*;
    Some(match key {
        A => "KeyA",
        B => "KeyB",
        C => "KeyC",
        D => "KeyD",
        E => "KeyE",
        F => "KeyF",
        G => "KeyG",
        H => "KeyH",
        I => "KeyI",
        J => "KeyJ",
        K => "KeyK",
        L => "KeyL",
        M => "KeyM",
        N => "KeyN",
        O => "KeyO",
        P => "KeyP",
        Q => "KeyQ",
        R => "KeyR",
        S => "KeyS",
        T => "KeyT",
        U => "KeyU",
        V => "KeyV",
        W => "KeyW",
        X => "KeyX",
        Y => "KeyY",
        Z => "KeyZ",
        Num0 => "Digit0",
        Num1 => "Digit1",
        Num2 => "Digit2",
        Num3 => "Digit3",
        Num4 => "Digit4",
        Num5 => "Digit5",
        Num6 => "Digit6",
        Num7 => "Digit7",
        Num8 => "Digit8",
        Num9 => "Digit9",
        ArrowUp => "ArrowUp",
        ArrowDown => "ArrowDown",
        ArrowLeft => "ArrowLeft",
        ArrowRight => "ArrowRight",
        Space => "Space",
        Enter => "Enter",
        Escape => "Escape",
        Tab => "Tab",
        Backspace => "Backspace",
        Delete => "Delete",
        Insert => "Insert",
        Home => "Home",
        End => "End",
        PageUp => "PageUp",
        PageDown => "PageDown",
        Minus => "Minus",
        Equals => "Equal",
        Comma => "Comma",
        Period => "Period",
        Slash => "Slash",
        Backslash => "Backslash",
        Semicolon => "Semicolon",
        Quote => "Quote",
        Backtick => "Backquote",
        OpenBracket => "BracketLeft",
        CloseBracket => "BracketRight",
        F1 => "F1",
        F2 => "F2",
        F3 => "F3",
        F4 => "F4",
        F5 => "F5",
        F6 => "F6",
        F7 => "F7",
        F8 => "F8",
        F9 => "F9",
        F10 => "F10",
        F11 => "F11",
        F12 => "F12",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Console and assets

fn bottom(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut editor.bottom_tab, BottomTab::Console, "Console");
        ui.selectable_value(&mut editor.bottom_tab, BottomTab::Assets, "Assets");
        let pending = editor.changes().iter().filter(|c| !editor.is_written(c)).count();
        let label = if pending > 0 { format!("Changes {pending}") } else { "Changes".to_string() };
        ui.selectable_value(&mut editor.bottom_tab, BottomTab::Changes, label)
            .on_hover_text("What you changed in the running game, to write into your code");
        ui.separator();
        match editor.bottom_tab {
            BottomTab::Console => {
                let counts = editor.console.iter().fold([0usize; 4], |mut c, line| {
                    c[level_index(line.level)] += 1;
                    c
                });
                for (i, label) in ["Errors", "Warnings", "Info", "Debug"].iter().enumerate() {
                    let text = format!("{label} {}", counts[i]);
                    ui.toggle_value(&mut editor.console_levels[i], text);
                }
                ui.add(
                    egui::TextEdit::singleline(&mut editor.console_filter)
                        .hint_text("Filter")
                        .desired_width(160.0),
                );
                if ui.small_button("Clear").clicked() {
                    editor.console.clear();
                }
            }
            BottomTab::Changes => {
                let changes = editor.changes();
                if ui
                    .add_enabled(!changes.is_empty(), egui::Button::new("Write all to code").small())
                    .on_hover_text("Each change goes into the Rust code it came from, where the code writes it down")
                    .clicked()
                {
                    let unwritten: Vec<_> = changes.into_iter().filter(|c| !editor.is_written(c)).collect();
                    for change in &unwritten {
                        editor.write_change(change);
                    }
                }
                ui.weak("Changes live in the running game until written to code");
            }
            BottomTab::Assets => {
                if ui.small_button("Refresh").clicked() {
                    editor.assets_at = None;
                }
                ui.weak("Drag into the Scene view to place · double-click a scene to load it");
            }
        }
    });
    ui.separator();
    match editor.bottom_tab {
        BottomTab::Console => console(ui, editor),
        BottomTab::Assets => assets(ui, context, editor),
        BottomTab::Changes => changes_ui(ui, editor),
    }
}

fn changes_ui(ui: &mut egui::Ui, editor: &mut BevyEditor) {
    let changes = editor.changes();
    if changes.is_empty() {
        ui.weak(
            "Nothing changed yet. Edit a value in the inspector or move something in the Scene view: \
             each change is listed here, to write into your code or put back.",
        );
        return;
    }
    let mut write = None;
    let mut revert = None;
    let mut go = None;
    egui::ScrollArea::vertical()
        .id_salt("bevy-changes")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for change in &changes {
                let written = editor.is_written(change);
                ui.horizontal(|ui| {
                    if written {
                        ui.label(RichText::new("✓").color(Color32::from_rgb(120, 200, 110)))
                            .on_hover_text("Written into the code");
                    } else {
                        ui.label(RichText::new("●").color(Color32::from_rgb(230, 190, 80)))
                            .on_hover_text("Only in the running game");
                    }
                    ui.label(RichText::new(&change.owner).strong());
                    ui.label(&change.what);
                    match change.kind {
                        crate::changes::Kind::Field { .. } => {
                            ui.weak(format!(
                                "{}  →  {}",
                                crate::changes::show_value(&change.old),
                                crate::changes::show_value(&change.new)
                            ));
                        }
                        crate::changes::Kind::Transform { .. } => {
                            ui.weak("moved");
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Revert")
                            .on_hover_text("Put it back in the game")
                            .clicked()
                        {
                            revert = Some(change.clone());
                        }
                        if ui
                            .small_button(if written {
                                "Write again"
                            } else {
                                "Write to code"
                            })
                            .clicked()
                        {
                            write = Some(change.clone());
                        }
                        if let crate::changes::Kind::Field { ty, .. } = &change.kind {
                            if ui
                                .small_button("</>")
                                .on_hover_text("Go to the type")
                                .clicked()
                            {
                                go = Some(ty.clone());
                            }
                        }
                    });
                });
            }
        });
    if let Some(change) = write {
        editor.write_change(&change);
    }
    if let Some(change) = revert {
        editor.revert_change(&change);
    }
    if let Some(ty) = go {
        editor.go_to_type(&ty);
    }
}

fn level_index(level: Level) -> usize {
    match level {
        Level::Error => 0,
        Level::Warning => 1,
        Level::Info | Level::Plain => 2,
        Level::Debug | Level::Trace => 3,
    }
}

fn console(ui: &mut egui::Ui, editor: &mut BevyEditor) {
    let filter = editor.console_filter.to_lowercase();
    let levels = editor.console_levels;
    let shown: Vec<usize> = editor
        .console
        .iter()
        .enumerate()
        .filter(|(_, line)| levels[level_index(line.level)])
        .filter(|(_, line)| filter.is_empty() || line.text.to_lowercase().contains(&filter))
        .map(|(i, _)| i)
        .collect();
    let mut open = None;
    let font = egui::FontId::monospace(12.0);
    let row_height = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
    egui::ScrollArea::both()
        .id_salt("bevy-console")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, shown.len(), |ui, range| {
            for &i in &shown[range] {
                let line = &editor.console[i];
                let color = match line.level {
                    Level::Error => Color32::from_rgb(240, 100, 95),
                    Level::Warning => Color32::from_rgb(230, 190, 80),
                    Level::Debug | Level::Trace => ui.visuals().weak_text_color(),
                    _ => ui.visuals().text_color(),
                };
                let prefix = match line.source {
                    Source::Build => "cargo ",
                    Source::Game => "",
                    Source::Editor => "bEd   ",
                };
                let first = line.text.lines().next().unwrap_or("");
                let more = line.text.lines().count() > 1;
                let text = format!("{prefix}{first}{}", if more { "  …" } else { "" });
                let label = egui::Label::new(RichText::new(text).font(font.clone()).color(color))
                    .sense(Sense::click())
                    .wrap_mode(egui::TextWrapMode::Extend);
                let response = ui.add(label);
                let response = if more {
                    response.on_hover_text(RichText::new(&line.text).monospace())
                } else {
                    response
                };
                if response.clicked()
                    && let Some((path, l, c)) = &line.location
                {
                    open = Some((path.clone(), Some((*l, *c))));
                }
                if line.location.is_some() && response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                response.context_menu(|ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(line.text.clone());
                        ui.close();
                    }
                });
            }
        });
    if let Some((path, line)) = open {
        let path = if path.is_relative() {
            editor
                .project()
                .map_or(path.clone(), |p| p.root.join(&path))
        } else {
            path
        };
        editor.open_requests.push((path, line));
    }
}

fn assets(ui: &mut egui::Ui, context: &UiContext<'_>, editor: &mut BevyEditor) {
    let _ = context;
    let Some(game) = editor
        .project()
        .and_then(|p| p.games.get(editor.game))
        .cloned()
    else {
        return;
    };
    let folder = game.dir.join("assets");
    if editor
        .assets_at
        .is_none_or(|at| at.elapsed() > Duration::from_secs(5))
    {
        editor.assets = scan_assets(&folder);
        editor.assets_at = Some(Instant::now());
    }
    if editor.assets.is_empty() {
        ui.weak(format!("No assets folder at {}", folder.display()));
        return;
    }
    let mut toggle = None;
    let mut load = None;
    let mut open = None;
    egui::ScrollArea::vertical()
        .id_salt("bevy-assets")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut hidden_below: Option<usize> = None;
            for entry in &editor.assets {
                if let Some(depth) = hidden_below {
                    if entry.depth > depth {
                        continue;
                    }
                    hidden_below = None;
                }
                let open_folder = editor.assets_expanded.contains(&entry.path);
                if entry.folder && !open_folder {
                    hidden_below = Some(entry.depth);
                }
                let name = entry
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let (glyph, color) = asset_glyph(&entry.path, entry.folder, open_folder);
                let response = ui
                    .horizontal(|ui| {
                        ui.add_space(entry.depth as f32 * 14.0);
                        ui.label(RichText::new(glyph).color(color));
                        ui.add(
                            egui::Label::new(name)
                                .sense(Sense::click_and_drag())
                                .selectable(false),
                        )
                    })
                    .inner;
                if entry.folder {
                    if response.clicked() {
                        toggle = Some(entry.path.clone());
                    }
                    continue;
                }
                response.dnd_set_drag_payload(Payload::Asset(entry.relative.clone()));
                if response.double_clicked() {
                    if entry.relative.ends_with(".scn.ron")
                        || entry.relative.ends_with(".glb")
                        || entry.relative.ends_with(".gltf")
                    {
                        load = Some(entry.relative.clone());
                    } else {
                        open = Some(entry.path.clone());
                    }
                }
                response.on_hover_text(&entry.relative).context_menu(|ui| {
                    if ui.button("Place in scene").clicked() {
                        load = Some(entry.relative.clone());
                        ui.close();
                    }
                    if ui.button("Open in bEd").clicked() {
                        open = Some(entry.path.clone());
                        ui.close();
                    }
                    if ui.button("Copy asset path").clicked() {
                        ui.ctx().copy_text(entry.relative.clone());
                        ui.close();
                    }
                });
            }
        });
    if let Some(path) = toggle
        && !editor.assets_expanded.remove(&path)
    {
        editor.assets_expanded.insert(path);
    }
    if let Some(path) = load {
        let target = editor.camera.pivot;
        editor.request(
            json!({"t": "spawn_asset", "path": path, "translation": [target.x, if editor.camera.two_d { target.y } else { 0.0 }, if editor.camera.two_d { 0.0 } else { target.z }]}),
            Pending::Select,
        );
    }
    if let Some(path) = open {
        editor.open_requests.push((path, None));
    }
}

fn asset_glyph(path: &Path, folder: bool, open: bool) -> (&'static str, Color32) {
    if folder {
        return (
            if open { "▾ 📂" } else { "▸ 📁" },
            Color32::from_rgb(220, 190, 110),
        );
    }
    let name = path.to_string_lossy().to_lowercase();
    if name.ends_with(".scn.ron") || name.ends_with(".scn") {
        ("❖", Color32::from_rgb(120, 210, 140))
    } else if [".glb", ".gltf", ".obj", ".stl"]
        .iter()
        .any(|e| name.ends_with(e))
    {
        ("■", Color32::from_rgb(130, 180, 240))
    } else if [
        ".png", ".jpg", ".jpeg", ".webp", ".ktx2", ".dds", ".tga", ".bmp", ".hdr", ".exr",
    ]
    .iter()
    .any(|e| name.ends_with(e))
    {
        ("🖼", Color32::from_rgb(200, 150, 240))
    } else if [".ogg", ".wav", ".mp3", ".flac"]
        .iter()
        .any(|e| name.ends_with(e))
    {
        ("♪", Color32::from_rgb(240, 160, 120))
    } else if name.ends_with(".wgsl") {
        ("✦", Color32::from_rgb(240, 210, 100))
    } else if [".ttf", ".otf"].iter().any(|e| name.ends_with(e)) {
        ("A", Color32::from_rgb(200, 200, 200))
    } else {
        ("·", Color32::from_rgb(160, 160, 160))
    }
}

fn scan_assets(folder: &Path) -> Vec<AssetEntry> {
    fn walk(folder: &Path, root: &Path, depth: usize, out: &mut Vec<AssetEntry>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort_by_key(|p| {
            (
                !p.is_dir(),
                p.file_name().map(|n| n.to_string_lossy().to_lowercase()),
            )
        });
        for path in entries {
            if out.len() > 5000 {
                return;
            }
            let relative = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if relative.ends_with(".meta") {
                continue;
            }
            let folder = path.is_dir();
            out.push(AssetEntry {
                path: path.clone(),
                relative,
                depth,
                folder,
            });
            if folder {
                walk(&path, root, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(folder, folder, 0, &mut out);
    out
}
