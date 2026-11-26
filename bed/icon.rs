//! The window's icon, for Windows's taskbar and titlebar and for X11. macOS
//! takes the app bundle's; Wayland takes the `.desktop` file's.
use bevy::{ecs::system::NonSendMarker, prelude::*};

pub struct IconPlugin;

impl Plugin for IconPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(target_os = "macos"))]
        app.add_systems(PostUpdate, set_icons);
        let _ = app;
    }
}

/// The app icon, decoded and made small once.
#[cfg(not(target_os = "macos"))]
fn icon() -> Option<winit::window::Icon> {
    use std::sync::OnceLock;
    static ICON: OnceLock<Option<(Vec<u8>, u32)>> = OnceLock::new();
    let (rgba, size) = ICON
        .get_or_init(|| {
            let image =
                image::load_from_memory(include_bytes!("../src/bed/assets/bEd-iOS-Default-1024@1x.png"))
                    .ok()?;
            let size = 256;
            let image =
                image::imageops::resize(&image, size, size, image::imageops::FilterType::Triangle);
            Some((image.into_raw(), size))
        })
        .clone()?;
    winit::window::Icon::from_rgba(rgba, size, size).ok()
}

/// Each new window gets the icon once winit has made it.
#[cfg(not(target_os = "macos"))]
fn set_icons(
    mut pending: Local<Vec<Entity>>,
    added: Query<Entity, Added<Window>>,
    _main_thread: NonSendMarker,
) {
    pending.extend(added.iter());
    if pending.is_empty() {
        return;
    }
    bevy::winit::WINIT_WINDOWS.with_borrow(|windows| {
        pending.retain(|entity| {
            let Some(window) = windows.get_window(*entity) else {
                return true;
            };
            window.set_window_icon(icon());
            false
        });
    });
}
