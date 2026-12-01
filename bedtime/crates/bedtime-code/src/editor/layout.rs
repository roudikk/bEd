//! One coordinate mapping shared by text, hit testing, selections and carets.
use crate::editor::TextBuffer;
use bedtime_ui::egui::{
    self, FontId, Rect, Vec2,
    text::{CCursor, LayoutJob},
};
use std::{ops::Range, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;

const MAX_LINE_LAYOUT_BYTES: usize = 32 * 1024;
/// Drawn after a collapsed fold's last visible text, `FOLD_MARKER_GAP` points on.
pub(crate) const FOLD_MARKER: &str = " …";
pub(crate) const FOLD_MARKER_GAP: f32 = 4.0;

pub(crate) struct Metrics {
    pub font: FontId,
    pub cell: f32,
    pub height: f32,
}

impl Metrics {
    pub fn new(ui: &egui::Ui) -> Self {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let (cell, height) =
            ui.fonts_mut(|fonts| (fonts.glyph_width(&font, ' '), fonts.row_height(&font)));
        Self {
            font,
            cell: cell.max(1.0),
            height: height.max(1.0),
        }
    }

    pub fn content_size(&self, text: &TextBuffer) -> Vec2 {
        egui::vec2(
            text.widest_line_cells() as f32 * self.cell + 16.0,
            text.line_count() as f32 * self.height + 12.0,
        )
    }
}

#[derive(Clone)]
pub(crate) struct VisibleLine {
    pub galley: Arc<egui::Galley>,
    pub source_bytes: usize,
    left: f32,
    pub start: usize,
    pub end: usize,
    carets: Vec<(usize, usize)>,
}

impl VisibleLine {
    pub fn new(
        ui: &egui::Ui,
        text: &TextBuffer,
        metrics: &Metrics,
        row: usize,
        cells: Range<usize>,
    ) -> Self {
        let start = text.byte_at_column(row, cells.start.saturating_sub(2));
        let end = text.byte_at_column(row, cells.end);
        let end = text.clamp_boundary(end.min(start.saturating_add(MAX_LINE_LAYOUT_BYTES)));
        Self::fragment(ui, text, metrics, start..end, 0.0)
    }

    pub fn fragment(
        ui: &egui::Ui,
        text: &TextBuffer,
        metrics: &Metrics,
        range: Range<usize>,
        offset: f32,
    ) -> Self {
        let start = range.start;
        let end = text.clamp_boundary(range.end.min(start.saturating_add(MAX_LINE_LAYOUT_BYTES)));
        let source = text.range_text(start..end);
        let start_column = text.column(start);
        let mut display = String::new();
        let mut carets = vec![(start, 0)];
        let mut column = start_column;
        let mut char_index = 0;
        for (byte, grapheme) in source.grapheme_indices(true) {
            if grapheme == "\t" {
                let width = 4 - column % 4;
                display.extend(std::iter::repeat_n(' ', width));
                char_index += width;
                column += width;
            } else {
                display.push_str(grapheme);
                char_index += grapheme.chars().count();
                column += unicode_width::UnicodeWidthStr::width(grapheme);
            }
            carets.push((start + byte + grapheme.len(), char_index));
        }
        let galley = ui.fonts_mut(|fonts| {
            fonts.layout_job(LayoutJob::simple(
                display,
                metrics.font.clone(),
                ui.visuals().text_color(),
                f32::INFINITY,
            ))
        });
        Self {
            galley,
            source_bytes: source.len(),
            left: start_column as f32 * metrics.cell + offset,
            start,
            end,
            carets,
        }
    }

    pub fn left(&self) -> f32 {
        self.left
    }

    pub fn right(&self) -> f32 {
        self.left + self.galley.size().x
    }

    pub fn x_at(&self, byte: usize) -> f32 {
        if byte <= self.start {
            return self.left;
        }
        if byte >= self.end {
            return self.right();
        }
        let index = self
            .carets
            .partition_point(|(at, _)| *at < byte)
            .min(self.carets.len() - 1);
        self.left
            + self
                .galley
                .pos_from_cursor(CCursor::new(self.carets[index].1))
                .min
                .x
    }

    pub fn hit(&self, x: f32) -> usize {
        self.carets
            .iter()
            .min_by(|(_, a), (_, b)| {
                let ax =
                    (self.left + self.galley.pos_from_cursor(CCursor::new(*a)).min.x - x).abs();
                let bx =
                    (self.left + self.galley.pos_from_cursor(CCursor::new(*b)).min.x - x).abs();
                ax.total_cmp(&bx)
            })
            .unwrap()
            .0
    }
}

/// One mapping for scrolling, painting, pointer hits and keyboard movement.
/// A pending wrap build uses the ordinary unwrapped mapping consistently.
pub(crate) struct Geometry<'a> {
    pub text: &'a TextBuffer,
    pub metrics: &'a Metrics,
    pub wrap: Option<&'a crate::editor::wrapping::WrapIndex>,
    pub folds: &'a crate::editor::folding::FoldMap,
    pub diff: Option<&'a crate::editor::diff::Projection>,
}
impl Geometry<'_> {
    pub fn row_y(&self, row: usize) -> f32 {
        if self.diff.is_some() {
            return row as f32;
        }
        self.folds.row_y(row)
    }
    pub fn row_height(&self, row: usize) -> f32 {
        if self.diff.is_some() {
            return 1.0;
        }
        self.folds.row_height(row)
    }
    pub fn row_at(&self, y: f32) -> usize {
        if self.diff.is_some() {
            return y.floor().max(0.0) as usize;
        }
        self.folds.row_at(y)
    }
    pub fn rows(&self) -> usize {
        if let Some(diff) = self.diff {
            return diff.rows(
                self.wrap
                    .map_or_else(|| self.text.line_count(), |w| w.rows()),
            );
        }
        self.folds.rows(
            self.wrap
                .map_or_else(|| self.text.line_count(), |w| w.rows()),
        )
    }
    pub fn size(&self, viewport: Vec2) -> Vec2 {
        let width = if self.wrap.is_some() {
            viewport.x
        } else {
            self.metrics.content_size(self.text).x
        };
        if let Some(diff) = self.diff {
            let width = if self.wrap.is_none() {
                width.max(diff.baseline.widest_line_cells() as f32 * self.metrics.cell + 16.0)
            } else {
                width
            };
            return egui::vec2(width, self.rows() as f32 * self.metrics.height + 12.0)
                .max(viewport);
        }
        egui::vec2(
            width,
            self.folds.height(
                self.wrap
                    .map_or_else(|| self.text.line_count(), |w| w.rows()),
            ) * self.metrics.height
                + 12.0,
        )
        .max(viewport)
    }
    pub fn visual_row(&self, byte: usize) -> usize {
        if let Some(diff) = self.diff {
            return diff.visual(
                self.wrap
                    .map_or_else(|| self.text.line_of(byte), |w| w.visual_row(byte)),
            );
        }
        self.folds.visible_row(
            self.wrap
                .map_or_else(|| self.text.line_of(byte), |w| w.visual_row(byte)),
        )
    }
    pub fn segment(&self, row: usize) -> crate::editor::wrapping::Segment {
        self.source_segment(if let Some(diff) = self.diff {
            diff.source(row)
        } else {
            self.folds.source_row(row)
        })
    }
    /// Where the text a fold hides below visible `row` ends, if it hides any.
    pub fn fold_end_below(&self, row: usize) -> Option<usize> {
        if self.diff.is_some() {
            return None;
        }
        let source = self.folds.source_row(row);
        let next = self.folds.source_row(row + 1);
        (next > source + 1).then(|| self.source_segment(next - 1).bytes.end)
    }
    /// Whether a fold hides `byte`: it is then drawn after its fold's " …".
    fn folded_away(&self, byte: usize, segment: &crate::editor::wrapping::Segment) -> bool {
        self.diff.is_none() && self.text.line_of(byte) != segment.line
    }
    fn source_segment(&self, row: usize) -> crate::editor::wrapping::Segment {
        self.wrap.map_or_else(
            || crate::editor::wrapping::Segment {
                line: row,
                part: 0,
                bytes: self.text.line_range(row),
                columns: 0..self.text.column(self.text.line_range(row).end),
                indent: 0,
            },
            |w| w.segment(row),
        )
    }
    pub fn line(&self, ui: &egui::Ui, row: usize, cells: Range<usize>) -> VisibleLine {
        let segment = self.segment(row);
        if self.wrap.is_some() {
            VisibleLine::fragment(
                ui,
                self.text,
                self.metrics,
                segment.bytes,
                (segment.indent as f32 - segment.columns.start as f32) * self.metrics.cell,
            )
        } else {
            VisibleLine::new(ui, self.text, self.metrics, segment.line, cells)
        }
    }
    pub fn visual_row_for(&self, byte: usize, upstream: bool) -> usize {
        let row = self.visual_row(byte);
        if upstream
            && self.wrap.is_some()
            && row > 0
            && self.segment(row).bytes.start == byte
            && self.segment(row).part > 0
        {
            row - 1
        } else {
            row
        }
    }
    pub fn caret(&self, byte: usize) -> Rect {
        self.caret_for(byte, false)
    }
    pub fn caret_for(&self, byte: usize, upstream: bool) -> Rect {
        let row = self.visual_row_for(byte, upstream);
        let segment = self.segment(row);
        let x = if self.folded_away(byte, &segment) {
            self.fold_marker_end(&segment)
        } else {
            (self.text.column(byte).saturating_sub(segment.columns.start) + segment.indent) as f32
                * self.metrics.cell
        };
        Rect::from_min_size(
            egui::pos2(8.0 + x, 6.0 + self.row_y(row) * self.metrics.height),
            egui::vec2(0.0, self.metrics.height),
        )
    }
    pub fn hit(&self, ui: &egui::Ui, position: egui::Pos2) -> usize {
        let row = self
            .row_at((position.y - 6.0) / self.metrics.height)
            .min(self.rows() - 1);
        let column = ((position.x - 8.0) / self.metrics.cell).floor().max(0.0) as usize;
        let line = self.line(ui, row, column.saturating_sub(8)..column.saturating_add(16));
        // At or past a fold's " …": after what it hides. (The laid-out cells
        // reach past the pointer, so `right` is the text's end when it's left
        // of the pointer.)
        if let Some(end) = self.fold_end_below(row)
            && position.x - 8.0 >= line.right() + FOLD_MARKER_GAP
        {
            return end;
        }
        line.hit(position.x - 8.0)
    }
    /// The x just after the " …" drawn at the end of `segment`.
    fn fold_marker_end(&self, segment: &crate::editor::wrapping::Segment) -> f32 {
        (self
            .text
            .column(segment.bytes.end)
            .saturating_sub(segment.columns.start)
            + segment.indent) as f32
            * self.metrics.cell
            + FOLD_MARKER_GAP
            + FOLD_MARKER.chars().count() as f32 * self.metrics.cell
    }
    /// The x just after the " …" of a fold hidden below visible `row`.
    pub fn fold_marker_right(&self, row: usize) -> f32 {
        self.fold_marker_end(&self.segment(row))
    }
    pub fn vertical(
        &self,
        byte: usize,
        column: usize,
        step: isize,
        upstream: bool,
    ) -> (usize, bool) {
        let mut row = self
            .visual_row_for(byte, upstream)
            .saturating_add_signed(step)
            .min(self.rows() - 1);
        if let Some(diff) = self.diff {
            if step.unsigned_abs() == 1 {
                let source = diff.source(self.visual_row_for(byte, upstream));
                let total = self
                    .wrap
                    .map_or_else(|| self.text.line_count(), |w| w.rows());
                row = diff.visual(source.saturating_add_signed(step).min(total - 1));
            } else if !matches!(diff.row(row), crate::editor::diff::Row::Document(_)) && step < 0 {
                row = diff.visual(diff.source(row).saturating_sub(1));
            }
        }
        let segment = self.segment(row);
        let at = self
            .text
            .byte_at_column(
                segment.line,
                segment.columns.start + column.saturating_sub(segment.indent),
            )
            .clamp(segment.bytes.start, segment.bytes.end);
        (at, self.wrap.is_some() && at == segment.bytes.end)
    }
    pub fn column_for(&self, byte: usize, upstream: bool) -> usize {
        let segment = self.segment(self.visual_row_for(byte, upstream));
        if self.folded_away(byte, &segment) {
            return (self.fold_marker_end(&segment) / self.metrics.cell).round() as usize;
        }
        self.text.column(byte).saturating_sub(segment.columns.start) + segment.indent
    }
}

