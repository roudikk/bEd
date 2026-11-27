//! How each file stands in Git, for the tree's colours, as IntelliJ shows
//! them: modified blue, added green, untracked reddish brown, conflicted
//! red; a folder takes its changed files' colour. Asked of `git status` in
//! the background every few seconds while a file tree is open.
use bedtime_workbench::{ManagedTask, ManagedWork, Root};
use bevy::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GitState {
    Modified,
    Added,
    Untracked,
    Conflicted,
}

impl GitState {
    /// Its colour, for a dark background (`bedtime_ui::tint` fits it).
    pub fn rgb(self) -> [u8; 3] {
        match self {
            GitState::Modified => [0x6C, 0x9C, 0xE8],
            GitState::Added => [0x6C, 0xB8, 0x6A],
            GitState::Untracked => [0xD9, 0x7A, 0x5E],
            GitState::Conflicted => [0xE0, 0x55, 0x55],
        }
    }
}

/// The repository's changed files (and the folders holding them), by key.
#[derive(Resource, Default)]
pub struct GitStates {
    states: std::sync::Arc<HashMap<String, GitState>>,
    asking: Option<ManagedTask<Option<HashMap<String, GitState>>>>,
    asked: Option<Instant>,
    /// The tree's change count when last asked (`WorkTreeChanges`).
    seen: Option<u64>,
}

impl GitStates {
    pub fn get(&self, path: &Path) -> Option<GitState> {
        self.states.get(&key(path)).copied()
    }

    /// All of them, to look up while drawing.
    pub fn snapshot(&self) -> std::sync::Arc<HashMap<String, GitState>> {
        self.states.clone()
    }
}

/// `path`'s state in `states` (a snapshot).
pub fn state_of(states: &HashMap<String, GitState>, path: &Path) -> Option<GitState> {
    states.get(&key(path)).copied()
}

/// A path's key, however it's spelled (Windows: verbatim or not, any case).
fn key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) {
        text.replace('/', "\\").to_lowercase()
    } else {
        text.to_owned()
    }
}

/// `git status --porcelain=v1 -z` read: each path (under `root`) and its
/// state, its folders taking the state too.
pub fn parse(root: &Path, output: &str) -> HashMap<String, GitState> {
    let mut states = HashMap::new();
    let mut fields = output.split('\0');
    while let Some(field) = fields.next() {
        if field.len() < 4 {
            continue;
        }
        let (code, path) = field.split_at(3);
        let (x, y) = (code.as_bytes()[0] as char, code.as_bytes()[1] as char);
        // A rename's old name follows.
        if x == 'R' || x == 'C' {
            fields.next();
        }
        let state = match (x, y) {
            ('?', '?') => GitState::Untracked,
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => GitState::Conflicted,
            ('A', _) => GitState::Added,
            (_, 'D') | ('D', _) => continue,
            _ => GitState::Modified,
        };
        let full = root.join(path.trim_end_matches('/'));
        states.insert(key(&full), state);
        // Its folders, up to the root: modified, unless a stronger state.
        for folder in full.ancestors().skip(1) {
            if folder == root || !folder.starts_with(root) {
                break;
            }
            let entry = states.entry(key(folder)).or_insert(GitState::Modified);
            if state == GitState::Conflicted {
                *entry = GitState::Conflicted;
            }
        }
    }
    states
}

pub(crate) fn update(world: &mut World) {
    if world
        .query_filtered::<(), With<crate::FileExplorer>>()
        .iter(world)
        .next()
        .is_none()
    {
        return;
    }
    let Some(root) = world.get_resource::<Root>().map(|root| root.0.clone()) else {
        return;
    };
    let mut states = world.resource_mut::<GitStates>();
    if let Some(found) = states.asking.as_ref().and_then(|task| task.try_recv().ok()) {
        states.asking = None;
        if let Some(found) = found
            && found != *states.states
        {
            states.states = std::sync::Arc::new(found);
        }
    }
    if states.asking.is_some() {
        return;
    }
    // Only when something under the folder changed (a backstop aside); every
    // few seconds where it can't be watched.
    let count = world
        .get_resource::<bedtime_workbench::tree_changes::WorkTreeChanges>()
        .map(|changes| (changes.count(), changes.should_refresh(states_seen(world), states_asked(world), EVERY)));
    let due = match count {
        Some((_, due)) => due,
        None => states_asked(world).is_none_or(|at| at.elapsed() >= EVERY),
    };
    if !due {
        return;
    }
    let mut states = world.resource_mut::<GitStates>();
    states.seen = count.and_then(|(count, _)| count);
    states.asked = Some(Instant::now());
    let task = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "Read the files' Git states",
        move |_| {
            let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
            let mut command = std::process::Command::new("git");
            bedtime_host::hide_console(&mut command);
            let output = command
                .arg("-C")
                .arg(&root)
                .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
                .output()
                .ok()?;
            output
                .status
                .success()
                .then(|| parse(&root, &String::from_utf8_lossy(&output.stdout)))
        },
    );
    if let Ok(task) = task {
        world.resource_mut::<GitStates>().asking = Some(task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_are_read_with_their_folders() {
        let root = Path::new("/r");
        let states = parse(root, " M a/b.kt\0?? new.txt\0A  a/c.kt\0R  d/x.kt\0d/old.kt\0UU e.kt\0 D gone.kt\0");
        let state = |path: &str| states.get(&key(&root.join(path))).copied();
        assert_eq!(state("a/b.kt"), Some(GitState::Modified));
        assert_eq!(state("new.txt"), Some(GitState::Untracked));
        assert_eq!(state("a/c.kt"), Some(GitState::Added));
        assert_eq!(state("a"), Some(GitState::Modified));
        assert_eq!(state("d/x.kt"), Some(GitState::Modified));
        assert_eq!(state("e.kt"), Some(GitState::Conflicted));
        assert_eq!(state("gone.kt"), None);
    }
}

fn states_seen(world: &World) -> Option<u64> {
    world.resource::<GitStates>().seen
}

fn states_asked(world: &World) -> Option<Instant> {
    world.resource::<GitStates>().asked
}
