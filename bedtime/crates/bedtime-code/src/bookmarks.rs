//! Bookmarks, as IntelliJ's: F11 marks the caret's line (a ribbon by its
//! number), Shift+F11 lists them all to go to one. They're kept by file and
//! line for the session.
use crate::EditorPanel;
use bedtime_ui::{
    UiContext, egui,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
    theme::color,
};
use bedtime_ui::layouts::ModalAppExt as _;
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _,
    DocumentReference, Handler, PathOptions, Root,
};
use bevy::{input::keyboard::KeyCode, prelude::*};
use std::path::{Path, PathBuf};

/// Mark the caret's line, or unmark it.
pub struct ToggleBookmark;
impl Action for ToggleBookmark {
    const KEY: &'static str = "code.toggle_bookmark";
    const LABEL: &'static str = "Toggle Bookmark";
    const DEFAULT_KEYS: &'static [bedtime_workbench::KeyChord] =
        &[bedtime_workbench::KeyChord::new(bedtime_workbench::Modifiers::NONE, KeyCode::F11)];
}

/// Every bookmark, to go to one.
pub struct ShowBookmarks;
impl Action for ShowBookmarks {
    const KEY: &'static str = "code.show_bookmarks";
    const LABEL: &'static str = "Bookmarks";
    const DEFAULT_KEYS: &'static [bedtime_workbench::KeyChord] =
        &[bedtime_workbench::KeyChord::new(bedtime_workbench::Modifiers::SHIFT, KeyCode::F11)];
}

/// The bookmarks, newest first: each file and line (from 0).
#[derive(Resource, Default)]
pub struct Bookmarks {
    pub marks: Vec<(PathBuf, usize)>,
    open: bool,
    state: PickerState,
    rows: Rows,
    chosen: Option<(PathBuf, usize)>,
    surface: Option<Entity>,
}

impl Bookmarks {
    /// The marked lines of `file`, in order.
    pub fn lines(&self, file: &Path) -> Vec<usize> {
        let mut lines: Vec<usize> = self
            .marks
            .iter()
            .filter(|(at, _)| at == file)
            .map(|(_, line)| *line)
            .collect();
        lines.sort_unstable();
        lines
    }

