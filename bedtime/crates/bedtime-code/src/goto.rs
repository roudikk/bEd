//! Going places in the editor: Go to Line (Ctrl+G, `line` or
//! `line:column`, as IntelliJ's and VS Code's) and Recent Files (Ctrl+E,
//! IntelliJ's: the files last worked in, newest first, the one before the
//! current file chosen so Enter goes back to it).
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
use bevy::prelude::*;
use std::path::{Path, PathBuf};

/// Put the caret at a line (and column) of the focused editor.
pub struct GoToLine;
impl Action for GoToLine {
    const KEY: &'static str = "code.go_to_line";
    const LABEL: &'static str = "Go to Line…";
}

/// The files last worked in.
pub struct RecentFiles;
impl Action for RecentFiles {
    const KEY: &'static str = "code.recent_files";
    const LABEL: &'static str = "Recent Files";
}

/// Ctrl+Tab: with Ctrl held, Tab steps through the files last worked in
/// (the one before first); letting Ctrl go opens the one chosen, as
/// IntelliJ's and VS Code's switchers.
pub struct Switcher;
impl Action for Switcher {
    const KEY: &'static str = "code.switcher";
    const LABEL: &'static str = "Switcher";
}

/// The most files Recent Files keeps.
const KEEP: usize = 50;

pub(crate) fn install(app: &mut App) {
    app.init_resource::<LineBox>()
        .init_resource::<Recent>()
        .add_action_handler::<GoToLine>(Handler::new(open_line_box).available_when(|world, panel| {
            panel.is_some_and(|panel| world.get::<EditorPanel>(panel).is_some())
        }))
        .add_action_handler::<RecentFiles>(Handler::new(open_recent))
        .add_action_handler::<Switcher>(Handler::new(open_switcher))
        .add_modal(draw_line_box)
        .add_modal(draw_recent)
        .add_systems(Update, (follow_focus, open_chosen));
}

// --- Go to Line ---

#[derive(Resource, Default)]
struct LineBox {
    /// The editor it moves, while open.
    editor: Option<Entity>,
    text: String,
    /// The caret's line and column, and the text's lines, when it opened.
    at: (usize, usize, usize),
    focus: bool,
    surface: Option<Entity>,
}

fn open_line_box(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    let (line, column, lines) =
        crate::editor::caret_position(world, panel).ok_or("No editor is focused")?;
    *world.resource_mut::<LineBox>() = LineBox {
        editor: Some(panel),
        text: String::new(),
        at: (line, column, lines),
        focus: true,
        surface: None,
    };
    Ok(())
}

/// `12` or `12:5` (from 1) as a zero-based line and column.
fn parse_position(text: &str) -> Option<(usize, Option<usize>)> {
    let text = text.trim();
    let (line, column) = match text.split_once([':', ',']) {
        Some((line, column)) => (line.trim(), Some(column.trim())),
        None => (text, None),
    };
    let line: usize = line.parse().ok()?;
    let column = match column {
        Some("") | None => None,
        Some(column) => Some(column.parse::<usize>().ok()?.max(1) - 1),
    };
    Some((line.max(1) - 1, column))
}

fn draw_line_box(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut state = world.resource_mut::<LineBox>();
    let Some(editor) = state.editor else {
        return false;
    };
    if *state.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("go-to-line", context.surface));
    let screen = ctx.content_rect();
    let area = egui::Modal::default_area(id.with("area")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, screen.height() * 0.15),
    );
    let (line, column, lines) = state.at;
    let parsed = parse_position(&state.text);
    let valid = parsed.is_some_and(|(line, _)| line < lines);
    let mut go = None;
    let mut close = false;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(320.0);
            ui.label(egui::RichText::new("Go to Line").strong());
            ui.add_space(4.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut state.text)
                    .hint_text(format!("{}:{}", line + 1, column + 1))
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut state.focus) {
                field.request_focus();
            }
            ui.add_space(2.0);
            let (note, ink) = match parsed {
                _ if state.text.trim().is_empty() => (
                    format!("Line {} of {lines} · line or line:column", line + 1),
                    color(context.theme.palette.muted),
                ),
                Some((line, _)) if line < lines => (
                    format!("Enter goes to line {}", line + 1),
                    color(context.theme.palette.muted),
                ),
                Some(_) => (
                    format!("The file has {lines} lines"),
                    color(context.theme.palette.error),
                ),
                None => (
                    "A line, or line:column".to_owned(),
                    color(context.theme.palette.error),
                ),
            };
            ui.label(egui::RichText::new(note).color(ink).small());
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            } else if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if valid {
                    go = parsed;
                }
                close = valid;
                if !valid {
                    state.focus = true;
                }
            }
        });
    if shown.should_close() {
        close = true;
    }
    if close {
        state.editor = None;
    }
    if let Some((line, column)) = go {
        crate::editor::go_to_position(world, editor, line, column);
    }
    true
}

