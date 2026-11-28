//! Lines changed since the last commit, marked in the gutter as IntelliJ,
//! Zed and VS Code mark them: a bar by lines added or changed, a notch where
//! lines were deleted. A click on one shows the committed text, to revert.
//!
//! The editor knows nothing of version control: a host (bedtime-git) puts
//! each open file's committed text in `LineBaselines`, and editors compare
//! their text with it on a worker as it changes.
use super::{
    TextBuffer, TextSnapshot,
    background::Job,
    diff::{ChangeRange, compare},
};
use bedtime_ui::egui;
use bevy::prelude::Resource;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

/// Each open file's committed text, by its path, filled by a version
/// control host for the files editors show. A file it hasn't (new, ignored,
/// outside a repository) has no entry, and no marks.
#[derive(Resource, Default)]
pub struct LineBaselines {
    pub files: HashMap<PathBuf, Baseline>,
}

/// A file's committed text. `id` changes whenever the text may have (a new
/// commit, a checkout), so editors compare again.
#[derive(Clone)]
pub struct Baseline {
    pub id: u64,
    pub text: TextBuffer,
}

/// What a line's mark says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineMark {
    Added,
    Modified,
}

/// One editor's comparison with its file's committed text.
#[derive(Default)]
pub(crate) struct LineChanges {
    baseline: Option<Baseline>,
    /// The changes last found: for the baseline's id and the revision.
    found: Option<(u64, u64, Arc<[ChangeRange]>)>,
    job: Option<((u64, u64), Job<Arc<[ChangeRange]>>)>,
    /// The change whose committed text is shown, by a click on its mark:
    /// its first line and the revision it was found at.
    pub open: Option<(usize, u64)>,
}

impl LineChanges {
    pub fn set_baseline(&mut self, baseline: Option<Baseline>) {
        if self.baseline.as_ref().map(|b| b.id) != baseline.as_ref().map(|b| b.id) {
            self.baseline = baseline;
            self.found = None;
            self.job = None;
            self.open = None;
        }
    }

    /// Whether there is a committed text to compare with: the gutter keeps
    /// room for marks.
    pub fn tracked(&self) -> bool {
        self.baseline.is_some()
    }

    pub fn baseline(&self) -> Option<&TextBuffer> {
        self.baseline.as_ref().map(|b| &b.text)
    }

    /// Compare again when the text changed; the last changes found stay
    /// shown meanwhile.
    pub fn prepare(&mut self, ctx: &egui::Context, snapshot: &TextSnapshot) {
        let Some(baseline) = &self.baseline else {
            return;
        };
        let key = (baseline.id, snapshot.revision);
        if let Some((job_key, job)) = &self.job {
            match job.poll() {
                Ok(Some(ranges)) => {
                    if job_key.0 == baseline.id {
                        self.found = Some((job_key.0, job_key.1, ranges));
                    }
                    self.job = None;
                }
                Err(()) => self.job = None,
                Ok(None) => {}
            }
        }
        if self.found.as_ref().is_some_and(|(id, revision, _)| (*id, *revision) == key)
            || self.job.as_ref().is_some_and(|(k, _)| *k == key)
        {
            return;
        }
        let (old, new) = (baseline.text.clone(), snapshot.text.clone());
        self.job = Some((
            key,
            Job::start(ctx, move |cancel| {
                compare(&without_returns(old), &without_returns(new), cancel).map(Arc::from)
            }),
        ));
    }

    /// The changes found, possibly for an earlier revision (while the
    /// comparison for this one runs).
    pub fn ranges(&self) -> &[ChangeRange] {
        self.found.as_ref().map_or(&[], |(_, _, ranges)| ranges)
    }

    /// The changes found for exactly `revision`.
    pub fn current(&self, revision: u64) -> Option<&[ChangeRange]> {
        self.found
            .as_ref()
            .filter(|(_, at, _)| *at == revision)
            .map(|(_, _, ranges)| &ranges[..])
    }

