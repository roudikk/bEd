//! Paste an image into Markdown, as VS Code does: Ctrl+V (Cmd+V) in a
//! Markdown file's editor with an image on the clipboard and no text saves
//! it next to the file (`image.png`, `image-1.png`…) and puts
//! `![](image.png)` at the caret.
use bedtime_code::EditorPanel;
use bedtime_ui::egui;
use bedtime_workbench::{BedtimeWorldExt as _, DocumentReference, Notification};
use bevy::{input::keyboard::KeyCode, prelude::*};
use std::path::{Path, PathBuf};

pub(crate) fn paste_images(world: &mut World) {
    let pressed = world.get_resource::<ButtonInput<KeyCode>>().is_some_and(|keys| {
        let primary = if cfg!(target_os = "macos") {
            keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight])
        } else {
            keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
        };
        primary
            && keys.just_pressed(KeyCode::KeyV)
            && !keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight, KeyCode::AltLeft, KeyCode::AltRight])
    });
    if !pressed {
        return;
    }
    let layouts = world.bedtime().layouts();
    let Some(panel) = layouts.active().and_then(|layout| layouts.focused_panel(layout)) else {
        return;
    };
    let Some(file) = world
        .get::<DocumentReference>(panel)
        .and_then(|r| world.bedtime().document_file(r.document()))
        .filter(|file| crate::is_markdown(file))
    else {
        return;
    };
    if !world.get::<EditorPanel>(panel).is_some_and(|e| e.view.has_keyboard()) {
        return;
    }
    let Some(mut clipboard) = world.get_resource::<bedtime_clipboard::Clipboard>().cloned() else {
        return;
    };
    // Text wins: that's pasted as ever.
    if clipboard.read_text_if_present().ok().flatten().is_some_and(|t| !t.is_empty()) {
        return;
    }
    let Ok(Some(image)) = clipboard.read_image_if_present() else {
        return;
    };
    let Some(folder) = file.parent() else {
        return;
    };
    match save(&image, folder) {
        Ok(saved) => {
            let name = saved.file_name().unwrap_or_default().to_string_lossy().replace(' ', "%20");
            if let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
                editor.view.queue_event(egui::Event::Paste(format!("![]({name})")));
            }
        }
        Err(error) => world
            .bedtime_mut()
            .notify(Notification::warning(format!("Couldn't paste the image: {error}"))),
    }
}

/// `image.png`, else `image-1.png`, `image-2.png`… in `folder`.
fn free_name(folder: &Path) -> PathBuf {
    let first = folder.join("image.png");
    if !first.exists() {
        return first;
    }
    (1..).map(|n| folder.join(format!("image-{n}.png"))).find(|p| !p.exists()).unwrap()
}

fn save(image: &bedtime_clipboard::ClipboardImage, folder: &Path) -> std::io::Result<PathBuf> {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let (Ok(width), Ok(height)) = (u32::try_from(image.width), u32::try_from(image.height)) else {
        return Err(std::io::Error::other("The image is too large"));
    };
    let path = free_name(folder);
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    PngEncoder::new(std::io::BufWriter::new(file))
        .write_image(&image.rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|error| {
            let _ = std::fs::remove_file(&path);
            std::io::Error::other(error)
        })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_count_up() {
        let folder = std::env::temp_dir().join(format!("bed-md-image-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(super::free_name(&folder), folder.join("image.png"));
        std::fs::write(folder.join("image.png"), "").unwrap();
        assert_eq!(super::free_name(&folder), folder.join("image-1.png"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
