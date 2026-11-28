//! A tab's own entries in its menu: Pin Tab (IntelliJ's: kept at the front
//! of its area, its × a pin, left open by Close Others and Close All) and
//! Close Unmodified Tabs.
use super::{InArea, InLayout, LayoutEdit, LayoutsWorldExt as _, PanelModified, TabMenu, TabMenuItem};
use bevy::prelude::*;

/// On a panel: its tab is pinned.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct Pinned;

pub(super) fn install(app: &mut App) {
    let mut menu = app.world_mut().get_resource_or_init::<TabMenu>();
    menu.0.push(TabMenuItem {
        label: |world, panel| {
            Some(if world.get::<Pinned>(panel).is_some() { "Unpin Tab" } else { "Pin Tab" }.to_owned())
        },
        run: toggle_pin,
    });
    menu.0.push(TabMenuItem {
        label: |_, _| Some("Close Unmodified Tabs".to_owned()),
        run: close_unmodified,
    });
}

/// The area `panel` is in, and that area's layout.
fn area_of(world: &World, panel: Entity) -> Option<(Entity, Entity)> {
    let area = world.get::<InArea>(panel)?.0;
    let layout = world.get::<InLayout>(area)?.0;
    Some((area, layout))
}

fn toggle_pin(world: &mut World, panel: Entity) {
    let Some((area, layout)) = area_of(world, panel) else {
        return;
    };
    if world.get::<Pinned>(panel).is_some() {
        world.entity_mut(panel).remove::<Pinned>();
        // After the tabs still pinned.
        let pinned = pinned_count(world, area, panel);
        let _ = world
            .layouts_mut()
            .apply_edit(layout, &LayoutEdit::MoveTab { panel, area, index: pinned });
    } else {
        // At the end of the pinned ones, at the front.
        let index = pinned_count(world, area, panel);
        world.entity_mut(panel).insert(Pinned);
        let _ = world
            .layouts_mut()
            .apply_edit(layout, &LayoutEdit::MoveTab { panel, area, index });
    }
}

/// The tabs pinned in `area`, other than `except`.
fn pinned_count(world: &World, area: Entity, except: Entity) -> usize {
    world
        .layouts()
        .panels_in_area(area)
        .iter()
        .filter(|p| **p != except && world.get::<Pinned>(**p).is_some())
        .count()
}

/// Close the area's tabs that have no unsaved changes and aren't pinned.
fn close_unmodified(world: &mut World, panel: Entity) {
    let Some((area, layout)) = area_of(world, panel) else {
        return;
    };
    let modified = world.get_resource::<PanelModified>().map(|m| m.0);
    let closing: Vec<Entity> = world
        .layouts()
        .panels_in_area(area)
        .iter()
        .copied()
        .filter(|p| world.get::<Pinned>(*p).is_none())
        .filter(|p| !modified.is_some_and(|modified| modified(world, *p)))
        .collect();
    if !closing.is_empty() {
        let _ = world.layouts_mut().apply_edit(layout, &LayoutEdit::ClosePanels(closing));
    }
}