    /// The mark beside `line`, and whether lines were deleted just above it.
    pub fn mark(&self, line: usize) -> (Option<(LineMark, usize)>, Option<usize>) {
        let ranges = self.ranges();
        let index = ranges.partition_point(|r| r.new.end <= line && !(r.new.is_empty() && r.new.start == line));
        let mut mark = None;
        let mut deleted = None;
        for (offset, range) in ranges[index..].iter().enumerate().take(2) {
            if range.new.is_empty() && range.new.start == line {
                deleted = Some(index + offset);
            } else if range.new.contains(&line) {
                let kind = if range.old.is_empty() {
                    LineMark::Added
                } else {
                    LineMark::Modified
                };
                mark = Some((kind, index + offset));
            }
        }
        (mark, deleted)
    }

    /// The committed lines a change replaced.
    pub fn old_text(&self, range: &ChangeRange) -> String {
        let Some(old) = self.baseline() else {
            return String::new();
        };
        let start = old.line_start(range.old.start.min(old.line_count()));
        let end = old.line_start(range.old.end.min(old.line_count()));
        old.range_text(start..end)
    }
}

/// What the change popup was asked to do.
enum PopupAction {
    Go(usize),
    Revert(usize),
    Close,
}

impl super::EditorView {
    /// The change mark beside `row` in `lane`: a bar by added or changed
    /// lines, a notch where lines were deleted. Returns the first line of
    /// the change clicked.
    pub(super) fn paint_change_mark(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        id: egui::Id,
        lane: egui::Rect,
        row: usize,
    ) -> Option<usize> {
        let (mark, deleted) = self.line_changes.mark(row);
        let ranges = self.line_changes.ranges();
        let open = self.line_changes.open.map(|(line, _)| line);
        let palette = &self.syntax_palette;
        let mut clicked = None;
        if let Some((kind, index)) = mark {
            let range = &ranges[index];
            let response = ui.interact(
                lane.intersect(painter.clip_rect()),
                id.with(("change", row)),
                egui::Sense::click(),
            );
            let wide = response.hovered() || open == Some(range.new.start);
            let bar = egui::Rect::from_min_max(
                egui::pos2(lane.left() + 1.0, lane.top()),
                egui::pos2(lane.left() + if wide { 6.0 } else { 4.0 }, lane.bottom()),
            );
            let color = match kind {
                LineMark::Added => palette.added_lines,
                LineMark::Modified => palette.modified_lines,
            };
            painter.rect_filled(bar, 0.0, color);
            let what = match kind {
                LineMark::Added => "Added",
                LineMark::Modified => "Changed",
            };
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("{what} line {}", row + 1),
                )
            });
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                clicked = Some(range.new.start);
            }
        }
        if let Some(index) = deleted {
            let y = lane.top();
            let reach = egui::Rect::from_min_max(
                egui::pos2(lane.left(), y - 4.0),
                egui::pos2(lane.right(), y + 4.0),
            );
            let painter = painter.with_clip_rect(painter.clip_rect().union(reach));
            let response = ui.interact(reach, id.with(("deleted", row)), egui::Sense::click());
            let size = if response.hovered() || open == Some(ranges[index].new.start) {
                5.0
            } else {
                4.0
            };
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(lane.left() + 1.0, y - size),
                    egui::pos2(lane.left() + 2.0 + size, y),
                    egui::pos2(lane.left() + 1.0, y + size),
                ],
                palette.deleted_lines,
                egui::Stroke::NONE,
            ));
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("Deleted above line {}", row + 1),
                )
            });
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                clicked = Some(ranges[index].new.start);
            }
        }
        clicked
    }

    /// The committed text of the change whose mark was clicked, beside it
    /// (`anchor`, while its line is drawn), with Previous, Next, Revert and
    /// Copy.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn change_popup(
        &mut self,
        ui: &egui::Ui,
        id: egui::Id,
        session: &mut dyn super::TextSession,
        snapshot: &mut TextSnapshot,
        anchor: Option<egui::Pos2>,
        clicked_now: bool,
        now: f64,
    ) -> Result<(), super::EditorError> {
        let Some((line, _)) = self.line_changes.open else {
            return Ok(());
        };
        let ranges = self.line_changes.ranges();
        let Some(index) = ranges.iter().position(|r| r.new.start == line) else {
            // Gone (reverted, edited away): closed once the comparison is current.
            if self.line_changes.current(snapshot.revision).is_some() {
                self.line_changes.open = None;
            }
            return Ok(());
        };
        let Some(anchor) = anchor else {
            return Ok(());
        };
        let count = ranges.len();
        let range = ranges[index].clone();
        let old = self.line_changes.old_text(&range);
        let read_only = self.settings.read_only;
        let palette = self.syntax_palette.clone();
        let font = super::layout::Metrics::new(ui).font;
        let style = ui.style().clone();
        let mut action = None;
        let shown = egui::Area::new(id.with("change-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor + egui::vec2(4.0, 0.0))
            .constrain_to(ui.ctx().content_rect().shrink(8.0))
            .show(ui.ctx(), |ui| {
                ui.set_style(style);
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(720.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if ui
                            .add_enabled(index > 0, egui::Button::new("↑").frame(false))
                            .on_hover_text("Previous change")
                            .clicked()
                        {
                            action = Some(PopupAction::Go(index - 1));
                        }
                        if ui
                            .add_enabled(index + 1 < count, egui::Button::new("↓").frame(false))
                            .on_hover_text("Next change")
                            .clicked()
                        {
                            action = Some(PopupAction::Go(index + 1));
                        }
                        ui.weak(format!("{} of {count}", index + 1));
                        ui.separator();
                        if ui
                            .add_enabled(!read_only, egui::Button::new("Revert"))
                            .on_hover_text("Put back the committed lines")
                            .clicked()
                        {
                            action = Some(PopupAction::Revert(index));
                        }
                        if !old.is_empty()
                            && ui
                                .button("Copy")
                                .on_hover_text("Copy the committed lines")
                                .clicked()
                        {
                            ui.ctx().copy_text(old.clone());
                        }
                        if ui
                            .add(egui::Button::new("×").frame(false))
                            .on_hover_text("Close")
                            .clicked()
                        {
                            action = Some(PopupAction::Close);
                        }
                    });
                    if old.is_empty() {
                        ui.weak("New lines: the last commit had nothing here.");
                    } else {
                        let fill = palette
                            .diff_deleted
                            .unwrap_or_else(|| palette.deleted_lines.gamma_multiply(0.18));
                        egui::ScrollArea::both()
                            .max_height(320.0)
                            .auto_shrink([true, true])
                            .show(ui, |ui| {
                                egui::Frame::NONE
                                    .fill(fill)
                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                    .corner_radius(3.0)
                                    .show(ui, |ui| {
                                        let text = old.trim_end_matches(['\n', '\r']);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(text)
                                                    .font(font)
                                                    .color(palette.text),
                                            )
                                            .extend()
                                            .selectable(true),
                                        );
                                    });
                            });
                    }
                });
            });
        if action.is_none()
            && !clicked_now
            && (shown.response.clicked_elsewhere()
                || ui.input(|i| i.key_pressed(egui::Key::Escape)))
        {
            action = Some(PopupAction::Close);
        }
        match action {
            Some(PopupAction::Go(index)) => {
                let line = self.line_changes.ranges()[index].new.start;
                self.line_changes.open = Some((line, snapshot.revision));
                self.go_to_line_start(snapshot, line)?;
            }
            Some(PopupAction::Revert(index)) => {
                self.line_changes.open = None;
                let range = self.line_changes.ranges()[index].clone();
                self.revert_change(id, session, snapshot, &range, now)?;
            }
            Some(PopupAction::Close) => self.line_changes.open = None,
            None => {}
        }
        Ok(())
    }

    fn go_to_line_start(
        &mut self,
        snapshot: &TextSnapshot,
        line: usize,
    ) -> Result<(), super::EditorError> {
        let byte = snapshot
            .text
            .line_start(line.min(snapshot.text.line_count() - 1));
        self.request_navigation(
            snapshot,
            super::Navigation {
                revision: snapshot.revision,
                range: byte..byte,
                selection: Some(super::TextSelection::caret(&snapshot.text, byte)?),
                reveal: super::Scroll::Center,
                focus: true,
            },
        )
    }

    /// Put back the committed lines of `range`.
    fn revert_change(
        &mut self,
        id: egui::Id,
        session: &mut dyn super::TextSession,
        snapshot: &mut TextSnapshot,
        range: &ChangeRange,
        now: f64,
    ) -> Result<(), super::EditorError> {
        if self.settings.read_only {
            return Ok(());
        }
        let text = &snapshot.text;
        let last = text.line_count();
        let start = text.line_start(range.new.start.min(last));
        let end = text.line_start(range.new.end.min(last));
        let mut old = self.line_changes.old_text(range);
        // In the file's own line endings.
        let first_line = text.range_text(0..text.line_start(1.min(last)));
        if first_line.ends_with("\r\n") && !old.contains("\r\n") {
            old = old.replace('\n', "\r\n");
        }
        session.end_undo_group();
        let caret = super::TextSelection {
            anchor: start,
            head: start,
        };
        self.apply_edit(
            id,
            session,
            snapshot,
            super::TextEdit {
                range: start..end,
                replacement: old,
            },
            caret,
            now,
        )?;
        session.end_undo_group();
        Ok(())
    }

    /// The change at the caret's line, reverted (Revert Lines).
    pub(super) fn revert_change_at_caret(
        &mut self,
        id: egui::Id,
        session: &mut dyn super::TextSession,
        snapshot: &mut TextSnapshot,
        now: f64,
    ) -> Result<(), super::EditorError> {
        if self.line_changes.current(snapshot.revision).is_none() {
            return Ok(());
        }
        let line = snapshot.text.line_of(self.selection.head);
        let found = self
            .line_changes
            .ranges()
            .iter()
            .find(|r| r.new.contains(&line) || (r.new.is_empty() && r.new.start == line))
            .cloned();
        if let Some(range) = found {
            self.line_changes.open = None;
            self.revert_change(id, session, snapshot, &range, now)?;
        }
        Ok(())
    }

    /// To the next (or previous) change since the last commit, round the end.
    pub(super) fn go_to_line_change(
        &mut self,
        snapshot: &TextSnapshot,
        forward: bool,
    ) -> Result<(), super::EditorError> {
        let line = snapshot.text.line_of(self.selection.head);
        let ranges = self.line_changes.ranges();
        let target = if forward {
            ranges.iter().find(|r| r.new.start > line).or(ranges.first())
        } else {
            ranges
                .iter()
                .rev()
                .find(|r| r.new.start < line)
                .or(ranges.last())
        };
        if let Some(target) = target.map(|r| r.new.start) {
            self.go_to_line_start(snapshot, target)?;
        }
        Ok(())
    }
}

