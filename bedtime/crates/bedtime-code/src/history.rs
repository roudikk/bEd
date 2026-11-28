//! Back and Forward, as IntelliJ's Navigate Back and Forward: the places
//! the caret jumped from (another file, or far in the same one) are kept,
//! and Back returns to them in turn; Forward undoes a Back. Keys,
//! Cmd/Ctrl+Alt+Left and Right (Cmd+[ and ] on macOS), the keyboard's Back
//! and Forward keys and the mouse's side buttons all work.
use crate::EditorPanel;
use bedtime_document::TextBuffer;
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionHandler, ActionInvocation, ActionRequests, ActionResult,
    BedtimeWorldExt as _, DocumentReference, Handler, MenusAppExt as _, PathOptions,
    StandardMenu,
};
use bedtime_ui::{
    UiContext, egui,
    layouts::ModalAppExt as _,
    picker::{Picker, PickerEvent, PickerRows, PickerState},
    theme::color,
};
use bevy::{input::mouse::MouseButton, prelude::*};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// Go back to where the caret was before it jumped.
pub struct NavigateBack;
impl Action for NavigateBack {
    const KEY: &'static str = "code.navigate_back";
    const LABEL: &'static str = "Back";
}

/// Go forward again, after going back.
pub struct NavigateForward;
impl Action for NavigateForward {
    const KEY: &'static str = "code.navigate_forward";
    const LABEL: &'static str = "Forward";
}

/// IntelliJ's Recent Locations (Ctrl+Shift+E): the places the caret was,
/// newest first, each with its code; type to filter, Enter goes there.
pub struct RecentLocations;
impl Action for RecentLocations {
    const KEY: &'static str = "code.recent_locations";
    const LABEL: &'static str = "Recent Locations";
}

/// A move of more lines than this, in one go, is a jump.
const JUMP_LINES: usize = 10;
/// The places kept to go back to.
const KEPT: usize = 100;

/// A place the caret was: its file, line and column (UTF-16 units, as files
/// are opened at).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Spot {
    path: PathBuf,
    line: u32,
    column: u32,
    /// How the view was scrolled, to put it back so.
    scroll: (u32, u32),
}

#[derive(Resource, Default)]
struct History {
    back: Vec<Spot>,
    forward: Vec<Spot>,
    /// Where the focused editor's caret was last frame.
    last: Option<Spot>,
    /// Going to a place from the history, since when: arriving there (the
    /// file opening, then the caret going to its line) isn't a jump.
    going: Option<(Spot, Instant)>,
    /// A file just come to, and when: the caret going from its first line
    /// to where it was opened at isn't a jump.
    settling: Option<(PathBuf, Instant)>,
}

/// How long a file just opened has for its caret to reach where it was
/// opened at; and how long going Back or Forward has to arrive.
const SETTLE: Duration = Duration::from_millis(1500);
const ARRIVE: Duration = Duration::from_secs(5);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<History>()
        .add_action_handler::<NavigateBack>(
            Handler::new(back).available_when(|world, _| !world.resource::<History>().back.is_empty()),
        )
        .add_action_handler::<NavigateForward>(
            Handler::new(forward)
                .available_when(|world, _| !world.resource::<History>().forward.is_empty()),
        )
        .init_resource::<Locations>()
        .add_action_handler::<RecentLocations>(Handler::new(open_locations))
        .add_modal(draw_locations)
        .add_systems(Update, go_to_chosen)
        .add_menu_item::<RecentLocations>(StandardMenu::Edit, "navigate")
        .add_menu_item::<NavigateBack>(StandardMenu::Edit, "navigate")
        .add_menu_item::<NavigateForward>(StandardMenu::Edit, "navigate")
        .add_observer(editors_go_back)
        .add_systems(Update, (follow_caret, back_buttons));
}

/// Editors take Back's and Forward's keys before typing does (Ctrl+Alt+Left
/// would move by a word), even with nowhere to go.
fn editors_go_back(add: On<Add<EditorPanel>>, mut commands: Commands) {
    commands.entity(add.entity).insert((
        ActionHandler::<NavigateBack>::new(Handler::new(back)),
        ActionHandler::<NavigateForward>::new(Handler::new(forward)),
    ));
}

/// The focused editor's place, if an editor (of a file) is focused.
fn current(world: &World) -> Option<Spot> {
    let layouts = world.bedtime().layouts();
    let panel = layouts.focused_panel(layouts.active()?)?;
    let editor = world.get::<EditorPanel>(panel)?;
    let document = world.get::<DocumentReference>(panel)?.document();
    let workbench = world.bedtime();
    let path = workbench.document_file(document)?;
    let text: &TextBuffer = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle))
        .ok()?;
    let head = editor.view.selection().head().min(text.len());
    let line = text.line_of(head);
    let start = text.line_start(line);
    let column = text.range_text(start..head).encode_utf16().count();
    let offset = editor.view.scroll_offset();
    Some(Spot {
        path,
        line: line as u32,
        column: column as u32,
        scroll: (offset.x.max(0.0) as u32, offset.y.max(0.0) as u32),
    })
}

