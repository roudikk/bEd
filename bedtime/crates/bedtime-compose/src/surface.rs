//! The previews beside the code, drawn as IntelliJ's design surface: a
//! toolbar (what's happening, Build & Refresh, List or Grid), then a canvas
//! of frames, each under its name. Ctrl+wheel (or a pinch) zooms about the
//! pointer, the wheel and dragging the canvas pan, and the zoom controls
//! sit at the bottom right (out, the zoom, in, fit).
use super::*;
use bedtime_ui::BuiltinIcon;

/// A frame's name above it, in points (names don't scale with the zoom).
const TITLE: f32 = 22.0;
/// Between frames, and around them all.
const GAP: f32 = 32.0;
const MARGIN: f32 = 24.0;
const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 4.0;
/// Each step of the zoom buttons.
const ZOOM_STEP: f32 = 1.25;

/// One frame's place on the canvas, before panning.
struct Placed {
    title: egui::Rect,
    image: egui::Rect,
    error: Option<std::sync::Arc<egui::Galley>>,
}

pub(super) fn draw_surface(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    session: &mut Session,
    actions: &mut Actions,
) {
    let now = Instant::now();
    let full = ui.available_rect_before_wrap();
    let visuals = ui.visuals().clone();
    let border = visuals.widgets.noninteractive.bg_stroke.color;

    // The toolbar.
    let bar = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), 32.0));
    ui.painter().rect_filled(bar, 0.0, visuals.panel_fill);
    ui.painter()
        .hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, border));
    let tools = egui::Rect::from_min_max(
        bar.min + egui::vec2(8.0, 0.0),
        egui::pos2(bar.right() - bedtime_code::ASIDE_SWITCH_WIDTH - 4.0, bar.bottom()),
    );
    // Its buttons at the right; what's happening in what's left, cut short
    // rather than under them.
    let buttons_width = 2.0 * 28.0;
    let buttons = egui::Rect::from_min_max(
        egui::pos2(tools.right() - buttons_width, tools.top()),
        tools.max,
    );
    let status = egui::Rect::from_min_max(
        tools.min,
        egui::pos2((buttons.left() - 8.0).max(tools.left()), tools.bottom()),
    );
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("compose-toolbar-buttons")
            .max_rect(buttons)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let grid = session.grid;
    let (icon, tip) = if grid {
        (BuiltinIcon::Structure, "List: one column")
    } else {
        (BuiltinIcon::Grid, "Grid: as many columns as fit")
    };
    if context.frame(&mut right).icon_button_sized(icon, 14.0).on_hover_text(tip).clicked() {
        session.grid = !grid;
        session.zoom = None;
    }
    if context
        .frame(&mut right)
        .icon_button_sized(BuiltinIcon::RefreshCw, 14.0)
        .on_hover_text("Build & Refresh")
        .clicked()
    {
        actions.rebuild = true;
    }
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("compose-toolbar")
            .max_rect(status)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.set_clip_rect(status.intersect(ui.clip_rect()));
    let rendering = session.previews.iter().any(|s| !s.opened && s.error.is_none());
    let count = session.previews.len();
    row.add(egui::Label::new(egui::RichText::new(format!("{count} preview{}", if count == 1 { "" } else { "s" })).weak()).truncate());
    match &session.status {
        Status::Building => {
            let spinner = row.spinner();
            spinner.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Building…"));
            spinner.on_hover_text("Building the module…");
        }
        Status::Rendering if rendering => {
            let spinner = row.spinner();
            spinner.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Rendering…"));
            spinner.on_hover_text("Rendering…");
        }
        Status::Failed(_) => {
            row.add(egui::Label::new(egui::RichText::new("Render problem").color(visuals.error_fg_color)).truncate());
        }
        _ => {}
    }
    if session.stale && session.status != Status::Building {
        row.add(egui::Label::new(egui::RichText::new("Out of date").color(visuals.warn_fg_color)).truncate())
            .on_hover_text("Code elsewhere in the build changed: Build & Refresh to see it");
    }

    // Why it failed, under the toolbar.
    let mut top = bar.bottom();
    if let Status::Failed(error) = &session.status {
        let width = full.width() - 16.0;
        let galley = ui.painter().layout(
            error.clone(),
            egui::FontId::monospace(11.0),
            visuals.error_fg_color,
            width,
        );
        let rect = egui::Rect::from_min_size(
            egui::pos2(full.left(), top),
            egui::vec2(full.width(), (galley.size().y + 12.0).min(full.height() * 0.4)),
        );
        ui.painter()
            .rect_filled(rect, 0.0, visuals.error_fg_color.gamma_multiply(0.08));
        ui.painter()
            .with_clip_rect(rect)
            .galley(rect.min + egui::vec2(8.0, 6.0), galley, visuals.error_fg_color);
        top = rect.bottom();
    }

    // The canvas.
    let canvas = egui::Rect::from_min_max(egui::pos2(full.left(), top), full.max);
    ui.allocate_rect(full, egui::Sense::hover());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 0.0, visuals.extreme_bg_color);
    if session.found.previews.is_empty() {
        painter.text(
            canvas.center(),
            egui::Align2::CENTER_CENTER,
            "No @Preview functions in this file",
            egui::FontId::proportional(13.0),
            visuals.weak_text_color(),
        );
        return;
    }
    for shown in &mut session.previews {
        upload(ui, shown);
    }
    let fit = fit_zoom(session, canvas.width());
    let zoom = session.zoom.unwrap_or(fit);

    // Panning and zooming, under the frames (they sense after it, so a
    // frame in interactive mode takes the pointer first).
    let id = ui.id().with("compose-canvas");
    let response = ui.interact(canvas, id, egui::Sense::click_and_drag());
    let placed = place(session, zoom, canvas.width(), ui);
    let pan = session.pan;
    let over_interactive = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pointer| {
        session
            .previews
            .iter()
            .zip(&placed)
            .any(|(shown, at)| shown.interactive && at.image.translate(canvas.min.to_vec2() + pan).contains(pointer))
    });
    let hovered = ui.rect_contains_pointer(canvas);
    let (zoom_delta, scroll, hover) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.pointer.hover_pos()));
    let mut zoom = zoom;
    if hovered && zoom_delta != 1.0 {
        let before = zoom;
        // A wheel notch about a fifth, as IntelliJ's, not egui's third.
        zoom = (zoom * zoom_delta.powf(0.6)).clamp(MIN_ZOOM, MAX_ZOOM);
        // About the pointer: what's under it stays there.
        if let Some(hover) = hover {
            let local = hover - canvas.min - session.pan;
            session.pan = hover - canvas.min - local * (zoom / before);
        }
        session.zoom = Some(zoom);
    } else if hovered && !over_interactive && scroll != egui::Vec2::ZERO {
        session.pan += scroll;
    }
    if response.dragged() {
        session.pan += response.drag_delta();
    }
    let placed = place(session, zoom, canvas.width(), ui);
    let content = placed.iter().fold(egui::Vec2::ZERO, |size, at| {
        let bottom = at.error.as_ref().map_or(at.image.bottom(), |e| at.image.bottom() + 4.0 + e.size().y);
        size.max(egui::vec2(at.image.right().max(at.title.right()), bottom))
    }) + egui::vec2(MARGIN, MARGIN);
    // Some of the frames always in view.
    session.pan.x = session.pan.x.clamp((canvas.width() - content.x).min(0.0) - MARGIN, MARGIN);
    session.pan.y = session.pan.y.clamp((canvas.height() - content.y).min(0.0) - MARGIN, MARGIN);
    let offset = canvas.min.to_vec2() + session.pan;

    let still = session
        .built
        .as_ref()
        .is_some_and(|(_, classpath, _)| classpath.android.is_some());
    let file = session.file.clone();
    for (index, (shown, at)) in session.previews.iter_mut().zip(&placed).enumerate() {
        let title = at.title.translate(offset);
        let image = at.image.translate(offset);
        if !title.union(image).intersects(canvas) {
            continue;
        }
        let item = ui.id().with(("compose-frame", index));
        let name_galley = ui.painter().layout_no_wrap(
            shown.title.clone(),
            egui::FontId::proportional(12.0),
            visuals.weak_text_color(),
        );
        let name_rect = egui::Rect::from_min_size(
            title.min,
            egui::vec2(name_galley.size().x, title.height()),
        );
        // Its tools go right of its name: the pointer on its way to them
        // is still over the frame.
        let tools = egui::Rect::from_min_size(
            egui::pos2(name_rect.right() + 8.0, title.top()),
            egui::vec2(120.0, title.height()),
        );
        let hover_item = hovered && ui.rect_contains_pointer(title.union(image).union(tools));
        // Its name: goes to the function.
        let name = ui.interact(name_rect.intersect(canvas), item.with("title"), egui::Sense::click());
        name.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Link, true, &shown.title));
        let ink = if name.hovered() {
            visuals.text_color()
        } else {
            visuals.weak_text_color()
        };
        painter.galley_with_override_text_color(
            egui::pos2(title.left(), title.center().y - name_galley.size().y / 2.0),
            name_galley.clone(),
            ink,
        );
        if name.on_hover_text("Go to the function").clicked()
            && let Some(file) = &file
        {
            actions.open_line = Some((file.clone(), shown.line));
        }
        // Its tools, beside the name while it's under the pointer (or in use).
        if !still && (hover_item || shown.interactive || shown.playing) {
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("compose-tools", index))
                    .max_rect(tools)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            row.set_clip_rect(tools.intersect(canvas));
            row.spacing_mut().item_spacing.x = 2.0;
            let tip = if shown.interactive {
                "Stop Interactive Mode"
            } else {
                "Start Interactive Mode: clicks, drags and the wheel reach it, and it runs live"
            };
            let button = context.frame(&mut row).icon_button_sized(BuiltinIcon::Smartphone, 12.0);
            if shown.interactive {
                row.painter().rect_stroke(
                    button.rect,
                    3.0,
                    egui::Stroke::new(1.0, visuals.selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            if button.on_hover_text(tip).clicked() {
                shown.interactive = !shown.interactive;
                shown.pressed = false;
            }
            let (icon, tip) = if shown.playing {
                (BuiltinIcon::Pause, "Pause its animations")
            } else {
                (BuiltinIcon::Play, "Play its animations")
            };
            if context.frame(&mut row).icon_button_sized(icon, 12.0).on_hover_text(tip).clicked() {
                shown.playing = !shown.playing;
            }
            if context
                .frame(&mut row)
                .icon_button_sized(BuiltinIcon::RotateCcw, 12.0)
                .on_hover_text("Restart it")
                .clicked()
            {
                shown.opened = false;
                shown.waiting = false;
                shown.time = Duration::ZERO;
                shown.frames = 0;
                shown.error = None;
            }
            if shown.playing || shown.interactive {
                row.weak(format!("{:.1}s", shown.time.as_secs_f32()));
            }
        }
        // The frame, on a shadow.
        painter.rect_filled(image.translate(egui::vec2(0.0, 2.0)).expand(2.0), 3.0, egui::Color32::from_black_alpha(70));
        if let Some(background) = shown.config.background {
            let [a, r, g, b] = background.to_be_bytes();
            painter.rect_filled(image, 0.0, egui::Color32::from_rgba_unmultiplied(r, g, b, a));
        }
        match &shown.texture {
            Some(texture) => {
                let full = texture.size_vec2();
                let uv = egui::Rect::from_min_max(
                    egui::Pos2::ZERO,
                    egui::pos2(
                        (shown.content[0] as f32 / full.x).min(1.0),
                        (shown.content[1] as f32 / full.y).min(1.0),
                    ),
                );
                painter.image(texture.id(), image, uv, egui::Color32::WHITE);
            }
            None => {
                painter.rect_filled(image, 0.0, visuals.faint_bg_color);
                if shown.error.is_none() {
                    let spinner = egui::Rect::from_center_size(image.center(), egui::Vec2::splat(20.0));
                    if canvas.contains_rect(spinner) {
                        ui.put(spinner, egui::Spinner::new());
                    }
                }
            }
        }
        let frame = ui.interact(image.intersect(canvas), item.with("image"), egui::Sense::click_and_drag());
        let outline = if shown.interactive {
            Some(egui::Stroke::new(2.0, visuals.selection.stroke.color))
        } else if hover_item {
            Some(egui::Stroke::new(1.0, visuals.widgets.hovered.fg_stroke.color.gamma_multiply(0.6)))
        } else {
            None
        };
        if let Some(outline) = outline {
            painter.rect_stroke(image, 0.0, outline, egui::StrokeKind::Outside);
        }
        if shown.interactive {
            pointer(ui, shown, &frame, image, zoom, now);
        } else if frame.dragged() {
            // Not in use: dragging a frame pans, as the canvas.
            session_pan_by(actions, frame.drag_delta());
        }
        if let Some(error) = &at.error {
            painter.galley(image.left_bottom() + egui::vec2(0.0, 4.0), error.clone(), visuals.error_fg_color);
        }
    }
    if let Some(delta) = actions.pan.take() {
        session.pan += delta;
    }

    scrollbars(ui, canvas, content, &mut session.pan);

    // Zoom controls, at the bottom right: four cells of one height, each
    // centred on its own middle.
    let cell = 24.0;
    let widths = [cell, 52.0, cell, cell];
    let inner: f32 = widths.iter().sum();
    let controls = egui::Rect::from_min_size(
        egui::pos2(canvas.right() - inner - 8.0 - 20.0, canvas.bottom() - cell - 8.0 - 18.0),
        egui::vec2(inner + 8.0, cell + 8.0),
    );
    if canvas.contains_rect(controls) {
        ui.painter().rect_filled(controls, 6.0, visuals.panel_fill);
        ui.painter()
            .rect_stroke(controls, 6.0, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
        let mut wanted = None;
        let mut x = controls.left() + 4.0;
        for (index, width) in widths.into_iter().enumerate() {
            let rect = egui::Rect::from_min_size(egui::pos2(x, controls.top() + 4.0), egui::vec2(width, cell));
            x += width;
            let (label, tip) = match index {
                0 => ("Zoom Out", "Zoom Out (Ctrl+wheel)"),
                1 => ("Actual Size", "Actual Size (100%)"),
                2 => ("Zoom In", "Zoom In (Ctrl+wheel)"),
                _ => ("Zoom to Fit", "Zoom to Fit"),
            };
            let response = ui.interact(rect, ui.id().with(("compose-zoom", index)), egui::Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
            if response.hovered() {
                ui.painter().rect_filled(rect, 4.0, visuals.widgets.hovered.weak_bg_fill);
            }
            let side = 12.0;
            let icon_at = [rect.center().x - side / 2.0, rect.center().y - side / 2.0];
            match index {
                0 => context.frame(ui).icon_at(BuiltinIcon::Minus, icon_at, side),
                1 => {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("{:.0}%", zoom * 100.0),
                        egui::FontId::proportional(12.0),
                        visuals.text_color(),
                    );
                }
                2 => context.frame(ui).icon_at(BuiltinIcon::Plus, icon_at, side),
                _ => context.frame(ui).icon_at(BuiltinIcon::Fit, icon_at, side),
            }
            if response.on_hover_text(tip).clicked() {
                match index {
                    0 => wanted = Some(zoom / ZOOM_STEP),
                    1 => wanted = Some(1.0),
                    2 => wanted = Some(zoom * ZOOM_STEP),
                    _ => {
                        session.zoom = None;
                        session.pan = egui::Vec2::ZERO;
                    }
                }
            }
        }
        if let Some(wanted) = wanted {
            // About the canvas's centre.
            let wanted = wanted.clamp(MIN_ZOOM, MAX_ZOOM);
            let middle = canvas.size() / 2.0;
            let local = middle - session.pan;
            session.pan = middle - local * (wanted / zoom);
            session.zoom = Some(wanted);
        }
    }
}

/// Scroll bars along the canvas's right and bottom, where the frames go
/// past it: they show where the view is, and their thumbs drag it.
fn scrollbars(ui: &mut egui::Ui, canvas: egui::Rect, content: egui::Vec2, pan: &mut egui::Vec2) {
    let thickness = 8.0;
    let visuals = ui.visuals().clone();
    for vertical in [true, false] {
        let (view, total) = if vertical {
            (canvas.height(), content.y + MARGIN)
        } else {
            (canvas.width(), content.x + MARGIN)
        };
        if total <= view + 1.0 {
            continue;
        }
        let track = if vertical {
            egui::Rect::from_min_max(
                egui::pos2(canvas.right() - thickness - 2.0, canvas.top() + 2.0),
                egui::pos2(canvas.right() - 2.0, canvas.bottom() - thickness - 4.0),
            )
        } else {
            egui::Rect::from_min_max(
                egui::pos2(canvas.left() + 2.0, canvas.bottom() - thickness - 2.0),
                egui::pos2(canvas.right() - thickness - 4.0, canvas.bottom() - 2.0),
            )
        };
        let length = if vertical { track.height() } else { track.width() };
        let thumb_length = (length * view / total).clamp(24.0, length);
        // Panned from MARGIN (start) down to view - total (end).
        let offset = if vertical { pan.y } else { pan.x };
        let range = (total - view + MARGIN).max(1.0);
        let along = ((MARGIN - offset) / range).clamp(0.0, 1.0);
        let start = along * (length - thumb_length);
        let thumb = if vertical {
            egui::Rect::from_min_size(track.min + egui::vec2(0.0, start), egui::vec2(thickness, thumb_length))
        } else {
            egui::Rect::from_min_size(track.min + egui::vec2(start, 0.0), egui::vec2(thumb_length, thickness))
        };
        let id = ui.id().with(("compose-scrollbar", vertical));
        let response = ui.interact(thumb, id, egui::Sense::drag());
        let active = response.hovered() || response.dragged();
        let fill = if active {
            visuals.widgets.active.bg_fill
        } else {
            visuals.widgets.inactive.bg_fill
        };
        ui.painter().rect_filled(thumb, thickness / 2.0, fill);
        if response.dragged() {
            let delta = if vertical { response.drag_delta().y } else { response.drag_delta().x };
            let moved = delta / (length - thumb_length).max(1.0) * range;
            if vertical {
                pan.y -= moved;
            } else {
                pan.x -= moved;
            }
        }
    }
}

fn session_pan_by(actions: &mut Actions, delta: egui::Vec2) {
    *actions.pan.get_or_insert(egui::Vec2::ZERO) += delta;
}

/// A frame that came: onto its texture.
fn upload(ui: &egui::Ui, shown: &mut Shown) {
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
}

/// A frame's size in dp: its content's, when it hugs it.
fn frame_dp(shown: &Shown) -> egui::Vec2 {
    if let Some((w, h)) = shown.config.size {
        return egui::vec2(w, h);
    }
    if shown.content[0] > 0 {
        egui::vec2(
            shown.content[0] as f32 / shown.density,
            shown.content[1] as f32 / shown.density,
        )
    } else {
        egui::vec2(200.0, 120.0)
    }
}

/// The drawn part of a frame: its content's, where it hugs it.
fn content_dp(shown: &Shown) -> egui::Vec2 {
    if shown.content[0] > 0 {
        egui::vec2(
            shown.content[0] as f32 / shown.density,
            shown.content[1] as f32 / shown.density,
        )
    } else {
        frame_dp(shown)
    }
}

/// The zoom that fits the narrowest frame across the canvas (at most
/// 100%): wide frames (a laptop's) among phones don't shrink them all, and
/// are panned to.
fn fit_zoom(session: &Session, width: f32) -> f32 {
    let typical = session
        .previews
        .iter()
        .map(|shown| frame_dp(shown).x)
        .fold(f32::INFINITY, f32::min)
        .clamp(1.0, 100_000.0);
    ((width - 2.0 * MARGIN) / typical).clamp(MIN_ZOOM, 1.0)
}

/// Where each frame goes at `zoom`: one column, or rows as wide as fit.
fn place(session: &Session, zoom: f32, width: f32, ui: &egui::Ui) -> Vec<Placed> {
    let mut placed = Vec::new();
    let (mut x, mut y, mut row_height) = (MARGIN, MARGIN, 0.0_f32);
    for shown in &session.previews {
        let size = content_dp(shown) * zoom;
        let error = shown.error.as_ref().map(|error| {
            ui.painter().layout(
                error.clone(),
                egui::FontId::monospace(10.0),
                ui.visuals().error_fg_color,
                size.x.max(260.0),
            )
        });
        let height = TITLE + size.y + error.as_ref().map_or(0.0, |e| 4.0 + e.size().y);
        if session.grid && x > MARGIN && x + size.x > width - MARGIN {
            x = MARGIN;
            y += row_height + GAP;
            row_height = 0.0;
        }
        let title = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(size.x.max(160.0), TITLE));
        let image = egui::Rect::from_min_size(egui::pos2(x, y + TITLE), size);
        placed.push(Placed { title, image, error });
        if session.grid {
            x += size.x.max(160.0) + GAP;
            row_height = row_height.max(height);
        } else {
            y += height + GAP;
        }
    }
    placed
}