/// The text's visible lines, laid out and highlighted, as last drawn. A
/// frame with nothing new (idle, the caret blinking, the view scrolled a
/// little) takes them from here, instead of laying out each line twice
/// again. They're kept for what their frame was drawn from (`LineContext`),
/// each line by where it is (`LineKey`). Lines not drawn in a frame are
/// dropped.
#[derive(Default)]
pub(crate) struct LineCache {
    context: Option<LineContext>,
    last: std::collections::HashMap<LineKey, VisibleLine>,
    this: std::collections::HashMap<LineKey, VisibleLine>,
}

/// What every line's layout depends on, beyond where the line is.
pub(crate) struct LineContext {
    /// By identity (a rope's root), held so it can't be another's.
    pub text: TextBuffer,
    pub observation: Option<Arc<crate::syntax::Observation>>,
    pub changes: Option<Vec<crate::editor::TextDelta>>,
    pub palette: crate::editor::syntax::SyntaxPalette,
    pub marked: Vec<(Range<usize>, Marked)>,
    pub brackets: Arc<Vec<(usize, egui::Color32)>>,
    pub interfaces: Arc<std::collections::HashSet<String>>,
    pub font: FontId,
    pub color: egui::Color32,
    pub wrapped: bool,
    pub pixels_per_point: f32,
    /// A one-letter layout in `font`, by identity: egui keeps giving the
    /// same one until its fonts change (another family, say), when the
    /// kept lines' glyphs point into a font atlas that's gone. See
    /// [`atlas_probe`].
    pub atlas: Arc<egui::Galley>,
}