// --- Recent Files ---

#[derive(Resource, Default)]
struct Recent {
    /// Newest first.
    files: Vec<PathBuf>,
    open: bool,
    state: PickerState,
    rows: RecentRows,
    chosen: Option<PathBuf>,
    surface: Option<Entity>,
    /// Opened by Ctrl+Tab: letting Ctrl go chooses.
    switching: bool,
}

#[derive(Default)]
struct RecentRows {
    /// Each file and how it's shown (relative to the root).
    items: Vec<(PathBuf, String)>,
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for RecentRows {
    fn filter(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.shown = (0..self.items.len()).map(|index| (index, Vec::new())).collect();
            return;
        }
        let query = picker::FuzzyQuery::new(query);
        let mut scored: Vec<(i32, usize, Vec<usize>)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, (path, _))| {
                let name = path.file_name()?.to_string_lossy();
                query.score(&name).map(|(score, at)| (score, index, at))
            })
            .collect();
        // Best match first; among equals, the most recent.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.shown = scored.into_iter().map(|(_, index, at)| (index, at)).collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        let (path, _) = &self.items[self.shown[row].0];
        path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let (path, relative) = &self.items[*index];
        let palette = &context.theme.palette;
        let (text, accent, muted) = (color(palette.text), color(palette.accent), color(palette.muted));
        let font = egui::FontId::proportional(context.metrics.font_size);
        let icon = bedtime_ui::file_icon(path);
        let ink = bedtime_ui::icon_tint(icon)
            .map(|rgb| color(bedtime_ui::tint(palette, rgb)))
            .unwrap_or(muted);
        let side = 16.0;
        context
            .frame(ui)
            .icon_tinted(icon, [rect.left() + 8.0, rect.center().y - side / 2.0], side, ink);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let job = picker::highlighted(&name, matched, font.clone(), text, accent);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let x = rect.left() + 8.0 + side + 8.0;
        let width = galley.size().x;
        ui.painter()
            .galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, text);
        let folder = Path::new(relative)
            .parent()
            .map(|folder| folder.display().to_string())
            .unwrap_or_default();
        let detail = ui.fonts_mut(|fonts| fonts.layout_no_wrap(folder, font, muted));
        let clip = egui::Rect::from_min_max(
            egui::pos2(x + width + 16.0, rect.top()),
            egui::pos2(rect.right() - 8.0, rect.bottom()),
        );
        if clip.width() > 40.0 {
            ui.painter().with_clip_rect(clip).galley(
                egui::pos2(clip.left(), rect.center().y - detail.size().y / 2.0),
                detail,
                muted,
            );
        }
    }
}

/// The focused editor's file goes to the front of the recent files.
fn follow_focus(world: &mut World) {
    let Some(layout) = world.bedtime().layouts().active() else {
        return;
    };
    let Some(panel) = world.bedtime().layouts().focused_panel(layout) else {
        return;
    };
    if world.get::<EditorPanel>(panel).is_none() {
        return;
    }
    let Some(file) = world
        .get::<DocumentReference>(panel)
        .map(DocumentReference::document)
        .and_then(|document| world.bedtime().document_file(document))
    else {
        return;
    };
    let mut recent = world.resource_mut::<Recent>();
    if recent.files.first() == Some(&file) {
        return;
    }
    recent.files.retain(|known| *known != file);
    recent.files.insert(0, file);
    recent.files.truncate(KEEP);
}

