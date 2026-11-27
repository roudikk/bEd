//! Something shown beside an editor's code, inside its own tab, as IntelliJ
//! shows a Compose file's previews: a split editor with Code, Split and
//! Design at its top right. Another plugin puts an [`EditorAside`] on an
//! editor panel and draws its side; the editor lays the two out, with a
//! divider to drag between them.
use bedtime_ui::{BuiltinIcon, UiContext, egui};
use bevy::prelude::*;

/// How an editor with an aside shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
pub enum AsideMode {
    /// The code alone.
    Code,
    /// The code and the aside side by side.
    #[default]
    Split,
    /// The aside alone.
    Design,
}

/// On an editor panel: draw `draw` beside its code. Who adds it keeps it
/// while it applies (a file with previews) and removes it after.
#[derive(Component, Clone)]
pub struct EditorAside {
    /// What the aside is, for the switch's tooltips ("Preview").
    pub label: &'static str,
    /// Draws the aside in the `Ui` it's given, for the editor `Entity`.
    pub draw: fn(&mut egui::Ui, &mut World, &UiContext<'_>, Entity),
    pub mode: AsideMode,
    /// The code's share of the width, in Split.
    pub split: f32,
}

impl EditorAside {
    pub fn new(label: &'static str, draw: fn(&mut egui::Ui, &mut World, &UiContext<'_>, Entity)) -> Self {
        Self {
            label,
            draw,
            mode: AsideMode::Split,
            split: 0.5,
        }
    }
}

/// The width the switch takes at the aside's top right: an aside's own
/// toolbar leaves this much room there.
pub const ASIDE_SWITCH_WIDTH: f32 = 3.0 * 26.0 + 12.0;

/// Lay out an editor with an aside: the code drawn by `code`, the aside by
/// its own function, and the switch over them at the top right.
pub(super) fn draw_with_aside(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    panel: Entity,
    code: impl FnOnce(&mut egui::Ui, &mut World),
) {
    let Some(aside) = world.get::<EditorAside>(panel).cloned() else {
        code(ui, world);
        return;
    };
    let full = ui.available_rect_before_wrap();
    let divider = 5.0;
    let (code_rect, side_rect) = match aside.mode {
        AsideMode::Code => (Some(full), None),
        AsideMode::Design => (None, Some(full)),
        AsideMode::Split => {
            let x = (full.left() + full.width() * aside.split.clamp(0.15, 0.85)).round();
            (
                Some(egui::Rect::from_min_max(full.min, egui::pos2(x - divider / 2.0, full.bottom()))),
                Some(egui::Rect::from_min_max(egui::pos2(x + divider / 2.0, full.top()), full.max)),
            )
        }
    };
    if let Some(rect) = code_rect {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).id_salt("aside-code"), |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            code(ui, world);
        });
    }
    if let Some(rect) = side_rect {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).id_salt("aside-side"), |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            (aside.draw)(ui, world, context, panel);
        });
    }
    let mut split = None;
    // The divider: a line, wider to grab.
    if let (Some(code_rect), Some(side_rect)) = (code_rect, side_rect) {
        let rect = egui::Rect::from_min_max(
            egui::pos2(code_rect.right(), full.top()),
            egui::pos2(side_rect.left(), full.bottom()),
        );
        let response = ui
            .interact(rect, ui.id().with("aside-divider"), egui::Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        let color = if response.hovered() || response.dragged() {
            ui.visuals().selection.stroke.color
        } else {
            stroke.color
        };
        ui.painter().vline(rect.center().x, full.y_range(), egui::Stroke::new(1.0, color));
        if response.dragged()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            split = Some(((pointer.x - full.left()) / full.width()).clamp(0.15, 0.85));
        }
    }
    // Code, Split and Design, at the top right, over whatever's there.
    let mut mode = None;
    let side = 16.0;
    let size = egui::vec2(ASIDE_SWITCH_WIDTH - 12.0, side + 8.0);
    let at = egui::Rect::from_min_size(egui::pos2(full.right() - size.x - 8.0, full.top() + 4.0), size);
    // Drawn and sensed after both sides, so it's on top of them.
    let mut switch = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("aside-switch")
            .max_rect(at)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let fill = ui.visuals().panel_fill;
    switch
        .painter()
        .rect_filled(at.expand(2.0), 5.0, fill.gamma_multiply(0.92));
    switch.spacing_mut().item_spacing.x = 2.0;
    for (choice, icon, tip) in [
        (AsideMode::Code, BuiltinIcon::Code, "Code"),
        (AsideMode::Split, BuiltinIcon::SplitRight, "Split"),
        (AsideMode::Design, BuiltinIcon::ViewerImage, aside.label),
    ] {
        let chosen = aside.mode == choice;
        let (rect, response) = switch.allocate_exact_size(egui::vec2(side + 8.0, side + 8.0), egui::Sense::click());
        if chosen || response.hovered() {
            let tint = if chosen {
                switch.visuals().selection.bg_fill
            } else {
                switch.visuals().widgets.hovered.weak_bg_fill
            };
            switch.painter().rect_filled(rect, 4.0, tint);
        }
        context.frame(&mut switch).icon_at(
            icon,
            [rect.center().x - side / 2.0, rect.center().y - side / 2.0],
            side,
        );
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, chosen, tip));
        if response.on_hover_text(tip).clicked() {
            mode = Some(choice);
        }
    }
    if let Some(mut aside) = world.get_mut::<EditorAside>(panel) {
        if let Some(mode) = mode {
            aside.mode = mode;
        }
        if let Some(split) = split {
            aside.split = split;
        }
    }
    ui.allocate_rect(full, egui::Sense::hover());
}
