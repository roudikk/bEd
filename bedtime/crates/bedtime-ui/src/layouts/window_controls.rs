//! Client-side window chrome for undecorated windows on Windows and Linux:
//! minimise, maximise and close buttons at the titlebar's right end, a
//! double-click on the titlebar to maximise, and edges to resize by. macOS
//! keeps its own titlebar (with its traffic lights) instead.
use bevy::{
    math::CompassOctant,
    prelude::*,
    window::{Window, WindowCloseRequested, WindowMode},
};

/// One caption button's width, as Windows draws them.
const BUTTON_WIDTH: f32 = 46.0;
/// How far in from the window's edge a resize can start.
const EDGE: f32 = 5.0;

/// Whether `surface` is a window we draw the chrome of: undecorated, windowed.
pub(crate) fn drawn(world: &World, surface: Entity) -> bool {
    !cfg!(target_os = "macos")
        && world
            .get::<Window>(surface)
            .is_some_and(|window| !window.decorations && window.mode == WindowMode::Windowed)
}

/// The buttons' rectangle at the right of the titlebar band, in window
/// pixels like a native titlebar's controls (`titlebar_rects` divides by zoom).
pub(crate) fn controls(outer: egui::Rect, height: f32, zoom: f32) -> Rect {
    let width = BUTTON_WIDTH * 3.0;
    Rect::from_corners(
        Vec2::new((outer.right() - width) * zoom, outer.top() * zoom),
        Vec2::new(outer.right() * zoom, (outer.top() + height) * zoom),
    )
}

pub(crate) fn maximized(surface: Entity) -> bool {
    bevy::winit::WINIT_WINDOWS.with_borrow(|windows| {
        windows
            .get_window(surface)
            .is_some_and(|window| window.is_maximized())
    })
}

pub(crate) fn toggle_maximized(world: &mut World, surface: Entity) {
    let maximized = maximized(surface);
    if let Some(mut window) = world.get_mut::<Window>(surface) {
        window.set_maximized(!maximized);
    }
}

#[derive(Clone, Copy)]
enum Button {
    Minimize,
    Maximize,
    Close,
}

/// Draw the caption buttons in `band`'s right end and do what they're for.
pub(crate) fn draw_buttons(
    ui: &mut egui::Ui,
    world: &mut World,
    surface: Entity,
    band: egui::Rect,
    theme: &crate::Theme,
) {
    let maximized = maximized(surface);
    let ink = theme.palette.text;
    let ink = egui::Color32::from_rgba_unmultiplied(
        (ink[0] * 255.0) as u8,
        (ink[1] * 255.0) as u8,
        (ink[2] * 255.0) as u8,
        255,
    );
    let mut clicked = None;
    for (index, button) in [Button::Minimize, Button::Maximize, Button::Close]
        .into_iter()
        .enumerate()
    {
        let right = band.right() - BUTTON_WIDTH * (2 - index) as f32;
        let rect = egui::Rect::from_min_max(
            egui::pos2(right - BUTTON_WIDTH, band.top()),
            egui::pos2(right, band.bottom()),
        );
        let response = ui.interact(
            rect,
            ui.id().with(("window-control", index)),
            egui::Sense::click(),
        );
        let painter = ui.painter_at(rect);
        let mut stroke_color = ink;
        if response.hovered() {
            let fill = match button {
                Button::Close => egui::Color32::from_rgb(0xC4, 0x2B, 0x1C),
                _ => ink.gamma_multiply(0.12),
            };
            if matches!(button, Button::Close) {
                stroke_color = egui::Color32::WHITE;
            }
            painter.rect_filled(rect, 0.0, fill);
        }
        let stroke = egui::Stroke::new(1.0, stroke_color);
        let c = rect.center();
        let s = 5.0;
        match button {
            Button::Minimize => {
                painter.line_segment([egui::pos2(c.x - s, c.y), egui::pos2(c.x + s, c.y)], stroke);
            }
            Button::Maximize if maximized => {
                let back = egui::Rect::from_min_max(
                    egui::pos2(c.x - s + 2.0, c.y - s),
                    egui::pos2(c.x + s, c.y + s - 2.0),
                );
                let front = egui::Rect::from_min_max(
                    egui::pos2(c.x - s, c.y - s + 2.0),
                    egui::pos2(c.x + s - 2.0, c.y + s),
                );
                painter.line_segment([back.left_top(), back.right_top()], stroke);
                painter.line_segment([back.right_top(), back.right_bottom()], stroke);
                painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
            }
            Button::Maximize => {
                let square =
                    egui::Rect::from_center_size(c, egui::vec2(s * 2.0, s * 2.0));
                painter.rect_stroke(square, 0.0, stroke, egui::StrokeKind::Inside);
            }
            Button::Close => {
                painter.line_segment(
                    [egui::pos2(c.x - s, c.y - s), egui::pos2(c.x + s, c.y + s)],
                    stroke,
                );
                painter.line_segment(
                    [egui::pos2(c.x - s, c.y + s), egui::pos2(c.x + s, c.y - s)],
                    stroke,
                );
            }
        }
        if response.clicked() {
            clicked = Some(button);
        }
    }
    match clicked {
        Some(Button::Minimize) => {
            if let Some(mut window) = world.get_mut::<Window>(surface) {
                window.set_minimized(true);
            }
        }
        Some(Button::Maximize) => toggle_maximized(world, surface),
        Some(Button::Close) => {
            world.write_message(WindowCloseRequested { window: surface });
        }
        None => {}
    }
}