/// `font`'s probe for [`LineContext::atlas`].
pub(crate) fn atlas_probe(ui: &egui::Ui, font: &FontId) -> Arc<egui::Galley> {
    ui.painter()
        .layout_no_wrap("M".into(), font.clone(), egui::Color32::TRANSPARENT)
}

impl PartialEq for LineContext {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && match (&self.observation, &other.observation) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.changes == other.changes
            && (Arc::ptr_eq(&self.brackets, &other.brackets) || self.brackets == other.brackets)
            && Arc::ptr_eq(&self.interfaces, &other.interfaces)
            && self.font == other.font
            && self.color == other.color
            && self.wrapped == other.wrapped
            && self.pixels_per_point == other.pixels_per_point
            && Arc::ptr_eq(&self.atlas, &other.atlas)
            && self.marked == other.marked
            && self.palette == other.palette
    }
}

/// A line by its segment (its bytes and where they're drawn) and the
/// columns in view.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct LineKey {
    bytes: Range<usize>,
    columns: usize,
    indent: usize,
    cells: Range<usize>,
}

impl LineCache {
    /// A frame's lines start: what was kept stays if `context` is what it
    /// was kept for.
    pub fn begin(&mut self, context: LineContext) {
        if self.context.as_ref() == Some(&context) {
            std::mem::swap(&mut self.last, &mut self.this);
        } else {
            self.last.clear();
            self.context = Some(context);
        }
        self.this.clear();
    }

