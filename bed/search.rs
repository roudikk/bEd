//! Find in Files, seeded with the editor's selection.
use bedtime::code::EditorPanel;
use bedtime::document::TextBuffer;
use bedtime::search::{SearchPanel, SearchPlugin, SearchWorkspace};
use bedtime::workbench::{
    Action, ActionAppExt, ActionInvocation, ActionResult, BedtimeWorldExt, DocumentReference,
    Handler, KeyChord, Modifiers,
};

/// IntelliJ's Replace in Files: the search panel with its replace row,
/// seeded with the selection.
pub struct ReplaceInWorkspace;
impl Action for ReplaceInWorkspace {
    const KEY: &'static str = "search.replace_in_files";
    const LABEL: &'static str = "Replace in Files";
    const DEFAULT_KEYS: &'static [KeyChord] = &[KeyChord::new(
        Modifiers::PRIMARY.union(Modifiers::SHIFT),
        bevy::input::keyboard::KeyCode::KeyR,
    )];
}
use bevy::prelude::*;

pub struct BedSearchPlugin;

impl Plugin for BedSearchPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(SearchPlugin)
            .add_action_handler::<SearchWorkspace>(Handler::new(search_workspace))
            .add_action_handler::<ReplaceInWorkspace>(Handler::new(replace_in_workspace));
        bedtime::workbench::PathActionsAppExt::add_path_action(
            app,
            bedtime::workbench::PathAction {
                label: |_, path| path.is_dir().then(|| "Find in Folder…".to_owned()),
                run: |world, path| {
                    if let Err(error) = find_in_folder(world, path) {
                        world
                            .bedtime_mut()
                            .notify(bedtime::workbench::Notification::warning(error));
                    }
                },
            },
        );
    }
}

/// IntelliJ's Find in Path from a folder: the search panel, its files those
/// under the folder.
fn find_in_folder(world: &mut World, folder: &std::path::Path) -> Result<(), String> {
    let root = world
        .get_resource::<bedtime::workbench::Root>()
        .map(|root| root.0.clone())
        .ok_or("No folder is open")?;
    let relative = folder
        .strip_prefix(&root)
        .map_err(|_| "It isn't in the workspace's folder".to_owned())?
        .to_string_lossy()
        .replace('\\', "/");
    let mut search = SearchPanel::default();
    search.filtering = true;
    search.query.include = if relative.is_empty() {
        String::new()
    } else {
        format!("{relative}/")
    };
    let panel = world
        .bedtime_mut()
        .open_panel_at(search, bedtime::workbench::Placement::Focused)?;
    bedtime::search::seed(world, panel, None);
    Ok(())
}

fn search_workspace(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    open_search(world, invocation, false)
}

fn replace_in_workspace(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    open_search(world, invocation, true)
}

/// The search panel, with its replace row or without: the one open in the
/// layout (its query kept unless there's a selection), else a new one in an
/// area of its own at the right, beside the code rather than over it.
fn open_search(world: &mut World, invocation: ActionInvocation, replacing: bool) -> ActionResult {
    let selected = invocation.entity.and_then(|panel| selection(world, panel));
    let open = world
        .bedtime()
        .layouts()
        .active()
        .and_then(|layout| world.bedtime().layouts().find::<SearchPanel>(layout));
    let panel = match open {
        Some(panel) => {
            if let Some(mut search) = world.get_mut::<SearchPanel>(panel) {
                search.replacing = replacing;
            }
            world.bedtime_mut().layouts_mut().focus_panel(panel)?;
            panel
        }
        None => {
            let search = SearchPanel {
                replacing,
                ..SearchPanel::default()
            };
            match right_area(world) {
                Some(area) => world
                    .bedtime_mut()
                    .open_panel_at(search, bedtime::workbench::Placement::In(area))?,
                None => world
                    .bedtime_mut()
                    .open_panel_at(search, bedtime::workbench::Placement::Focused)?,
            }
        }
    };
    bedtime::search::seed(world, panel, selected);
    Ok(())
}

/// A new area split off the right of the layout's largest, a third of it.
fn right_area(world: &mut World) -> Option<Entity> {
    let layouts = world.bedtime().layouts();
    let largest = layouts.destination_area(layouts.active()?).ok()?;
    let rect = world.get::<bedtime::ui::layouts::Area>(largest)?.rect();
    let at = rect.min[0] + (rect.max[0] - rect.min[0]) * 62 / 100;
    world
        .bedtime_mut()
        .layouts_mut()
        .split_area(largest, bedtime::workbench::SplitAxis::Horizontal, at, [1000, 1000])
        .ok()
}

/// The text selected in `panel`'s editor, if it has one.
fn selection(world: &World, panel: Entity) -> Option<String> {
    let range = world.get::<EditorPanel>(panel)?.view.selection().range();
    if range.is_empty() {
        return None;
    }
    let document = world.get::<DocumentReference>(panel)?.document();
    let workbench = world.bedtime();
    let text = workbench
        .read_document(workbench.cast_document::<TextBuffer>(document).ok()?)
        .ok()?;
    Some(text.range_text(range))
}
