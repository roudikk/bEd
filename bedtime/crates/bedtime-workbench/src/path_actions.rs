//! What plugins offer on a file or folder, wherever paths have menus (the
//! file tree's): a build's "Run Tests in 'com.example'", say. Each action
//! says whether it applies to a path (and what it's called there), and does
//! it.
use bevy::prelude::*;
use std::path::Path;

/// An action on a path: its menu label there (`None` where it doesn't
/// apply), and what it does.
#[derive(Clone, Copy)]
pub struct PathAction {
    pub label: fn(&World, &Path) -> Option<String>,
    pub run: fn(&mut World, &Path),
}

/// The path actions plugins have added, in order.
#[derive(Resource, Default)]
pub struct PathActions(Vec<PathAction>);

impl PathActions {
    pub fn add(&mut self, action: PathAction) {
        self.0.push(action);
    }

    /// The actions that apply to `path`: each one's index and label.
    pub fn offered(world: &World, path: &Path) -> Vec<(usize, String)> {
        world.get_resource::<PathActions>().map_or_else(Vec::new, |actions| {
            actions
                .0
                .iter()
                .enumerate()
                .filter_map(|(index, action)| Some((index, (action.label)(world, path)?)))
                .collect()
        })
    }

    /// Do action `index` (from `offered`) on `path`.
    pub fn run(world: &mut World, index: usize, path: &Path) {
        let action = world
            .get_resource::<PathActions>()
            .and_then(|actions| actions.0.get(index).copied());
        if let Some(action) = action {
            (action.run)(world, path);
        }
    }
}

/// `app.add_path_action(...)`.
pub trait PathActionsAppExt {
    fn add_path_action(&mut self, action: PathAction) -> &mut Self;
}

impl PathActionsAppExt for App {
    fn add_path_action(&mut self, action: PathAction) -> &mut Self {
        self.world_mut()
            .get_resource_or_init::<PathActions>()
            .add(action);
        self
    }
}