    /// Row `row`'s line: as kept, or `build` it.
    pub fn line(
        &mut self,
        geometry: &Geometry<'_>,
        row: usize,
        cells: Range<usize>,
        build: impl FnOnce() -> VisibleLine,
    ) -> VisibleLine {
        let segment = geometry.segment(row);
        let key = LineKey {
            bytes: segment.bytes,
            columns: segment.columns.start,
            indent: segment.indent,
            cells: if geometry.wrap.is_some() { 0..0 } else { cells },
        };
        let line = match self.last.remove(&key) {
            Some(line) => line,
            None => build(),
        };
        self.this.insert(key, line.clone());
        line
    }
}

/// Code a diagnostic marks, drawn as IntelliJ does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marked {
    /// Faded: the `Unnecessary` tag.
    Unused,
    /// Struck through: the `Deprecated` tag.
    Deprecated,
    /// In this colour (a rainbow bracket).
    Ink(egui::Color32),
}

impl VisibleLine {
    pub fn apply_syntax(
        &mut self,
        ui: &egui::Ui,
        metrics: &Metrics,
        observation: &crate::syntax::Observation,
        changes: &[crate::editor::TextDelta],
        palette: &crate::editor::syntax::SyntaxPalette,
        marked: &[(std::ops::Range<usize>, Marked)],
        brackets: &[(usize, egui::Color32)],
        interfaces: &std::collections::HashSet<String>,
    ) {
        let spans =
            crate::editor::syntax::mapped_highlights(observation, changes, self.start..self.end);
        if spans.is_empty() {
            return;
        }
        let first = brackets.partition_point(|(at, _)| *at < self.start);
        let marked: Vec<(std::ops::Range<usize>, Marked)> = marked
            .iter()
            .filter(|(range, _)| range.start < self.end && range.end > self.start)
            .cloned()
            .chain(
                brackets[first..]
                    .iter()
                    .take_while(|(at, _)| *at < self.end)
                    .map(|&(at, ink)| (at..at + 1, Marked::Ink(ink))),
            )
            .collect();
        let mut job = (*self.galley.job).clone();
        let offsets: Vec<usize> = job
            .text
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(job.text.len()))
            .collect();
        let display_byte = |source| {
            let index = self
                .carets
                .partition_point(|(at, _)| *at < source)
                .min(self.carets.len() - 1);
            offsets[self.carets[index].1]
        };
        job.sections.clear();
        let normal = ui.visuals().text_color();
        let mut start = 0;
        for span in &spans {
            let from = display_byte(span.range.start.max(self.start));
            let to = display_byte(span.range.end.min(self.end));
            if from > start {
                job.sections.push(egui::text::LayoutSection {
                    leading_space: 0.0,
                    byte_range: egui::text::ByteIndex(start)..egui::text::ByteIndex(from),
                    format: egui::TextFormat::simple(metrics.font.clone(), normal),
                });
            }
            if to > from {
                job.sections.push(egui::text::LayoutSection {
                    leading_space: 0.0,
                    byte_range: egui::text::ByteIndex(from)..egui::text::ByteIndex(to),
                    format: {
                        // A type named as one of the project's interfaces.
                        let interface = !interfaces.is_empty()
                            && matches!(&*span.capture, "type" | "type.definition")
                            && interfaces.contains(&job.text[from..to]);
                        let capture = if interface { "type.interface" } else { &*span.capture };
                        let (color, italics) = palette.format(capture, normal);
                        egui::TextFormat {
                            italics,
                            ..egui::TextFormat::simple(metrics.font.clone(), color)
                        }
                    },
                });
            }
            start = to;
        }
        if start < job.text.len() {
            job.sections.push(egui::text::LayoutSection {
                leading_space: 0.0,
                byte_range: egui::text::ByteIndex(start)..egui::text::ByteIndex(job.text.len()),
                format: egui::TextFormat::simple(metrics.font.clone(), normal),
            });
        }
        // Unused code faded, deprecated code struck through: sections split
        // where each starts and ends.
        if !marked.is_empty() {
            let cuts: Vec<(usize, usize, Marked)> = marked
                .iter()
                .map(|(range, mark)| {
                    (
                        display_byte(range.start.max(self.start)),
                        display_byte(range.end.min(self.end)),
                        *mark,
                    )
                })
                .collect();
            let mut sections = Vec::with_capacity(job.sections.len());
            for section in std::mem::take(&mut job.sections) {
                let (from, to) = (section.byte_range.start.0, section.byte_range.end.0);
                let mut points = vec![from, to];
                for &(a, b, _) in &cuts {
                    for point in [a, b] {
                        if from < point && point < to {
                            points.push(point);
                        }
                    }
                }
                points.sort_unstable();
                points.dedup();
                for pair in points.windows(2) {
                    let mut part = section.clone();
                    part.byte_range = egui::text::ByteIndex(pair[0])..egui::text::ByteIndex(pair[1]);
                    for &(_, _, mark) in cuts.iter().filter(|&&(a, b, _)| a <= pair[0] && pair[1] <= b) {
                        match mark {
                            // Grey, as IntelliJ shows unused code.
                            Marked::Unused => part.format.color = palette.unused,
                            Marked::Deprecated => {
                                part.format.strikethrough = egui::Stroke::new(
                                    1.0,
                                    palette.deprecated.unwrap_or(part.format.color),
                                );
                            }
                            Marked::Ink(ink) => part.format.color = ink,
                        }
                    }
                    sections.push(part);
                }
            }
            job.sections = sections;
        }
        self.galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kept lines are dropped when the fonts change, not otherwise: the
    /// probe is the same layout frame to frame, and another after.
    #[test]
    fn the_atlas_probe_changes_with_the_fonts_only() {
        let context = egui::Context::default();
        context.set_fonts(bedtime_ui::fonts::definitions());
        let font = FontId::monospace(14.0);
        let mut probe = |context: &egui::Context| {
            let mut found = None;
            let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                found = Some(atlas_probe(ui, &font));
            });
            output.textures_delta.clear();
            found.unwrap()
        };
        let first = probe(&context);
        let again = probe(&context);
        assert!(Arc::ptr_eq(&first, &again), "an idle frame keeps the lines");
        // Another family (here: egui's own) under the same FontId.
        context.set_fonts(egui::FontDefinitions::default());
        let after = probe(&context);
        assert!(!Arc::ptr_eq(&again, &after), "new fonts drop the lines");
    }
}
