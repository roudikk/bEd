//! Changes under the project's folder that can change what Git says about it,
//! counted by one recursive watch. The Git panel and the file tree's colours
//! run `git status` when the count moves, not every few seconds.
use crate::Root;
use bedtime_filesystem::watch::TreeChanges;
use bevy::prelude::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// Without a watch (it failed, or the platform has none), or as a backstop
/// for what a watch can miss, readers still ask this often.
pub const UNWATCHED_EVERY: Duration = Duration::from_secs(2);
pub const WATCHED_EVERY: Duration = Duration::from_secs(60);

#[derive(Resource, Default)]
pub struct WorkTreeChanges {
    watching: Option<(PathBuf, Option<TreeChanges>)>,
}

impl WorkTreeChanges {
    /// Changes counted under the current root, if it's being watched.
    pub fn count(&self) -> Option<u64> {
        self.watching
            .as_ref()
            .and_then(|(_, watch)| watch.as_ref())
            .map(TreeChanges::count)
    }

    /// Whether a reader that last asked at `asked`, with the count then at
    /// `seen`, should ask again: the count moved, or the backstop passed.
    pub fn should_refresh(&self, seen: Option<u64>, asked: Option<Instant>, unwatched_every: Duration) -> bool {
        let Some(asked) = asked else {
            return true;
        };
        match self.count() {
            Some(count) => seen != Some(count) || asked.elapsed() >= WATCHED_EVERY,
            None => asked.elapsed() >= unwatched_every,
        }
    }
}

pub(crate) fn follow_root(root: Option<Res<Root>>, mut changes: ResMut<WorkTreeChanges>) {
    let root = root.map(|root| root.0.clone());
    let current = changes.watching.as_ref().map(|(path, _)| path.clone());
    if root == current {
        return;
    }
    changes.watching = root.map(|root| {
        let watch = TreeChanges::new(&root)
            .inspect_err(|error| warn!("not watching {} for changes: {error}", root.display()))
            .ok();
        (root, watch)
    });
}
