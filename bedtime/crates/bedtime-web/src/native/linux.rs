//! WebKitGTK through wry: GTK is started on first use and run a little each
//! frame, and a web view goes in an X11 window of its own inside the app's.
//! What wry doesn't offer of it: a picture of its page (asked of WebKit,
//! delivered later on the main thread) and whether it has the keyboard.
//!
//! An X11 window can't be see-through, so pages aren't drawn by the panel:
//! the web view shows itself, and snapshots only stand in for it while a
//! menu or popup would be drawn over it. On Wayland, wry can't place a web
//! view inside the app's window at all.
use super::{Shot, Shots};
use bevy::{
    ecs::system::NonSendMarker,
    prelude::{App, First},
};
use gtk::{cairo, prelude::*};
use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebViewExt};
use wry::{
    WebViewExtUnix,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
};

/// An X11 window can't be see-through: pages always show themselves.
pub fn can_draw_pages() -> bool {
    false
}

/// GTK only runs while the app does: it's woken this often while a web view
/// shows, for the page to load, draw and take input.
pub const RUN_EVERY: Option<std::time::Duration> = Some(std::time::Duration::from_millis(16));

/// A web view needs an X11 window (on Wayland, XWayland's), and GTK
/// started, on X11 too.
pub fn prepare(window: &impl HasWindowHandle) -> Result<(), String> {
    match window
        .window_handle()
        .map_err(|error| error.to_string())?
        .as_raw()
    {
        // wry takes Xlib's handle (winit's on X11), not XCB's.
        RawWindowHandle::Xlib(_) => {}
        RawWindowHandle::Wayland(_) => {
            return Err("Web pages need X11, and this window is Wayland's. \
                        Start the app with WAYLAND_DISPLAY unset to use XWayland."
                .into());
        }
        _ => return Err("Web pages need an X11 window".into()),
    }
    if !gtk::is_initialized_main_thread() {
        // GTK's own windows must be X11 ones too, to go inside the app's.
        gtk::gdk::set_allowed_backends("x11");
        gtk::init().map_err(|error| format!("GTK couldn't be started: {error}"))?;
    }
    Ok(())
}

pub fn install(app: &mut App) {
    app.add_systems(First, run_gtk);
}

/// Let GTK handle what's waiting: the pages' loading, drawing and input.
fn run_gtk(_: NonSendMarker) {
    if !gtk::is_initialized_main_thread() {
        return;
    }
    // A bound, in case something keeps GTK busy.
    for _ in 0..256 {
        if !gtk::events_pending() {
            break;
        }
        gtk::main_iteration_do(false);
    }
}

/// Whether the web view is the one its window sends the keyboard to: it
/// becomes so when it's clicked.
pub fn has_keyboard(webview: &wry::WebView) -> bool {
    webview.webview().has_focus()
}

/// Never asked for: an X11 window can't be see-through (`can_draw_pages`).
pub fn set_transparent(_webview: &wry::WebView, _transparent: bool) {}

/// Ask for a snapshot of what `webview` shows: it lands in `shots`, and
/// `arrived` is called (the app may be asleep until then).
pub fn take_snapshot(webview: &wry::WebView, shots: Shots, arrived: impl Fn() + 'static) {
    webview.webview().snapshot(
        SnapshotRegion::Visible,
        SnapshotOptions::NONE,
        None::<&gtk::gio::Cancellable>,
        move |surface| {
            *shots.lock().unwrap() = Some(surface.ok().and_then(pixels));
            arrived();
        },
    );
}

/// A cairo surface's pixels, as egui takes them. They're premultiplied
/// already, in native-endian `0xAARRGGBB` words.
fn pixels(surface: cairo::Surface) -> Option<Shot> {
    let image = cairo::ImageSurface::try_from(surface).ok()?;
    image.flush();
    let (width, height) = (
        usize::try_from(image.width()).ok()?,
        usize::try_from(image.height()).ok()?,
    );
    let stride = usize::try_from(image.stride()).ok()?;
    let format = image.format();
    if width == 0 || height == 0 || !matches!(format, cairo::Format::ARgb32 | cairo::Format::Rgb24)
    {
        return None;
    }
    let mut pixels = Vec::with_capacity(width * height * 4);
    image
        .with_data(|data| {
            for row in data.chunks(stride).take(height) {
                for word in row[..width * 4].chunks_exact(4) {
                    let argb = u32::from_ne_bytes([word[0], word[1], word[2], word[3]]);
                    let alpha = if format == cairo::Format::Rgb24 {
                        255
                    } else {
                        (argb >> 24) as u8
                    };
                    pixels.extend([(argb >> 16) as u8, (argb >> 8) as u8, argb as u8, alpha]);
                }
            }
        })
        .ok()?;
    (pixels.len() == width * height * 4).then_some(Shot {
        pixels,
        size: [width, height],
    })
}
