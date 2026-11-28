//! Quick Definition (IntelliJ's Ctrl+Shift+I): the definition of the name
//! at the caret, read where it is and shown over the editor, without going
//! there; Open goes there.
use super::Location;
use bedtime_ui::{UiContext, egui, layouts::ModalAppExt as _, theme::color};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, Handler,
    PathOptions,
};
use bevy::prelude::*;
use std::path::PathBuf;

pub struct QuickDefinition;
impl Action for QuickDefinition {
    const KEY: &'static str = "code.quick_definition";
    const LABEL: &'static str = "Quick Definition";
}

/// Lines shown from the definition on.
const LINES: usize = 30;

#[derive(Resource, Default)]
pub(super) struct Shown {
    /// The definition's file, its line (from 0), and its lines from a
    /// little before.
    found: Option<(PathBuf, u32, u32, Vec<String>, usize)>,
    open: Option<(PathBuf, u32, u32)>,
    surface: Option<Entity>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<Shown>()
        .add_action_handler::<QuickDefinition>(Handler::new(ask).available_when(|world, panel| {
            panel.is_some_and(|panel| world.get::<crate::EditorPanel>(panel).is_some())
        }))
        .add_modal(draw)
        .add_systems(Update, open_chosen);
}

fn ask(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    let byte = world
        .get::<crate::EditorPanel>(panel)
        .ok_or("No editor is focused")?
        .view
        .selection()
        .head();
    super::documents::quick_definition(world, panel, byte)
}

/// The answer came: its first place, read from disk.
pub(super) fn show(world: &mut World, result: Result<Vec<Location>, String>) {
    let shown = result.and_then(|locations| {
        let location = locations.first().ok_or("No definition found")?;
        let path = location.uri.path();
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let line = location.range.start.line as usize;
        // Its doc comment and annotations a few lines above, if there.
        let from = line.saturating_sub(3);
        let lines: Vec<String> = text.lines().skip(from).take(LINES).map(str::to_owned).collect();
        Ok((path, location.range.start.line, location.range.start.character, lines, line - from))
    });
    match shown {
        Ok(found) => {
            let mut state = world.resource_mut::<Shown>();
            state.found = Some(found);
            state.surface = None;
        }
        Err(error) => world
            .bedtime_mut()
            .notify(bedtime_workbench::Notification::warning(format!("Quick Definition: {error}"))),
    }
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut state = world.resource_mut::<Shown>();
    let Some((path, line, column, lines, at)) = state.found.clone() else {
        return false;
    };
    if *state.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("quick-definition", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(320.0, 860.0);
    let area = egui::Modal::default_area(id.with("area"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.12));
    let palette = &context.theme.palette;
    let mut close = false;
    let mut open = false;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                ui.label(egui::RichText::new(format!("{name}:{}", line + 1)).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if ui.button("Open").on_hover_text("Go there (Enter)").clicked() {
                        open = true;
                    }
                });
            });
            ui.separator();
            let font = egui::FontId::monospace(context.metrics.font_size);
            egui::ScrollArea::both()
                .max_height(screen.height() * 0.6)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                for (index, text) in lines.iter().enumerate() {
                    let ink = if index == at { color(palette.text) } else { color(palette.muted) };
                    let row = ui.add(
                        egui::Label::new(egui::RichText::new(text).font(font.clone()).color(ink))
                            .extend()
                            .selectable(true),
                    );
                    if index == at {
                        ui.painter().rect_filled(
                            row.rect.expand2(egui::vec2(4.0, 0.0)),
                            2.0,
                            color(palette.accent).gamma_multiply(0.12),
                        );
                    }
                }
            });
        });
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) || shown.should_close() {
        close = true;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        open = true;
    }
    if open {
        state.open = Some((path, line, column));
        close = true;
    }
    if close {
        state.found = None;
    }
    true
}

fn open_chosen(world: &mut World) {
    let Some((path, line, column)) = world.resource_mut::<Shown>().open.take() else {
        return;
    };
    let options = PathOptions {
        line: Some((line, column)),
        ..default()
    };
    let _ = world.bedtime_mut().open_path(&path, options);
}