/// Whether moving from `from` to `to` is a jump: to another file, or far.
fn jumped(from: &Spot, to: &Spot) -> bool {
    from.path != to.path || from.line.abs_diff(to.line) as usize > JUMP_LINES
}

/// Keep where the caret jumped from.
fn follow_caret(world: &mut World) {
    let Some(now) = current(world) else {
        return;
    };
    let mut history = world.resource_mut::<History>();
    if let Some((going, since)) = &history.going {
        // Arrived (near its line), or given up on.
        if !jumped(going, &now) || since.elapsed() > ARRIVE {
            history.going = None;
        }
        history.last = Some(now);
        return;
    }
    let Some(last) = history.last.take() else {
        history.last = Some(now);
        return;
    };
    let settling = history
        .settling
        .as_ref()
        .is_some_and(|(path, since)| *path == now.path && since.elapsed() < SETTLE);
    if last.path != now.path {
        // Into another file: where it was left is a place to go back to;
        // where its caret goes in its first moments is where it opened.
        history.settling = Some((now.path.clone(), Instant::now()));
        remember(&mut history, last);
    } else if jumped(&last, &now) && !settling {
        remember(&mut history, last);
    }
    history.last = Some(now);
}

/// Keep `spot` to go back to; going somewhere new forgets what Back passed.
fn remember(history: &mut History, spot: Spot) {
    if history.back.last() != Some(&spot) {
        history.back.push(spot);
    }
    if history.back.len() > KEPT {
        history.back.remove(0);
    }
    history.forward.clear();
}

fn back(world: &mut World, _: ActionInvocation) -> ActionResult {
    let here = current(world);
    let mut history = world.resource_mut::<History>();
    let Some(to) = history.back.pop() else {
        return Ok(());
    };
    if let Some(here) = here {
        history.forward.push(here);
    }
    go(world, to)
}

fn forward(world: &mut World, _: ActionInvocation) -> ActionResult {
    let here = current(world);
    let mut history = world.resource_mut::<History>();
    let Some(to) = history.forward.pop() else {
        return Ok(());
    };
    if let Some(here) = here {
        history.back.push(here);
    }
    go(world, to)
}

fn go(world: &mut World, to: Spot) -> ActionResult {
    world.resource_mut::<History>().going = Some((to.clone(), Instant::now()));
    let options = PathOptions {
        line: Some((to.line, to.column)),
        ..default()
    };
    let opened = world.bedtime_mut().open_path(&to.path, options);
    match opened {
        Ok(panel) => {
            // The view as it was, not just its caret's line in sight.
            if let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
                editor
                    .view
                    .restore_scroll(bedtime_ui::egui::vec2(to.scroll.0 as f32, to.scroll.1 as f32));
            }
            Ok(())
        }
        Err(error) => {
            world.resource_mut::<History>().going = None;
            Err(error)
        }
    }
}

