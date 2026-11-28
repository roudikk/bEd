//! Search Everywhere, as IntelliJ's (Shift twice): one box that finds the
//! workspace's files, its symbols (the language server's
//! `workspace/symbol`) and the app's actions, best matches first. Enter
//! opens the file or symbol, or runs the action.
use crate::EditorPanel;
use crate::lsp::WorkspaceSymbol;
use bedtime_ui::{
    BuiltinIcon, UiContext, egui,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
    theme::color,
};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionId, ActionInvocation, ActionRegistry, ActionRequest,
    ActionRequests, ActionResult, BedtimeWorldExt as _, Handler, InvocationContext,
    ManagedTask, ManagedWork, PathOptions, Root,
};
use bedtime_ui::layouts::ModalAppExt as _;
use bevy::{input::keyboard::KeyCode, prelude::*};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// Find anything: files, symbols, actions.
pub struct SearchEverywhere;
impl Action for SearchEverywhere {
    const KEY: &'static str = "code.search_everywhere";
    const LABEL: &'static str = "Search Everywhere";
}

/// Two taps of Shift this close together open it.
const DOUBLE_SHIFT: Duration = Duration::from_millis(400);
/// Symbols are asked for once typing pauses this long.
const ASK_AFTER: Duration = Duration::from_millis(150);
/// The most files listed.
const MOST_FILES: usize = 50_000;

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Everywhere>()
        .add_action_handler::<SearchEverywhere>(Handler::new(open))
        .add_modal(draw)
        .add_systems(Update, (double_shift, ask_symbols, run_chosen));
}

#[derive(Clone)]
enum Item {
    /// A file: its path, and where it is relative to the root (shown).
    File(PathBuf, PathBuf),
    Symbol(WorkspaceSymbol),
    Action(ActionId, &'static str),
}

/// Its tabs, as IntelliJ's: what it looks among. The one chosen is kept
/// for the next time (IntelliJ 2026.2).
const SCOPES: [&str; 4] = ["All", "Files", "Symbols", "Actions"];

#[derive(Default)]
struct Rows {
    /// Into `SCOPES`.
    scope: usize,
    items: Vec<Item>,
    /// Into `items`, best first, with the matched characters.
    shown: Vec<(usize, Vec<usize>)>,
}

impl Rows {
    /// The name matched against, borrowed: no copy per item per keystroke.
    fn name(&self, index: usize) -> std::borrow::Cow<'_, str> {
        match &self.items[index] {
            Item::File(path, _) => path.file_name().unwrap_or_default().to_string_lossy(),
            Item::Symbol(symbol) => std::borrow::Cow::Borrowed(&symbol.name),
            Item::Action(_, label) => std::borrow::Cow::Borrowed(label),
        }
    }

    fn text(&self, index: usize) -> String {
        match &self.items[index] {
            Item::File(path, _) => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            Item::Symbol(symbol) => symbol.name.clone(),
            Item::Action(_, label) => (*label).to_owned(),
        }
    }
}

