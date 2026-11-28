//! What's New after an update, and a tip once a day (IntelliJ's Tip of the
//! Day), both settings, on. What's New is a page written into bEd's data
//! folder and opened as its preview when its text differs from the last
//! one shown; the very first start shows neither, it only remembers.
use bedtime::code::{AsideMode, EditorAside};
use bedtime::workbench::{
    BedtimeWorldExt as _, Notification, PathOptions, persistence::PersistenceDirectory, settings,
};
use bevy::prelude::*;
use std::path::PathBuf;

const PAGE: &str = include_str!("whats-new.md");

const TIPS: &[&str] = &[
    "Shift twice opens Search Everywhere; Tab switches between files, symbols and actions.",
    "Alt+Enter on a problem shows its fixes, imports included.",
    "Ctrl+Shift+E shows the places you've been, with their code.",
    "Ctrl+U goes to the method this one overrides, or the class this one extends.",
    "Ctrl+Alt+O optimizes the file's imports.",
    "Right-click a test folder in the tree to run its tests, with coverage if you like.",
    "Click the branch in the status bar to switch, create or delete branches.",
    "Ctrl+Shift+I shows a definition without leaving where you are.",
    "Ctrl+Tab switches between recent files; hold Ctrl and press Tab again to go further.",
    "F11 bookmarks the line; Shift+F11 lists bookmarks.",
    "Alt+Q rewraps a comment or paragraph at the right margin.",
    "Type `main`, `sout` or `fun` in Kotlin and pick it from completion: live templates.",
    "After an expression, `.if`, `.not` or `.val` wraps it: postfix completion.",
    "Ctrl+Shift+Alt and the arrows select a box of text.",
    "The pencil beside a rendered doc comment shows its source.",
    "Ctrl+F in the terminal searches its scrollback.",
    "Right-click a tab to pin it; Close Others leaves pinned tabs.",
    "Drag the minimap at the editor's right to move through a long file.",
    "File ▸ New Scratch File… opens a throwaway file in any language.",
    "Ctrl+Alt+L formats the file; Ctrl+Shift+F searches the whole workspace.",
];

settings! {
    "Startup" {
        pub ShowWhatsNew: bool {
            default: true,
            key: "startup.whats_new",
            label: "What's New after updates",
            description: "After bEd updates, a page of what changed",
            apply: |world, on| world.resource_mut::<Shown>().whats_new = *on,
        }
        pub ShowTips: bool {
            default: true,
            key: "startup.tips",
            label: "Tip of the day",
            description: "A tip in a notification, once a day",
            apply: |world, on| world.resource_mut::<Shown>().tips = *on,
        }
    }
}

#[derive(Resource)]
struct Shown {
    whats_new: bool,
    tips: bool,
    done: bool,
    /// The page opened: its preview, once it's attached, alone.
    page: Option<PathBuf>,
}

impl Default for Shown {
    fn default() -> Self {
        Self { whats_new: true, tips: true, done: false, page: None }
    }
}

pub struct WhatsNewPlugin;

impl Plugin for WhatsNewPlugin {
    fn build(&self, app: &mut App) {
        use bedtime::workbench::settings::SettingsAppExt as _;
        app.init_resource::<Shown>()
            .register_setting::<ShowWhatsNew>()
            .register_setting::<ShowTips>()
            .add_systems(Update, (on_start, preview_only));
    }
}

/// A short, stable fingerprint of a text (FNV-1a).
fn fingerprint(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Days since 1970, for "once a day".
fn today() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

fn on_start(world: &mut World, mut frames: Local<u32>) {
    // A few frames in: the window and the workspace are up.
    *frames += 1;
    if *frames < 30 || world.resource::<Shown>().done {
        return;
    }
    world.resource_mut::<Shown>().done = true;
    let Some(folder) = world
        .get_resource::<PersistenceDirectory>()
        .and_then(|dir| dir.0.clone())
    else {
        return;
    };
    let (whats_new, tips) = {
        let shown = world.resource::<Shown>();
        (shown.whats_new, shown.tips)
    };
    // What's New: when the page changed since it was last seen.
    let seen = folder.join("whats-new.seen");
    let now = fingerprint(PAGE);
    match std::fs::read_to_string(&seen) {
        Ok(before) if before.trim() != now && whats_new => {
            let page = folder.join("whats-new.md");
            if std::fs::write(&page, PAGE).is_ok()
                && world
                    .bedtime_mut()
                    .open_path(
                        &page,
                        PathOptions {
                            place: Some(bedtime::workbench::Placement::Largest),
                            ..Default::default()
                        },
                    )
                    .is_ok()
            {
                world.resource_mut::<Shown>().page = Some(page);
            }
            let _ = std::fs::write(&seen, &now);
        }
        Ok(_) => {}
        // The first start: only remembered.
        Err(_) => {
            let _ = std::fs::create_dir_all(&folder);
            let _ = std::fs::write(&seen, &now);
        }
    }
    // A tip, once a day (not on the very first start).
    let day_file = folder.join("tip.day");
    let day = today();
    match std::fs::read_to_string(&day_file).ok().and_then(|d| d.trim().parse::<u64>().ok()) {
        Some(last) if last != day && tips => {
            let tip = TIPS[(day as usize) % TIPS.len()];
            world
                .bedtime_mut()
                .notify(Notification::info(format!("Tip of the day: {tip}")));
            let _ = std::fs::write(&day_file, day.to_string());
        }
        Some(_) => {}
        None => {
            let _ = std::fs::write(&day_file, day.to_string());
        }
    }
}

/// The page shows as its preview alone, once its preview is attached.
fn preview_only(world: &mut World) {
    let Some(page) = world.resource::<Shown>().page.clone() else {
        return;
    };
    let mut asides = world.query::<(Entity, &mut EditorAside, &bedtime::workbench::DocumentReference)>();
    let found: Vec<Entity> = asides
        .iter(world)
        // By name: the document's path may be written otherwise (`\?\`).
        .filter(|(_, _, document)| {
            world
                .bedtime()
                .document_file(document.document())
                .is_some_and(|file| file.file_name() == page.file_name())
        })
        .map(|(entity, _, _)| entity)
        .collect();
    for entity in found {
        if let Some(mut aside) = world.get_mut::<EditorAside>(entity) {
            aside.mode = AsideMode::Design;
        }
        world.resource_mut::<Shown>().page = None;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fingerprints_follow_the_text() {
        assert_eq!(super::fingerprint("a"), super::fingerprint("a"));
        assert_ne!(super::fingerprint("a"), super::fingerprint("b"));
    }
}
