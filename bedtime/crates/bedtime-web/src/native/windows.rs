//! What wry doesn't offer of a WebView2: a picture of its page (asked of
//! the browser with `CapturePreview`, delivered later on the main thread as
//! a PNG, which is read on another), making it see-through, and whether it
//! has the keyboard.
//!
//! The web view is a child window, and a child window can only be layered
//! (see-through) when the program's manifest says it's made for Windows 8
//! or later: without that the web view always shows itself.
use super::{Shot, Shots};
use webview2_com::{
    CapturePreviewCompletedHandler,
    Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
};
use windows::Win32::{
    Foundation::{COLORREF, HWND},
    System::Com::{
        IStream, STREAM_SEEK_CUR, STREAM_SEEK_SET, StructuredStorage::CreateStreamOnHGlobal,
    },
    UI::{
        Input::KeyboardAndMouse::GetFocus,
        WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, IsChild, LWA_ALPHA, SetLayeredWindowAttributes,
            SetWindowLongPtrW, WS_EX_LAYERED,
        },
    },
};
use wry::WebViewExtWindows;

/// Whether a child window can be see-through (layered): only when the
/// program's manifest says it's made for Windows 8 or later. Tried once, on
/// a window made for the purpose.
pub fn can_draw_pages() -> bool {
    use std::sync::OnceLock;
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD, WS_POPUP,
        },
        core::w,
    };
    static CAN: OnceLock<bool> = OnceLock::new();
    *CAN.get_or_init(|| {
        // SAFETY: windows of a system class, made and destroyed here.
        unsafe {
            let Ok(parent) = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            ) else {
                return false;
            };
            let can = CreateWindowExW(
                WS_EX_LAYERED,
                w!("STATIC"),
                None,
                WS_CHILD,
                0,
                0,
                1,
                1,
                Some(parent),
                None,
                None,
                None,
            )
            .is_ok_and(|child| {
                SetLayeredWindowAttributes(child, COLORREF(0), 1, LWA_ALPHA).is_ok()
            });
            let _ = DestroyWindow(parent);
            can
        }
    })
}

/// Whether the web view (or something inside it, the browser's own windows)
/// is the one the window sends the keyboard to: it becomes so when it's
/// clicked.
pub fn has_keyboard(webview: &wry::WebView) -> bool {
    let container = webview.hwnd();
    // SAFETY: plain window queries; a stale handle only answers no.
    unsafe {
        let focus = GetFocus();
        !focus.is_invalid() && (focus == container || IsChild(container, focus).as_bool())
    }
}

/// Make the web view see-through, or not: its window is layered, at the
/// least opacity there is but none (at none, clicks pass through it).
/// See-through, it still takes the mouse and keyboard (a hidden one
/// doesn't) and its page keeps running and drawing. Only asked for where
/// `can_draw_pages`.
pub fn set_transparent(webview: &wry::WebView, transparent: bool) {
    let container: HWND = webview.hwnd();
    // SAFETY: the web view's own window, on the thread that made it.
    unsafe {
        let style = GetWindowLongPtrW(container, GWL_EXSTYLE);
        let layered = style | WS_EX_LAYERED.0 as isize;
        if style != layered {
            SetWindowLongPtrW(container, GWL_EXSTYLE, layered);
        }
        let alpha = if transparent { 1 } else { 255 };
        if let Err(error) = SetLayeredWindowAttributes(container, COLORREF(0), alpha, LWA_ALPHA) {
            bevy::log::warn!("the web view can't be made see-through: {error}");
        }
    }
}

/// Ask for a snapshot of what `webview` shows: it lands in `shots`, and
/// `arrived` is called (the app may be asleep until then). The browser
/// hands it over as a PNG, read off the main thread.
pub fn take_snapshot(webview: &wry::WebView, shots: Shots, arrived: impl Fn() + Send + 'static) {
    let failed = |shots: &Shots| *shots.lock().unwrap() = Some(None);
    // SAFETY: a stream of the process's own memory.
    let stream: IStream = match unsafe { CreateStreamOnHGlobal(Default::default(), true) } {
        Ok(stream) => stream,
        Err(_) => {
            failed(&shots);
            arrived();
            return;
        }
    };
    let written = stream.clone();
    let late = shots.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
        let Some(png) = result.ok().and_then(|()| stream_bytes(&written)) else {
            *late.lock().unwrap() = Some(None);
            arrived();
            return Ok(());
        };
        bevy::tasks::AsyncComputeTaskPool::get()
            .spawn(async move {
                *late.lock().unwrap() = Some(decode(png));
                arrived();
            })
            .detach();
        Ok(())
    }));
    // SAFETY: on the main thread (panels are drawn there), where the web
    // view lives; the handler is called back there.
    let asked = unsafe {
        webview.webview().CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        )
    };
    if asked.is_err() {
        failed(&shots);
    }
}

/// What the browser wrote to `stream`.
fn stream_bytes(stream: &IStream) -> Option<Vec<u8>> {
    // SAFETY: plain stream calls on a stream that's ours, into a buffer of
    // the size given.
    unsafe {
        let mut length = 0u64;
        stream.Seek(0, STREAM_SEEK_CUR, Some(&mut length)).ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut bytes = vec![0u8; usize::try_from(length).ok()?];
        let mut read = 0u32;
        stream
            .Read(
                bytes.as_mut_ptr().cast(),
                u32::try_from(bytes.len()).ok()?,
                Some(&mut read),
            )
            .ok()
            .ok()?;
        bytes.truncate(read as usize);
        Some(bytes)
    }
}

/// A PNG as a snapshot: RGBA, premultiplied.
fn decode(png: Vec<u8>) -> Option<Shot> {
    use png::{ColorType, Transformations};
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    // Always RGBA, 8 bits a channel.
    decoder.set_transformations(
        Transformations::EXPAND | Transformations::STRIP_16 | Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let opaque =
        matches!(info.color_type, ColorType::Rgb | ColorType::Grayscale) && info.trns.is_none();
    let mut pixels = vec![0u8; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    let (width, height) = (frame.width as usize, frame.height as usize);
    if width == 0 || height == 0 || frame.color_type != ColorType::Rgba {
        return None;
    }
    pixels.truncate(width * height * 4);
    if !opaque {
        premultiply(&mut pixels);
    }
    Some(Shot {
        pixels,
        size: [width, height],
    })
}

fn premultiply(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = pixel[3] as u16;
        if alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u16 * alpha + 127) / 255) as u8;
            }
        }
    }
}