impl PickerRows for Rows {
    fn filter(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.shown.clear();
            return;
        }
        let query = picker::FuzzyQuery::new(query);
        let mut scored: Vec<(i32, usize, usize, Vec<usize>)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                // Symbols first, then files, then actions, among equals.
                let order = match item {
                    Item::Symbol(_) => 0,
                    Item::File(..) => 1,
                    Item::Action(..) => 2,
                };
                if self.scope != 0 && self.scope != [2, 1, 3][order] {
                    return None;
                }
                query.score(&self.name(index)).map(|(score, at)| (score, order, index, at))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        scored.truncate(200);
        self.shown = scored.into_iter().map(|(_, _, index, at)| (index, at)).collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        self.text(self.shown[row].0)
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let palette = &context.theme.palette;
        let (text, accent, muted) = (color(palette.text), color(palette.accent), color(palette.muted));
        let font = egui::FontId::proportional(context.metrics.font_size);
        let (icon, ink, detail) = match &self.items[*index] {
            Item::File(path, relative) => {
                let icon = bedtime_ui::file_icon(path);
                let ink = bedtime_ui::icon_tint(icon)
                    .map(|rgb| color(bedtime_ui::tint(palette, rgb)))
                    .unwrap_or(muted);
                let folder = relative.parent().map(|p| p.display().to_string()).unwrap_or_default();
                (icon, ink, folder)
            }
            Item::Symbol(symbol) => {
                let (icon, ink) = match symbol.kind {
                    5 | 10 | 11 | 23 => (BuiltinIcon::SymbolInterface, color(palette.syntax.r#type)),
                    6 | 9 | 12 => (BuiltinIcon::SymbolFunction, color(palette.syntax.function)),
                    _ => (BuiltinIcon::SymbolVariable, color(palette.syntax.property)),
                };
                let file = symbol.location.uri.path();
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let detail = match symbol.container.is_empty() {
                    true => name.into_owned(),
                    false => format!("{}  {name}", symbol.container),
                };
                (icon, ink, detail)
            }
            Item::Action(..) => (BuiltinIcon::KeyCommand, muted, "Action".to_owned()),
        };
        let side = 16.0;
        context.frame(ui).icon_tinted(
            icon,
            [rect.left() + 8.0, rect.center().y - side / 2.0],
            side,
            ink,
        );
        let detail = ui.fonts_mut(|fonts| fonts.layout_no_wrap(detail, font.clone(), muted));
        let mut job = picker::highlighted(&self.text(*index), matched, font, text, accent);
        job.wrap.max_width = (rect.width() * 0.6).max(40.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let x = rect.left() + 8.0 + side + 8.0;
        let width = galley.size().x;
        ui.painter()
            .galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, text);
        let room = rect.right() - 8.0 - (x + width + 16.0);
        if room > 40.0 {
            let clip = egui::Rect::from_min_max(
                egui::pos2(x + width + 16.0, rect.top()),
                egui::pos2(rect.right() - 8.0, rect.bottom()),
            );
            ui.painter().with_clip_rect(clip).galley(
                egui::pos2(clip.left(), rect.center().y - detail.size().y / 2.0),
                detail,
                muted,
            );
        }
    }
}

#[derive(Resource, Default)]
struct Everywhere {
    open: bool,
    state: PickerState,
    rows: Rows,
    /// The workspace's files (relative to `root`), listed in the background.
    files: Option<Arc<Vec<PathBuf>>>,
    listing: Option<ManagedTask<Vec<PathBuf>>>,
    root: Option<PathBuf>,
    /// The editor whose server is asked for symbols.
    editor: Option<Entity>,
    symbols: Vec<WorkspaceSymbol>,
    /// The query symbols were asked for, its ticket, and when it last changed.
    asked: Option<(String, u64)>,
    changed_at: Option<Instant>,
    last_query: String,
    /// What was chosen, done once the popup's gone.
    chosen: Option<Item>,
    surface: Option<Entity>,
}

impl Everywhere {
    fn rebuild(&mut self, actions: &[(ActionId, &'static str)]) {
        let mut items: Vec<Item> = self.symbols.iter().cloned().map(Item::Symbol).collect();
        if let (Some(files), Some(root)) = (&self.files, &self.root) {
            items.extend(files.iter().map(|path| Item::File(root.join(path), path.clone())));
        }
        items.extend(actions.iter().map(|(id, label)| Item::Action(id.clone(), label)));
        self.rows.items = items;
        self.rows.filter(&self.state.query);
    }
}

fn open(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let editor = invocation
        .entity
        .filter(|panel| world.get::<EditorPanel>(*panel).is_some())
        .or_else(|| {
            world
                .query_filtered::<Entity, With<EditorPanel>>()
                .iter(world)
                .find(|panel| crate::lsp::server_of(world, *panel).is_some())
        });
    let actions = actions(world);
    let mut everywhere = world.resource_mut::<Everywhere>();
    everywhere.open = true;
    everywhere.state = PickerState::default();
    everywhere.editor = editor;
    everywhere.symbols.clear();
    everywhere.asked = None;
    everywhere.surface = None;
    let stale = everywhere.root != root;
    if stale {
        everywhere.files = None;
        everywhere.root = root.clone();
    }
    everywhere.rebuild(&actions);
    // The files, listed once per root (again after it changes).
    if (stale || everywhere.files.is_none()) && everywhere.listing.is_none()
        && let Some(root) = root
    {
        let task = world.resource_mut::<ManagedWork>().spawn_task(
            None,
            "List the workspace's files",
            move |_| list_files(&root),
        );
        world.resource_mut::<Everywhere>().listing = task.ok();
    }
    Ok(())
}

fn actions(world: &World) -> Vec<(ActionId, &'static str)> {
    world
        .get_resource::<ActionRegistry>()
        .map(|registry| {
            registry
                .actions()
                .filter(|(id, _)| id.as_str() != SearchEverywhere::KEY)
                .map(|(id, label)| (id.clone(), label))
                .collect()
        })
        .unwrap_or_default()
}

/// The files under `root` (relative), past what builds and tools keep.
fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("build" | "target" | "node_modules" | ".gradle" | ".kotlin" | ".idea")
            )
        })
        .build();
    for entry in walker.flatten() {
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && let Ok(relative) = entry.path().strip_prefix(root)
        {
            found.push(relative.to_owned());
            if found.len() >= MOST_FILES {
                break;
            }
        }
    }
    found
}

