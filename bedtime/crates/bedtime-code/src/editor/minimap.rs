//! The minimap (VS Code's): the whole file in a strip at the editor's
//! right, each line two points tall in its colours, the part in view
//! outlined. A click or a drag there scrolls the editor to it. A file
//! taller than the strip scrolls in it, in step with the editor.
use super::TextBuffer;
use bedtime_ui::egui;
use bedtime_ui::theme::SyntaxPalette;

/// Each line's height and each character's width, in points.
const LINE: f32 = 2.0;
const CHAR: f32 = 1.0;
/// Its width.
pub(super) const WIDTH: f32 = 96.0;
/// Lines longer than this are cut (the strip is only so wide).
const COLUMNS: usize = 88;

/// What the strip shows: the editor's rows as drawn (`rows` of them, folds
/// folded; `row_bytes` gives each one's text), rows `top` to `bottom` in
/// view. Returns the row to bring to the middle of the view, after a click
/// or while dragging.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    text: &TextBuffer,
    rows: usize,
    row_bytes: &dyn Fn(usize) -> std::ops::Range<usize>,
    observation: Option<&crate::syntax::Observation>,
    palette: &SyntaxPalette,
    (top, bottom): (usize, usize),
    background: egui::Color32,
) -> Option<usize> {
    let lines = rows.max(1);
    let shown = ((rect.height() / LINE).floor() as usize).max(1);
    // Taller than the strip: it scrolls, as far through as the editor is.
    let first = if lines > shown {
        let in_view = bottom.saturating_sub(top).max(1);
        let fraction = top as f32 / (lines.saturating_sub(in_view)).max(1) as f32;
        ((lines - shown) as f32 * fraction.clamp(0.0, 1.0)).round() as usize
    } else {
        0
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, background);
    painter.vline(
        rect.left(),
        rect.y_range(),
        egui::Stroke::new(1.0, palette.indent_guide),
    );
    let normal = ui.visuals().text_color();
    let left = rect.left() + 6.0;
    for line in first..(first + shown).min(lines) {
        let y = rect.top() + (line - first) as f32 * LINE;
        let range = row_bytes(line);
        let body = text.range_text(range.clone());
        let body = body.trim_end_matches(['\n', '\r']);
        if body.trim().is_empty() {
            continue;
        }
        // Each run of non-blank characters, in its span's colour.
        let spans = observation.map_or(&[][..], |o| o.highlights_in(range.clone()));
        let color_at = |byte: usize| {
            spans
                .iter()
                .find(|h| h.range.start <= byte && byte < h.range.end)
                .map_or(normal, |h| palette.format(&h.capture, normal).0)
        };
        let mut run: Option<(usize, usize, egui::Color32)> = None;
        let mut column = 0usize;
        let flush = |run: &mut Option<(usize, usize, egui::Color32)>| {
            if let Some((from, to, color)) = run.take() {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(left + from as f32 * CHAR, y),
                        egui::pos2(left + to as f32 * CHAR, y + LINE - 0.5),
                    ),
                    0.0,
                    color.gamma_multiply(0.7),
                );
            }
        };
        for (offset, ch) in body.char_indices() {
            if column >= COLUMNS {
                break;
            }
            let width = if ch == '\t' { 4 } else { 1 };
            if ch.is_whitespace() {
                flush(&mut run);
            } else {
                let color = color_at(range.start + offset);
                match &mut run {
                    Some((_, to, c)) if *c == color => *to = column + width,
                    _ => {
                        flush(&mut run);
                        run = Some((column, column + width, color));
                    }
                }
            }
            column += width;
        }
        flush(&mut run);
    }
    // What's in view.
    let view_top = rect.top() + top.saturating_sub(first) as f32 * LINE;
    let view_bottom = rect.top() + (bottom + 1).saturating_sub(first) as f32 * LINE;
    let in_view = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, view_top.max(rect.top())),
        egui::pos2(rect.right(), view_bottom.min(rect.bottom()).max(view_top + LINE)),
    );
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let hovered = response.hovered() || response.dragged();
    painter.rect_filled(
        in_view,
        0.0,
        ui.visuals()
            .text_color()
            .gamma_multiply(if hovered { 0.16 } else { 0.09 }),
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Minimap"));
    if response.clicked() || response.dragged() {
        let y = response.interact_pointer_pos()?.y;
        let line = first + ((y - rect.top()) / LINE).max(0.0) as usize;
        return Some(line.min(lines - 1));
    }
    None
}
