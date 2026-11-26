//! What wry doesn't offer of the system's web view, on each system: a
//! picture of its page (asked for, and delivered later on the main thread),
//! making it see-through, and whether it has the keyboard. Also what a
//! system needs before a web view can be made, and while it runs.
//!
//! Each system's module has the same items:
//! - `can_draw_pages()`: whether the web view can be see-through and still
//!   take the mouse and keyboard, with snapshots quick enough to draw the
//!   page from them (`WebOptions::draw_pages`).
//! - `has_keyboard`, `set_transparent`, `take_snapshot`.
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(target_os = "windows")]
pub use windows::*;

/// A picture of the page: RGBA, premultiplied, top row first.
pub struct Shot {
    pub pixels: Vec<u8>,
    pub size: [usize; 2],
}

/// Where a snapshot arrives: `Some(None)` is one that couldn't be taken.
pub type Shots = Arc<Mutex<Option<Option<Shot>>>>;

/// Whether a web view can be made in `window`, readying what the system
/// needs for one: elsewhere, nothing.
#[cfg(not(target_os = "linux"))]
pub fn prepare(_window: &impl wry::raw_window_handle::HasWindowHandle) -> Result<(), String> {
    Ok(())
}

/// What the system needs while web views run: elsewhere, nothing.
#[cfg(not(target_os = "linux"))]
pub fn install(_app: &mut bevy::prelude::App) {}

/// How often the app is woken while a web view shows, if the system needs
/// it to be (its web views only run while the app does): elsewhere, it
/// doesn't.
#[cfg(not(target_os = "linux"))]
pub const RUN_EVERY: Option<std::time::Duration> = None;

/// Where the web views keep their data (cookies, caches), if the system's
/// own choice won't do: WebView2's is beside the program, which may not be
/// writable. Under the app's own directory, else the temporary one.
#[cfg(target_os = "windows")]
pub fn data_directory(world: &bevy::prelude::World) -> Option<std::path::PathBuf> {
    use bedtime_workbench::persistence::PersistenceDirectory;
    let directory = world
        .get_resource::<PersistenceDirectory>()
        .and_then(|directory| directory.join("WebView2"))
        .unwrap_or_else(|| std::env::temp_dir().join("bedtime-web").join("WebView2"));
    Some(directory)
}

#[cfg(not(target_os = "windows"))]
pub fn data_directory(_world: &bevy::prelude::World) -> Option<std::path::PathBuf> {
    None
}