/// Shift tapped twice (with nothing else between): Search Everywhere.
fn double_shift(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut last: Local<Option<Instant>>,
    mut clean: Local<bool>,
    mut requests: ResMut<ActionRequests>,
) {
    let Some(keys) = keys else {
        return;
    };
    let shift = [KeyCode::ShiftLeft, KeyCode::ShiftRight];
    // Another key while Shift's down: not a tap.
    if keys.get_just_pressed().any(|key| !shift.contains(key)) {
        *clean = false;
        *last = None;
    }
    if keys.any_just_pressed(shift) {
        *clean = true;
    }
    if keys.any_just_released(shift) && *clean {
        let now = Instant::now();
        if last.is_some_and(|at| now - at < DOUBLE_SHIFT) {
            *last = None;
            requests.invoke::<SearchEverywhere>();
        } else {
            *last = Some(now);
        }
    }
}

/// Ask the server for symbols once typing pauses; take its answers.
fn ask_symbols(world: &mut World) {
    let mut everywhere = world.resource_mut::<Everywhere>();
    if let Some(found) = everywhere.listing.as_ref().and_then(|task| task.try_recv().ok()) {
        everywhere.listing = None;
        everywhere.files = Some(Arc::new(found));
        let actions = actions(world);
        world.resource_mut::<Everywhere>().rebuild(&actions);
    }
    let everywhere = world.resource::<Everywhere>();
    if !everywhere.open {
        return;
    }
    let query = everywhere.state.query.trim().to_owned();
    let paused = everywhere
        .changed_at
        .is_some_and(|at| at.elapsed() >= ASK_AFTER);
    let asked = everywhere.asked.as_ref().map(|(asked, _)| asked.as_str());
    if query.len() < 2 || !paused || asked == Some(query.as_str()) {
        return;
    }
    let Some(editor) = everywhere.editor else {
        return;
    };
    if let Ok(ticket) = crate::lsp::ask_symbols(world, editor, query.clone()) {
        world.resource_mut::<Everywhere>().asked = Some((query, ticket));
    } else {
        world.resource_mut::<Everywhere>().asked = Some((query, 0));
    }
}

/// The server's symbols for the query asked with `ticket`.
pub(crate) fn found_symbols(world: &mut World, ticket: u64, symbols: Vec<WorkspaceSymbol>) {
    let actions = actions(world);
    let mut everywhere = world.resource_mut::<Everywhere>();
    if everywhere.asked.as_ref().is_none_or(|(_, asked)| *asked != ticket) {
        return;
    }
    everywhere.symbols = symbols;
    everywhere.rebuild(&actions);
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut everywhere = world.resource_mut::<Everywhere>();
    if !everywhere.open {
        return false;
    }
    if *everywhere.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("search-everywhere", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(240.0, 760.0);
    let area = egui::Modal::default_area(id.with("area")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, screen.height() * 0.1),
    );
    let state = &mut *everywhere;
    // Tab and Shift+Tab go through the tabs.
    let step = ctx.input_mut(|i| {
        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab) {
            Some(SCOPES.len() - 1)
        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
            Some(1)
        } else {
            None
        }
    });
    let mut scope = state.rows.scope;
    if let Some(step) = step {
        scope = (scope + step) % SCOPES.len();
    }
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                for (index, name) in SCOPES.iter().enumerate() {
                    if ui.selectable_label(scope == index, *name).clicked() {
                        scope = index;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Tab: next");
                });
            });
            if scope != state.rows.scope {
                state.rows.scope = scope;
                let query = state.state.query.clone();
                state.rows.filter(&query);
                state.state.selected = 0;
            }
            Picker::new(id, egui::Pos2::ZERO, width)
                .hint("Search files, symbols and actions")
                .empty("Nothing found")
                .show_inside(ui, context, &mut state.state, &mut state.rows)
        });
    if state.state.query != state.last_query {
        state.last_query = state.state.query.clone();
        state.changed_at = Some(Instant::now());
    }
    let mut close = false;
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            if let Some((index, _)) = state.rows.shown.get(row) {
                state.chosen = Some(state.rows.items[*index].clone());
            }
            close = true;
        }
        Some(PickerEvent::Escaped | PickerEvent::ClickedOutside) => close = true,
        _ => close |= shown.should_close(),
    }
    if close {
        state.open = false;
        state.symbols.clear();
    }
    true
}

/// Open or run what was chosen, once the popup's gone.
fn run_chosen(world: &mut World) {
    let Some(item) = world.resource_mut::<Everywhere>().chosen.take() else {
        return;
    };
    match item {
        Item::File(path, _) => {
            let _ = world.bedtime_mut().open_path(&path, PathOptions::default());
        }
        Item::Symbol(symbol) => {
            let start = symbol.location.range.start;
            let options = PathOptions {
                line: Some((start.line, start.character)),
                ..default()
            };
            let _ = world
                .bedtime_mut()
                .open_path(&symbol.location.uri.path(), options);
        }
        Item::Action(action, _) => world.resource_mut::<ActionRequests>().submit(ActionRequest {
            action,
            context: InvocationContext::Focused,
            source: None,
        }),
    }
}
