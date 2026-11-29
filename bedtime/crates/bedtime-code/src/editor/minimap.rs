//! The minimap (VS Code's): the whole file in a strip at the editor's
//! right, each line two points tall in its colours, the part in view
//! outlined. A click or a drag there scrolls the editor to it. A file
//! taller than the strip scrolls in it, in step with the editor.
use super::TextBuffer;
use bedtime_ui::egui;
use bedtime_ui::theme::SyntaxPalette;
use std::{ops::Range, sync::Arc};

/// Each line's height and each character's width, in points.
const LINE: f32 = 2.0;
const CHAR: f32 = 1.0;
/// Its width.
pub(super) const WIDTH: f32 = 96.0;
/// Lines longer than this are cut (the strip is only so wide).
const COLUMNS: usize = 88;
/// The strip's lines in a mesh: a few meshes, so only the one at the panel's
/// rounded corner is clipped to it.
const CHUNK: usize = 64;

/// How often the strip follows the text while it's changing (typing), at
/// most: it's a glance at the file, a keystroke behind is fine.
const FOLLOW_EDITS: f64 = 0.1;

/// The strip's code as last painted, and what it was painted from. It's
/// painted again only when one of those changes, not every frame.
#[derive(Default)]
pub(super) struct MinimapCache {
    key: Option<Key>,
    meshes: Vec<Arc<egui::Mesh>>,
    /// When it was painted (egui's time).
    at: f64,
}

struct Key {
    /// The same text (its rope's root, held so it can't be another's).
    text: TextBuffer,
    observation: Option<Arc<crate::syntax::Observation>>,
    /// Each row's bytes, from the first shown.
    rows: Vec<Range<usize>>,
    rect: egui::Rect,
    palette: SyntaxPalette,
    normal: egui::Color32,
}

impl PartialEq for Key {
    /// The text and highlights by identity (`TextBuffer`'s equality is its
    /// root's), the rest by value.
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && match (&self.observation, &other.observation) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.rows == other.rows
            && self.rect == other.rect
            && self.normal == other.normal
            && self.palette == other.palette
    }
}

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
    row_bytes: &dyn Fn(usize) -> Range<usize>,
    observation: Option<&Arc<crate::syntax::Observation>>,
    palette: &SyntaxPalette,
    (top, bottom): (usize, usize),
    background: egui::Color32,
    cache: &mut MinimapCache,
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
    let key = Key {
        text: text.clone(),
        observation: observation.cloned(),
        rows: (first..(first + shown).min(lines)).map(row_bytes).collect(),
        rect,
        palette: palette.clone(),
        normal: ui.visuals().text_color(),
    };
    if cache.key.as_ref() != Some(&key) {
        let now = ui.input(|i| i.time);
        // Only the text changed (an edit), and it was painted just now: it
        // follows a moment later.
        let edited = cache.key.as_ref().is_some_and(|old| {
            old.text != key.text
                && old.rect == key.rect
                && old.palette == key.palette
                && old.normal == key.normal
        });
        let wait = cache.at + FOLLOW_EDITS - now;
        if edited && wait > 0.0 {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait));
        } else {
            cache.meshes = code_meshes(&key);
            cache.key = Some(key);
            cache.at = now;
        }
    }
    for mesh in &cache.meshes {
        painter.add(egui::Shape::mesh(mesh.clone()));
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

/// The strip's code, in meshes of `CHUNK` rows: each run of non-blank
/// characters a rectangle in its span's colour.
fn code_meshes(key: &Key) -> Vec<Arc<egui::Mesh>> {
    let Key {
        text,
        observation,
        rows,
        rect,
        palette,
        normal,
    } = key;
    let (normal, left) = (*normal, rect.left() + 6.0);
    let mut meshes = Vec::new();
    let mut mesh = egui::Mesh::default();
    for (index, range) in rows.iter().enumerate() {
        if index > 0 && index % CHUNK == 0 {
            meshes.push(Arc::new(std::mem::take(&mut mesh)));
        }
        let y = rect.top() + index as f32 * LINE;
        let body = text.range_text(range.clone());
        let body = body.trim_end_matches(['\n', '\r']);
        if body.trim().is_empty() {
            continue;
        }
        // Each run of non-blank characters, in its span's colour.
        let spans = observation
            .as_deref()
            .map_or(&[][..], |o| o.highlights_in(range.clone()));
        let color_at = |byte: usize| {
            spans
                .iter()
                .find(|h| h.range.start <= byte && byte < h.range.end)
                .map_or(normal, |h| palette.format(&h.capture, normal).0)
        };
        let mut run: Option<(usize, usize, egui::Color32)> = None;
        let mut column = 0usize;
        let mut flush = |run: &mut Option<(usize, usize, egui::Color32)>| {
            if let Some((from, to, color)) = run.take() {
                mesh.add_colored_rect(
                    egui::Rect::from_min_max(
                        egui::pos2(left + from as f32 * CHAR, y),
                        egui::pos2(left + to as f32 * CHAR, y + LINE - 0.5),
                    ),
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
    meshes.push(Arc::new(mesh));
    meshes.retain(|mesh| !mesh.is_empty());
    meshes
}
