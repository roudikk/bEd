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
    }
}

fn search_workspace(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let selected = invocation.entity.and_then(|panel| selection(world, panel));
    let panel = world.bedtime_mut().open_panel_at(
        SearchPanel::default(),
        bedtime::workbench::Placement::Focused,
    )?;
    bedtime::search::seed(world, panel, selected);
    Ok(())
}

fn replace_in_workspace(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let selected = invocation.entity.and_then(|panel| selection(world, panel));
    let panel = world.bedtime_mut().open_panel_at(
        SearchPanel {
            replacing: true,
            ..SearchPanel::default()
        },
        bedtime::workbench::Placement::Focused,
    )?;
    bedtime::search::seed(world, panel, selected);
    Ok(())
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