/// Resize by the window's edges and corners, unless it's maximised.
pub(crate) fn resize_edges(ui: &mut egui::Ui, world: &mut World, surface: Entity, outer: egui::Rect) {
    if maximized(surface) {
        return;
    }
    let (left, right, top, bottom) = (outer.left(), outer.right(), outer.top(), outer.bottom());
    let strips = [
        (CompassOctant::NorthWest, egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + EDGE * 2.0, top + EDGE * 2.0))),
        (CompassOctant::NorthEast, egui::Rect::from_min_max(egui::pos2(right - EDGE * 2.0, top), egui::pos2(right, top + EDGE * 2.0))),
        (CompassOctant::SouthWest, egui::Rect::from_min_max(egui::pos2(left, bottom - EDGE * 2.0), egui::pos2(left + EDGE * 2.0, bottom))),
        (CompassOctant::SouthEast, egui::Rect::from_min_max(egui::pos2(right - EDGE * 2.0, bottom - EDGE * 2.0), egui::pos2(right, bottom))),
        (CompassOctant::North, egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, top + EDGE))),
        (CompassOctant::South, egui::Rect::from_min_max(egui::pos2(left, bottom - EDGE), egui::pos2(right, bottom))),
        (CompassOctant::West, egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + EDGE, bottom))),
        (CompassOctant::East, egui::Rect::from_min_max(egui::pos2(right - EDGE, top), egui::pos2(right, bottom))),
    ];
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let pressed = ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary));
    // The first strip under the pointer wins, so corners beat edges.
    let Some((direction, _)) = strips
        .iter()
        .find(|(_, rect)| pointer.is_some_and(|at| rect.contains(at)))
    else {
        return;
    };
    ui.ctx().set_cursor_icon(match direction {
        CompassOctant::North | CompassOctant::South => egui::CursorIcon::ResizeVertical,
        CompassOctant::East | CompassOctant::West => egui::CursorIcon::ResizeHorizontal,
        CompassOctant::NorthWest | CompassOctant::SouthEast => egui::CursorIcon::ResizeNwSe,
        CompassOctant::NorthEast | CompassOctant::SouthWest => egui::CursorIcon::ResizeNeSw,
    });
    if pressed && let Some(mut window) = world.get_mut::<Window>(surface) {
        window.start_drag_resize(*direction);
    }
}
