//! Notifications: the last ones (`Notifications`), newest first, with how
//! long ago each came, to read what went by too fast in the status bar.
use crate::{Action, ActionAppExt as _, ActionInvocation, ActionResult, Handler, Notification, NotificationLevel, Notifications};
use bedtime_ui::{UiContext, egui, layouts::ModalAppExt as _, theme::color};
use bevy::prelude::*;

/// The notifications that came, newest first.
pub struct ShowNotifications;
impl Action for ShowNotifications {
    const KEY: &'static str = "view.notifications";
    const LABEL: &'static str = "Notifications";
}

#[derive(Resource, Default)]
struct Shown {
    open: bool,
    surface: Option<Entity>,
    clear: bool,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Shown>()
        .add_action_handler::<ShowNotifications>(Handler::new(open))
        .add_modal(draw)
        .add_systems(Update, clear);
}

fn open(world: &mut World, _: ActionInvocation) -> ActionResult {
    let mut shown = world.resource_mut::<Shown>();
    shown.open = true;
    shown.surface = None;
    Ok(())
}

fn clear(world: &mut World) {
    if std::mem::take(&mut world.resource_mut::<Shown>().clear) {
        world.insert_resource(Notifications::default());
    }
}

fn ago(at: std::time::Instant) -> String {
    let seconds = at.elapsed().as_secs();
    match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let shown = world.resource::<Shown>();
    if !shown.open {
        return false;
    }
    if shown.surface.is_some_and(|surface| surface != context.surface) {
        return false;
    }
    world.resource_mut::<Shown>().surface = Some(context.surface);
    let list: Vec<Notification> = world
        .get_resource::<Notifications>()
        .map(|n| n.iter().rev().cloned().collect())
        .unwrap_or_default();
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("notifications", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(280.0, 720.0);
    let area = egui::Modal::default_area(id.with("area")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, screen.height() * 0.1),
    );
    let palette = &context.theme.palette;
    let mut close = false;
    let mut clear = false;
    let response = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Notifications").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if !list.is_empty() && ui.button("Clear").clicked() {
                        clear = true;
                    }
                });
            });
            ui.separator();
            if list.is_empty() {
                ui.weak("Nothing yet.");
                return;
            }
            egui::ScrollArea::vertical()
                .max_height(screen.height() * 0.6)
                .show(ui, |ui| {
                    for notification in &list {
                        let (mark, ink) = match notification.level {
                            NotificationLevel::Info => ("●", color(palette.accent)),
                            NotificationLevel::Warning => ("▲", color(palette.warning)),
                            NotificationLevel::Error => ("■", color(palette.error)),
                        };
                        ui.horizontal_top(|ui| {
                            ui.colored_label(ink, mark);
                            ui.add(
                                egui::Label::new(egui::RichText::new(&notification.text))
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            ui.weak(ago(notification.at));
                        });
                        ui.add_space(4.0);
                    }
                });
        });
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) || response.should_close() {
        close = true;
    }
    let mut shown = world.resource_mut::<Shown>();
    shown.clear |= clear;
    if close {
        shown.open = false;
    }
    true
}