fn open_switcher(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let mut recent = world.resource_mut::<Recent>();
    // Again while it shows: the next one.
    if recent.open && recent.switching {
        let len = recent.rows.len().max(1);
        recent.state.selected = (recent.state.selected + 1) % len;
        return Ok(());
    }
    drop(recent);
    open_recent(world, invocation)?;
    world.resource_mut::<Recent>().switching = true;
    Ok(())
}

fn open_recent(world: &mut World, _: ActionInvocation) -> ActionResult {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let mut recent = world.resource_mut::<Recent>();
    // Files since deleted aren't offered.
    recent.files.retain(|file| file.exists());
    let items = recent
        .files
        .iter()
        .map(|file| {
            let shown = root
                .as_ref()
                .and_then(|root| file.strip_prefix(root).ok())
                .unwrap_or(file)
                .display()
                .to_string();
            (file.clone(), shown)
        })
        .collect();
    recent.rows = RecentRows {
        items,
        shown: Vec::new(),
    };
    recent.rows.filter("");
    // The file before this one: Ctrl+E, Enter goes back.
    recent.state = PickerState::at(usize::from(recent.rows.len() > 1));
    recent.open = true;
    recent.switching = false;
    recent.surface = None;
    Ok(())
}

fn draw_recent(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut recent = world.resource_mut::<Recent>();
    if !recent.open {
        return false;
    }
    if *recent.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("recent-files", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(240.0, 620.0);
    let area = egui::Modal::default_area(id.with("area")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, screen.height() * 0.1),
    );
    let state = &mut *recent;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.label(egui::RichText::new("Recent Files").strong());
            ui.add_space(4.0);
            Picker::new(id, egui::Pos2::ZERO, width)
                .hint("Type to filter")
                .empty("No files opened yet")
                .show_inside(ui, context, &mut state.state, &mut state.rows)
        });
    let mut close = false;
    // The switcher: Tab (with Ctrl still held) steps on, Shift+Tab back.
    if state.switching {
        let len = state.rows.len().max(1);
        let ctrl = egui::Modifiers::CTRL;
        if ui.input_mut(|i| i.consume_key(ctrl, egui::Key::Tab)) {
            state.state.selected = (state.state.selected + 1) % len;
        }
        if ui.input_mut(|i| i.consume_key(ctrl | egui::Modifiers::SHIFT, egui::Key::Tab)) {
            state.state.selected = (state.state.selected + len - 1) % len;
        }
    }
    // Ctrl let go chooses what's selected.
    if state.switching && !ui.input(|i| i.modifiers.command) {
        if let Some((index, _)) = state.rows.shown.get(state.state.selected) {
            state.chosen = Some(state.rows.items[*index].0.clone());
        }
        state.open = false;
        state.switching = false;
        return true;
    }
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            if let Some((index, _)) = state.rows.shown.get(row) {
                state.chosen = Some(state.rows.items[*index].0.clone());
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
    let Some(file) = world.resource_mut::<Recent>().chosen.take() else {
        return;
    };
    let _ = world.bedtime_mut().open_path(&file, PathOptions::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_read_as_line_and_column() {
        assert_eq!(parse_position("12"), Some((11, None)));
        assert_eq!(parse_position(" 12:5 "), Some((11, Some(4))));
        assert_eq!(parse_position("3,1"), Some((2, Some(0))));
        assert_eq!(parse_position("0"), Some((0, None)));
        assert_eq!(parse_position("7:"), Some((6, None)));
        assert_eq!(parse_position("x"), None);
        assert_eq!(parse_position("4:y"), None);
    }

    #[test]
    fn recent_files_filter_by_name_newest_first() {
        let mut rows = RecentRows {
            items: vec![
                (PathBuf::from("/p/src/main.rs"), "src/main.rs".into()),
                (PathBuf::from("/p/README.md"), "README.md".into()),
                (PathBuf::from("/p/src/mod.rs"), "src/mod.rs".into()),
            ],
            shown: Vec::new(),
        };
        rows.filter("");
        assert_eq!(rows.len(), 3);
        rows.filter("rs");
        let names: Vec<String> = (0..rows.len()).map(|row| rows.label(row)).collect();
        assert!(!names.contains(&"README.md".to_owned()) || names[0] != "README.md");
        rows.filter("main");
        assert_eq!(rows.label(0), "main.rs");
    }
}
