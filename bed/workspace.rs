//! bEd's workspaces: a window shows one folder's workspace (or the default
//! one), with bedtime's numbered layouts and its Workspaces panel to switch
//! between them. What's bEd's own is what a new layout 1 starts with.
pub use bedtime::workbench::workspaces::*;
use bedtime::workbench::{
    BedtimeWorldExt as _, PanelFactory, SplitAxis,
    layout_slots::{FirstLayout, LayoutSlot, LayoutSlotsPlugin},
};
use bevy::prelude::*;

/// bEd's workspaces on top of workbench's (`WorkspacesPlugin`, part of
/// `BedWorkbenchPlugin`): the numbered layouts and the Workspaces panel.
pub struct BedWorkspacesPlugin;

impl Plugin for BedWorkspacesPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((LayoutSlotsPlugin, WorkspacesPanelPlugin))
            .insert_resource(FirstLayout(first_layout))
            .add_systems(bedtime::workbench::OnWorkspaceOpen, prepare_highlighting);
    }
}

/// The workspace's languages' highlighting queries, compiled as it opens
/// (on a thread of their own), so its first files open coloured: compiling
/// a language's queries is most of the first file's analysis (Kotlin's
/// ~55 ms of ~70 ms, debug build). Its languages are the files' near its
/// root, most common first.
fn prepare_highlighting(workspace: Res<Workspace>) {
    if workspace.default {
        return;
    }
    let root = workspace.root.clone();
    let _ = std::thread::Builder::new()
        .name("bed highlighting languages".into())
        .spawn(move || {
            bedtime::code::syntax::prepare_languages(languages_in(&root, 3000));
        });
}

/// The languages of the first `limit` files under `root` (not in hidden or
/// build folders), most common first.
fn languages_in(root: &std::path::Path, limit: usize) -> Vec<&'static str> {
    let mut counts: std::collections::HashMap<&'static str, usize> = Default::default();
    let mut folders = std::collections::VecDeque::from([root.to_owned()]);
    let mut seen = 0;
    while let Some(folder) = folders.pop_front() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || matches!(&*name, "build" | "target" | "node_modules" | "out" | "dist") {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                folders.push_back(entry.path());
            } else if let Some(language) = bedtime::code::syntax::language_name(&name) {
                *counts.entry(language).or_default() += 1;
            }
            seen += 1;
            if seen >= limit {
                folders.clear();
                break;
            }
        }
    }
    let mut languages: Vec<_> = counts.into_iter().collect();
    languages.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    languages.into_iter().map(|(language, _)| language).collect()
}

/// Layout 1, with no saved default: the default workspace starts with the
/// Workspaces panel; a folder's, with its files in the left quarter, so
/// files open on the right. The other layouts start empty.
fn first_layout(world: &mut World, slot: LayoutSlot, layout: Entity) -> Result<(), String> {
    if slot != LayoutSlot(0) {
        return Ok(());
    }
    let area = world.bedtime_mut().layouts_mut().destination_area(layout)?;
    if world.resource::<Workspace>().default {
        (PanelFactory::of::<WorkspacesPanel>().create)(world, area);
    } else {
        world.bedtime_mut().layouts_mut().split_area(
            area,
            SplitAxis::Horizontal,
            2500,
            [100, 100],
        )?;
        (PanelFactory::of::<bedtime::file_explorer::FileExplorer>().create)(world, area);
    }
    Ok(())
}