    /// Mark `line` of `file`, or unmark it; whether it's marked now.
    pub fn toggle(&mut self, file: &Path, line: usize) -> bool {
        let before = self.marks.len();
        self.marks.retain(|(at, marked)| !(at == file && *marked == line));
        if self.marks.len() == before {
            self.marks.insert(0, (file.to_owned(), line));
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
struct Rows {
    /// Each bookmark: file, line, how it's shown, and its line's text.
    items: Vec<(PathBuf, usize, String, String)>,
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for Rows {
    fn filter(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.shown = (0..self.items.len()).map(|i| (i, Vec::new())).collect();
            return;
        }
        let query = picker::FuzzyQuery::new(query);
        let mut scored: Vec<(i32, usize, Vec<usize>)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, (_, _, _, text))| {
                query.score(text).map(|(score, at)| (score, index, at))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.shown = scored.into_iter().map(|(_, index, at)| (index, at)).collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        let (_, _, place, text) = &self.items[self.shown[row].0];
        format!("{text} — {place}")
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let (path, _, place, text) = &self.items[*index];
        let palette = &context.theme.palette;
        let font = egui::FontId::monospace(context.metrics.font_size - 1.0);
        let side = 16.0;
        let icon = bedtime_ui::file_icon(path);
        let ink = bedtime_ui::icon_tint(icon)
            .map(|rgb| color(bedtime_ui::tint(palette, rgb)))
            .unwrap_or(color(palette.muted));
        context
            .frame(ui)
            .icon_tinted(icon, [rect.left() + 8.0, rect.center().y - side / 2.0], side, ink);
        let mut job = picker::highlighted(text, matched, font.clone(), color(palette.text), color(palette.accent));
        job.wrap.max_width = (rect.width() * 0.65).max(40.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let x = rect.left() + 8.0 + side + 8.0;
        ui.painter()
            .galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, color(palette.text));
        let detail = ui.fonts_mut(|fonts| {
            fonts.layout_no_wrap(place.clone(), egui::FontId::proportional(context.metrics.font_size - 1.0), color(palette.muted))
        });
        ui.painter().galley(
            egui::pos2(rect.right() - 8.0 - detail.size().x, rect.center().y - detail.size().y / 2.0),
            detail,
            color(palette.muted),
        );
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Bookmarks>()
        .add_action_handler::<ToggleBookmark>(Handler::new(toggle).available_when(|world, panel| {
            panel.is_some_and(|panel| world.get::<EditorPanel>(panel).is_some())
        }))
        .add_action_handler::<ShowBookmarks>(Handler::new(show))
        .add_modal(draw)
        .add_systems(Update, open_chosen);
}

fn toggle(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    let file = world
        .get::<DocumentReference>(panel)
        .and_then(|r| world.bedtime().document_file(r.document()))
        .ok_or("It isn't a file")?;
    let (line, _, _) = crate::editor::caret_position(world, panel).ok_or("No editor is focused")?;
    world.resource_mut::<Bookmarks>().toggle(&file, line);
    Ok(())
}

fn show(world: &mut World, _: ActionInvocation) -> ActionResult {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let marks = world.resource::<Bookmarks>().marks.clone();
    if marks.is_empty() {
        world.bedtime_mut().notify(bedtime_workbench::Notification::info(
            "No bookmarks: F11 marks the caret's line",
        ));
        return Ok(());
    }
    let items = marks
        .into_iter()
        .map(|(file, line)| {
            let text = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| text.lines().nth(line).map(|l| l.trim().to_owned()))
                .unwrap_or_default();
            let shown = root
                .as_ref()
                .and_then(|root| file.strip_prefix(root).ok())
                .unwrap_or(&file)
                .display()
                .to_string();
            let place = format!("{shown}:{}", line + 1);
            (file, line, place, text)
        })
        .collect();
    let mut bookmarks = world.resource_mut::<Bookmarks>();
    bookmarks.rows = Rows {
        items,
        shown: Vec::new(),
    };
    bookmarks.rows.filter("");
    bookmarks.state = PickerState::default();
    bookmarks.open = true;
    bookmarks.surface = None;
    Ok(())
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut bookmarks = world.resource_mut::<Bookmarks>();
    if !bookmarks.open {
        return false;
    }
    if *bookmarks.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("bookmarks", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(240.0, 720.0);
    let area = egui::Modal::default_area(id.with("area")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, screen.height() * 0.1),
    );
    let state = &mut *bookmarks;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.label(egui::RichText::new("Bookmarks").strong());
            ui.add_space(4.0);
            Picker::new(id, egui::Pos2::ZERO, width)
                .hint("Type to filter by the lines' text")
                .empty("No bookmark matches")
                .show_inside(ui, context, &mut state.state, &mut state.rows)
        });
    let mut close = false;
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            if let Some((index, _)) = state.rows.shown.get(row) {
                let (file, line, _, _) = &state.rows.items[*index];
                state.chosen = Some((file.clone(), *line));
            }
            close = true;
        }
        Some(PickerEvent::Escaped | PickerEvent::ClickedOutside) => close = true,
        _ => close |= shown.should_close(),
    }
    if close {
        state.open = false;
    }
    true
}

fn open_chosen(world: &mut World) {
    let Some((file, line)) = world.resource_mut::<Bookmarks>().chosen.take() else {
        return;
    };
    let options = PathOptions {
        line: Some((line as u32, 0)),
        ..default()
    };
    let _ = world.bedtime_mut().open_path(&file, options);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_marks_and_unmarks_a_line() {
        let mut bookmarks = Bookmarks::default();
        let file = Path::new("/p/a.kt");
        assert!(bookmarks.toggle(file, 3));
        assert!(bookmarks.toggle(file, 1));
        assert!(bookmarks.toggle(Path::new("/p/b.kt"), 3));
        assert_eq!(bookmarks.lines(file), [1, 3]);
        assert!(!bookmarks.toggle(file, 3));
        assert_eq!(bookmarks.lines(file), [1]);
    }
}
