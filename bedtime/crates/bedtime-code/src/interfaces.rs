//! The project's interface names (Kotlin's and Java's), so the editor
//! colours an interface as IntelliJ does wherever it's named, not only where
//! it's declared: the theme's `type.interface`. Read in the background when
//! a folder opens, and again now and then.
use bedtime_workbench::Root;
use bevy::prelude::*;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// How often it's read again.
const AGAIN: Duration = Duration::from_secs(90);

#[derive(Resource, Default)]
pub struct InterfaceNames {
    pub names: Arc<HashSet<String>>,
    root: Option<PathBuf>,
    read_at: Option<Instant>,
    reading: Option<Arc<Mutex<Option<HashSet<String>>>>>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<InterfaceNames>()
        .add_systems(Update, keep_read);
}

fn keep_read(root: Option<Res<Root>>, mut index: ResMut<InterfaceNames>) {
    if let Some(reading) = &index.reading {
        let done = reading.lock().ok().and_then(|mut found| found.take());
        if let Some(found) = done {
            index.names = Arc::new(found);
            index.reading = None;
        }
        return;
    }
    let Some(root) = root.map(|root| root.0.clone()) else {
        return;
    };
    let moved = index.root.as_ref() != Some(&root);
    let stale = index.read_at.is_none_or(|at| at.elapsed() >= AGAIN);
    if !moved && !stale {
        return;
    }
    if moved {
        index.names = Arc::default();
    }
    index.root = Some(root.clone());
    index.read_at = Some(Instant::now());
    let slot = Arc::new(Mutex::new(None));
    index.reading = Some(slot.clone());
    std::thread::Builder::new()
        .name("interface-names".into())
        .spawn(move || {
            let found = read(&root);
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(found);
            }
        })
        .ok();
}

/// Every `interface Name` in the Kotlin and Java files under `root`
/// (ignored and build folders skipped).
fn read(root: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    let walker = ignore::WalkBuilder::new(root)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !matches!(name.as_ref(), "build" | "target" | "node_modules" | ".gradle" | ".git")
        })
        .build();
    for entry in walker.flatten() {
        let path = entry.path();
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("kt" | "kts" | "java")) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(path) {
            names.extend(in_text(&text));
        }
    }
    names
}

/// The interfaces `text` declares.
pub fn in_text(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("interface") {
        let before = rest[..at].chars().next_back();
        let after = &rest[at + "interface".len()..];
        rest = after;
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@')
            || !after.starts_with(char::is_whitespace)
        {
            continue;
        }
        let name: String = after
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.starts_with(|c: char| c.is_uppercase()) {
            found.push(name);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn declared_interfaces() {
        let text = "sealed interface Event\nfun interface Click { fun on() }\n\
                    @interface Ann {}\nclass A : Event // interface Doc\nval interfaces = 1\n";
        assert_eq!(super::in_text(text), ["Event", "Click", "Doc"]);
    }
}