/// `text` with CRLFs as LFs: a checkout may have CRLFs where Git keeps LFs,
/// and that's no change. Lines stay where they are.
fn without_returns(text: TextBuffer) -> TextBuffer {
    let string = text.to_string();
    if string.contains('\r') {
        TextBuffer::from(string.replace("\r\n", "\n").as_str())
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(old: &str, new: &str) -> LineChanges {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ranges = compare(
            &without_returns(TextBuffer::from(old)),
            &without_returns(TextBuffer::from(new)),
            &cancel,
        )
        .unwrap();
        LineChanges {
            baseline: Some(Baseline {
                id: 1,
                text: TextBuffer::from(old),
            }),
            found: Some((1, 1, ranges.into())),
            ..Default::default()
        }
    }

    #[test]
    fn lines_are_marked_added_changed_or_deleted_above() {
        let c = changes("a\nb\nc\nd\n", "a\nB\nc\nnew\n");
        assert_eq!(c.mark(0), (None, None));
        assert_eq!(c.mark(1), (Some((LineMark::Modified, 0)), None));
        assert_eq!(c.mark(2), (None, None));
        assert_eq!(c.mark(3), (Some((LineMark::Modified, 1)), None));
        let c = changes("a\nb\nc\n", "a\nc\nadded\n");
        assert_eq!(c.mark(1), (None, Some(0)));
        assert_eq!(c.mark(2), (Some((LineMark::Added, 1)), None));
        assert_eq!(c.old_text(&c.ranges()[0]), "b\n");
    }

    #[test]
    fn line_endings_alone_are_no_change() {
        let c = changes("a\nb\n", "a\r\nb\r\n");
        assert!(c.ranges().is_empty());
    }
}