/// The mouse's side buttons and the keyboard's Back and Forward keys (which
/// egui doesn't hear of, so keymaps can't have them).
fn back_buttons(
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut actions: ResMut<ActionRequests>,
) {
    let button = |button| buttons.as_ref().is_some_and(|b| b.just_pressed(button));
    let key = |key| keys.as_ref().is_some_and(|k| k.just_pressed(key));
    if button(MouseButton::Back) || key(KeyCode::BrowserBack) {
        actions.invoke::<NavigateBack>();
    }
    if button(MouseButton::Forward) || key(KeyCode::BrowserForward) {
        actions.invoke::<NavigateForward>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(path: &str, line: u32) -> Spot {
        Spot {
            path: PathBuf::from(path),
            line,
            column: 0,
            scroll: (0, 0),
        }
    }

    #[test]
    fn a_jump_is_to_another_file_or_far() {
        assert!(jumped(&spot("a.kt", 1), &spot("b.kt", 1)));
        assert!(jumped(&spot("a.kt", 1), &spot("a.kt", 40)));
        assert!(!jumped(&spot("a.kt", 1), &spot("a.kt", 5)));
    }
}

/// Recent Locations' popup.
#[derive(Resource, Default)]
struct Locations {
    open: bool,
    state: PickerState,
    rows: LocationRows,
    chosen: Option<Spot>,
    surface: Option<Entity>,
}

#[derive(Default)]
struct LocationRows {
    /// Each place, its file's name, and its line and the next.
    items: Vec<(Spot, String, [String; 2])>,
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for LocationRows {
    fn filter(&mut self, query: &str) {
        let query = query.trim().to_lowercase();
        self.shown = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, (_, name, code))| {
                query.is_empty()
                    || name.to_lowercase().contains(&query)
                    || code.iter().any(|line| line.to_lowercase().contains(&query))
            })
            .map(|(index, _)| (index, Vec::new()))
            .collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        let (spot, name, _) = &self.items[self.shown[row].0];
        format!("{name}:{}", spot.line + 1)
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (spot, name, code) = &self.items[self.shown[row].0];
        let palette = &context.theme.palette;
        let (text, muted) = (color(palette.text), color(palette.muted));
        let font = egui::FontId::proportional(context.metrics.font_size);
        let mono = egui::FontId::monospace(context.metrics.font_size * 0.9);
        let line_height = rect.height() / 3.0;
        let icon = bedtime_ui::file_icon(&spot.path);
        let ink = bedtime_ui::icon_tint(icon)
            .map(|rgb| color(bedtime_ui::tint(palette, rgb)))
            .unwrap_or(muted);
        let side = 16.0;
        let top = rect.top() + line_height / 2.0;
        context
            .frame(ui)
            .icon_tinted(icon, [rect.left() + 8.0, top - side / 2.0], side, ink);
        let mut job = egui::text::LayoutJob::default();
        job.append(name, 0.0, egui::TextFormat::simple(font.clone(), text));
        job.append(&format!(":{}", spot.line + 1), 0.0, egui::TextFormat::simple(font, muted));
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let x = rect.left() + 8.0 + side + 8.0;
        ui.painter().galley(egui::pos2(x, top - galley.size().y / 2.0), galley, text);
        // Its code: the line (as it reads) and the next, faint.
        let clip = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(rect.right() - 8.0, rect.bottom()));
        for (index, line) in code.iter().enumerate() {
            let ink = if index == 0 { text } else { muted };
            let galley = ui.fonts_mut(|fonts| fonts.layout_no_wrap(line.clone(), mono.clone(), ink));
            let y = rect.top() + line_height * (index as f32 + 1.5) - galley.size().y / 2.0;
            ui.painter().with_clip_rect(clip).galley(egui::pos2(x, y), galley, ink);
        }
    }
}

fn open_locations(world: &mut World, _: ActionInvocation) -> ActionResult {
    let here = current(world);
    let history = world.resource::<History>();
    // Newest first: where the caret is, where it came back from, where it
    // jumped from; each place once.
    let mut spots: Vec<Spot> = here.into_iter().collect();
    spots.extend(history.forward.iter().cloned());
    spots.extend(history.back.iter().rev().cloned());
    let mut seen = std::collections::HashSet::new();
    spots.retain(|spot| seen.insert((spot.path.clone(), spot.line)));
    let mut texts: std::collections::HashMap<PathBuf, Vec<String>> = std::collections::HashMap::new();
    let items = spots
        .into_iter()
        .filter(|spot| spot.path.exists())
        .map(|spot| {
            let lines = texts.entry(spot.path.clone()).or_insert_with(|| {
                std::fs::read_to_string(&spot.path)
                    .map(|text| text.lines().map(|line| line.trim_end().to_owned()).collect())
                    .unwrap_or_default()
            });
            let line = |n: usize| lines.get(n).map(|l| l.trim().to_owned()).unwrap_or_default();
            let code = [line(spot.line as usize), line(spot.line as usize + 1)];
            let name = spot.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (spot, name, code)
        })
        .collect();
    let mut locations = world.resource_mut::<Locations>();
    locations.rows = LocationRows { items, shown: Vec::new() };
    locations.rows.filter("");
    // The place before this one: Ctrl+Shift+E, Enter goes back.
    locations.state = PickerState::at(usize::from(locations.rows.len() > 1));
    locations.open = true;
    locations.surface = None;
    Ok(())
}

fn draw_locations(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut locations = world.resource_mut::<Locations>();
    if !locations.open {
        return false;
    }
    if *locations.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("recent-locations", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(280.0, 720.0);
    let area = egui::Modal::default_area(id.with("area"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.1));
    let state = &mut *locations;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.label(egui::RichText::new("Recent Locations").strong());
            ui.add_space(4.0);
            Picker::new(id, egui::Pos2::ZERO, width)
                .hint("Type to filter by file or code")
                .empty("Nowhere yet: places the caret jumps from show here")
                .row_lines(3.0)
                .max_rows(6)
                .show_inside(ui, context, &mut state.state, &mut state.rows)
        });
    let mut close = false;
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

/// Go to the place chosen, as a jump (Back returns from it).
fn go_to_chosen(world: &mut World) {
    let Some(to) = world.resource_mut::<Locations>().chosen.take() else {
        return;
    };
    if let Some(here) = current(world)
        && jumped(&here, &to)
    {
        let mut history = world.resource_mut::<History>();
        history.back.push(here);
        history.forward.clear();
    }
    let _ = go(world, to);
}
