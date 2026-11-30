//! Where a Copilot Chat message is written, as Zed's agent panel has it: a
//! framed box with the file being edited as a chip above the text, and
//! below it the mode (Ask or Agent), the model, how hard it thinks, and
//! Send (Stop while a reply comes). Files, folders and images are mentioned
//! in the text where they're talked about (`mentions`): chips with their
//! icon and name, an image shown on hover.
//!
//! - Ctrl+V with an image on the clipboard mentions it at the caret.
//! - Files dropped on the panel (from the file tree, or from outside bEd)
//!   are mentioned at the caret: images as images, others as context.
//! - `@` (Add Context) searches the project's files and folders.
use crate::chat::Chat;
use bedtime_ui::{BuiltinIcon, UiContext, egui};
use bedtime_workbench::{DraggedPaths, ManagedTask, PanelFactoryPayload};
use std::path::{Path, PathBuf};

/// Something sent along with the next message.
pub enum Attachment {
    Image(ImageAttachment),
    File(PathBuf),
    Folder(PathBuf),
}

impl Attachment {
    /// Its name, as mentioned (`@name`): an image's `Image 1`, a file's name,
    /// a folder's with a `/`. Two files of a name are told apart by their
    /// folders (`labels`).
    pub fn label(&self) -> String {
        match self {
            Self::Image(image) => image.name.clone(),
            Self::File(path) => name_of(path),
            Self::Folder(path) => format!("{}/", name_of(path)),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::File(path) | Self::Folder(path) => Some(path),
            Self::Image(_) => None,
        }
    }
}

/// Each attachment's name as mentioned: its `label`, with as many of its
/// folders before it as tell it from another of the same name
/// (`impl/build.gradle.kts`). Its spaces are no-break spaces, so a line
/// breaks before a mention, not inside it (`Image 1`).
pub fn labels(attachments: &[Attachment]) -> Vec<String> {
    attachments
        .iter()
        .map(|attachment| {
            let Some(path) = attachment.path() else {
                return attachment.label();
            };
            let mut depth = 1;
            loop {
                let label = tail(path, depth, attachment);
                let clash = attachments.iter().any(|other| {
                    other.path().is_some_and(|p| p != path) && tail(other.path().unwrap(), depth, other) == label
                });
                if !clash || depth > 6 {
                    return label;
                }
                depth += 1;
            }
        })
        .map(|label| label.replace(' ', NO_BREAK))
        .collect()
}

/// In a mention's name for a space (`labels`).
pub(crate) const NO_BREAK: &str = "\u{a0}";

/// `label` as written out (its no-break spaces back as spaces).
pub fn spaced(label: &str) -> String {
    label.replace(NO_BREAK, " ")
}

/// The last `depth` parts of `path`, as `attachment` is labelled.
fn tail(path: &Path, depth: usize, attachment: &Attachment) -> String {
    let parts: Vec<String> = path
        .components()
        .rev()
        .take(depth)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let joined = parts.into_iter().rev().collect::<Vec<_>>().join("/");
    match attachment {
        Attachment::Folder(_) => format!("{joined}/"),
        _ => joined,
    }
}

/// An image to send: as a data URL, and a thumbnail to show.
pub struct ImageAttachment {
    /// As mentioned: `Image 1`.
    pub name: String,
    /// Where it came from, shown on hover: its file, or Pasted.
    pub source: String,
    /// `data:image/png;base64,…`
    pub url: String,
    pixels: Option<egui::ColorImage>,
    pub texture: Option<egui::TextureHandle>,
}

impl ImageAttachment {
    /// From pixels (the clipboard's): PNG-encoded, made smaller past 2048
    /// pixels a side (the models scale them down anyway).
    pub fn from_rgba(name: String, width: usize, height: usize, rgba: Vec<u8>) -> Result<Self, String> {
        let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
            .ok_or("The clipboard's image is malformed")?;
        let image = shrink(image);
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image.clone())
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            name,
            source: "Pasted".into(),
            url: data_url("image/png", &png),
            pixels: Some(thumbnail(&image)),
            texture: None,
        })
    }

    /// An image without pixels, for tests (this crate's and others').
    #[doc(hidden)]
    pub fn test(name: &str, url: &str) -> Self {
        Self {
            name: name.into(),
            source: String::new(),
            url: url.into(),
            pixels: None,
            texture: None,
        }
    }

    /// From a file: PNG and JPEG as they are; others it can read, as PNG.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let decoded = image::load_from_memory(&bytes).map_err(|error| error.to_string())?;
        let image = shrink(decoded.to_rgba8());
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let url = match extension.as_str() {
            "png" if image.dimensions() == decoded.to_rgba8().dimensions() => data_url("image/png", &bytes),
            "jpg" | "jpeg" if image.dimensions() == decoded.to_rgba8().dimensions() => {
                data_url("image/jpeg", &bytes)
            }
            _ => {
                let mut png = Vec::new();
                image::DynamicImage::ImageRgba8(image.clone())
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(|error| error.to_string())?;
                data_url("image/png", &png)
            }
        };
        Ok(Self {
            name: name_of(path),
            source: path.display().to_string(),
            url,
            pixels: Some(thumbnail(&image)),
            texture: None,
        })
    }

    /// Its thumbnail, uploaded once.
    pub fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if let Some(pixels) = self.pixels.take() {
            self.texture = Some(ctx.load_texture(
                format!("copilot-attachment-{}", self.url.len()),
                pixels,
                egui::TextureOptions::LINEAR,
            ));
        }
        self.texture.as_ref()
    }
}

fn shrink(image: image::RgbaImage) -> image::RgbaImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= 2048 {
        return image;
    }
    let scale = 2048.0 / longest as f32;
    image::imageops::resize(
        &image,
        ((width as f32 * scale) as u32).max(1),
        ((height as f32 * scale) as u32).max(1),
        image::imageops::FilterType::Triangle,
    )
}

fn thumbnail(image: &image::RgbaImage) -> egui::ColorImage {
    let (width, height) = image.dimensions();
    let scale = (96.0 / width.max(height) as f32).min(1.0);
    let small = image::imageops::resize(
        image,
        ((width as f32 * scale) as u32).max(1),
        ((height as f32 * scale) as u32).max(1),
        image::imageops::FilterType::Triangle,
    );
    egui::ColorImage::from_rgba_unmultiplied(
        [small.width() as usize, small.height() as usize],
        small.as_raw(),
    )
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// Whether `path` names an image a model can be sent.
pub fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        matches!(
            e.to_string_lossy().to_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
        )
    })
}

/// The next image's name: `Image 1`, `Image 2`…
pub fn next_image_name(chat: &Chat) -> String {
    next_image_name_in(&chat.attachments)
}

/// The next free `Image N` among `attachments`.
pub fn next_image_name_in(attachments: &[Attachment]) -> String {
    let taken = attachments
        .iter()
        .filter_map(|a| match a {
            Attachment::Image(image) => image.name.strip_prefix("Image ")?.parse::<usize>().ok(),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    format!("Image {}", taken + 1)
}

/// Paths dropped or added: mentioned at the caret (`Chat::mention`),
/// images as images, folders and other files as context; one already
/// there is mentioned again, not added twice.
pub fn add_paths(chat: &mut Chat, paths: &[PathBuf]) -> Vec<String> {
    add_paths_to(&mut chat.attachments, &mut chat.mention, paths)
}

/// [`add_paths`] for any composer: `attachments`, and `mention`, the ones
/// to mention at the caret.
pub fn add_paths_to(attachments: &mut Vec<Attachment>, mention: &mut Vec<usize>, paths: &[PathBuf]) -> Vec<String> {
    let mut problems = Vec::new();
    for path in paths {
        let present = attachments.iter().position(|a| match a {
            Attachment::File(p) | Attachment::Folder(p) => p == path,
            Attachment::Image(image) => image.source == path.display().to_string(),
        });
        if let Some(index) = present {
            mention.push(index);
            continue;
        }
        if path.is_dir() {
            attachments.push(Attachment::Folder(path.clone()));
        } else if is_image(path) {
            match ImageAttachment::from_file(path) {
                Ok(mut image) => {
                    image.name = next_image_name_in(attachments);
                    attachments.push(Attachment::Image(image));
                }
                Err(error) => {
                    problems.push(format!("{}: {error}", name_of(path)));
                    continue;
                }
            }
        } else {
            attachments.push(Attachment::File(path.clone()));
        }
        mention.push(attachments.len() - 1);
    }
    problems
}

/// The Add Context search: the project's files and folders, found once in
/// the background.
#[derive(Default)]
pub struct ContextPicker {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    pub files: Option<Vec<(PathBuf, bool)>>,
    pub finding: Option<ManagedTask<Vec<(PathBuf, bool)>>>,
    pub root: Option<PathBuf>,
}

/// Files and folders under `root`, past build output and tool folders; at
/// most 50 000.
pub fn project_entries(root: &Path) -> Vec<(PathBuf, bool)> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(folder) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if matches!(name.as_str(), "build" | "target" | "node_modules" | "out" | "dist") {
                        continue;
                    }
                    found.push((path.clone(), true));
                    stack.push(path);
                }
                Ok(kind) if kind.is_file() => found.push((path, false)),
                _ => {}
            }
            if found.len() >= 50_000 {
                return found;
            }
        }
    }
    found
}

/// What the composer asked for, done after drawing.
pub enum ComposerIntent {
    Send,
    Stop,
    PasteImage,
    OpenPicker,
    Add(PathBuf),
    Remove(usize),
}

/// Enter on its own (no Shift, Alt, Ctrl or Cmd) pressed: taken, so the
/// message box doesn't also add a line. egui's `consume_key` would take
/// Alt+Enter and Shift+Enter too (it ignores those two), which are a new
/// line in a chat's box; left alone, the box adds that line itself.
pub fn take_plain_enter(ui: &egui::Ui) -> bool {
    ui.input_mut(|input| {
        let before = input.events.len();
        input.events.retain(|event| {
            !matches!(event, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none())
        });
        input.events.len() != before
    })
}

/// The context chips, the text, and the controls under it.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    chat: &mut Chat,
    current: Option<&str>,
    busy: bool,
    intents: &mut Vec<ComposerIntent>,
) {
    let visuals = ui.visuals().clone();
    let id = egui::Id::new("copilot-chat-input");
    // What was added (picked, dropped, pasted): mentioned at the caret.
    if !chat.mention.is_empty() {
        let labels = labels(&chat.attachments);
        for index in std::mem::take(&mut chat.mention) {
            if let Some(label) = labels.get(index) {
                crate::mentions::insert(ui.ctx(), id, &mut chat.input, label);
            }
        }
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let focused = ui.memory(|memory| memory.has_focus(id));
    // Enter sends; Shift+Enter is a new line.
    if focused && take_plain_enter(ui) {
        intents.push(ComposerIntent::Send);
    }
    // Ctrl+V: an image on the clipboard is attached (text pastes as text).
    if focused
        && ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::Paste(text) if text.is_empty())
                    || matches!(event, egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.command)
            })
        })
    {
        intents.push(ComposerIntent::PasteImage);
    }
    // `@` at the start of a word opens Add Context.
    if focused
        && ui.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Text(text) if text == "@"))
        })
        && (chat.input.is_empty() || chat.input.ends_with(char::is_whitespace))
    {
        ui.input_mut(|input| {
            input
                .events
                .retain(|event| !matches!(event, egui::Event::Text(text) if text == "@"))
        });
        intents.push(ComposerIntent::OpenPicker);
    }
    let rounding = context.metrics.rounding.max(6.0);
    let border = if focused {
        visuals.selection.stroke.color
    } else {
        visuals.widgets.noninteractive.bg_stroke.color
    };
    egui::Frame::NONE
        .fill(visuals.extreme_bg_color)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(rounding)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // What goes along.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                let add = ui
                    .add(egui::Button::new(egui::RichText::new("@ Add Context").small()).corner_radius(4.0))
                    .on_hover_text("Files and folders of the project (or type @)");
                if add.clicked() {
                    intents.push(ComposerIntent::OpenPicker);
                }
                if let Some(current) = current {
                    let on = !chat.leave_out_current;
                    let text = if on {
                        egui::RichText::new(current).small()
                    } else {
                        egui::RichText::new(current).small().strikethrough().weak()
                    };
                    if chip(ui, text, on)
                        .on_hover_text(if on {
                            "The file being edited (and its selection) goes along: click to leave it out"
                        } else {
                            "Left out: click to send the file being edited along"
                        })
                        .clicked()
                    {
                        chat.leave_out_current = !chat.leave_out_current;
                    }
                }
            });
            ui.add_space(4.0);
            // The text, and Send (or Stop) at its right.
            ui.horizontal_top(|ui| {
                let send_width = 30.0;
                // Mentions drawn as chips, removed whole.
                let mentions: Vec<crate::mentions::Mention> = {
                    let labels = labels(&chat.attachments);
                    chat.attachments
                        .iter_mut()
                        .zip(labels)
                        .map(|(attachment, label)| crate::mentions::Mention::of(attachment, label, ui.ctx()))
                        .collect()
                };
                let names: Vec<&str> = mentions.iter().map(|m| m.label.as_str()).collect();
                if focused {
                    crate::mentions::delete_whole(ui, id, &mut chat.input, &names);
                }
                let font = egui::TextStyle::Body.resolve(ui.style());
                let ink = ui.visuals().text_color();
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                    crate::mentions::layout(ui, text.as_str(), &mentions, font.clone(), ink, wrap)
                };
                // The chips, under the text.
                let behind = ui.painter().add(egui::Shape::Noop);
                let shown = egui::TextEdit::multiline(&mut chat.input)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .desired_rows(3)
                    .desired_width((ui.available_width() - send_width - 6.0).max(40.0))
                    .hint_text("Ask Copilot… (@ mentions a file; drop or paste images)")
                    .layouter(&mut layouter)
                    .show(ui);
                crate::mentions::decorate(
                    ui,
                    context,
                    &shown.galley,
                    shown.galley_pos,
                    &chat.input,
                    &mentions,
                    shown.text_clip_rect,
                    behind,
                );
                if busy {
                    let stop = context
                        .frame(ui)
                        .icon_tile_button(BuiltinIcon::Stop, 12.0, Some(visuals.error_fg_color));
                    if stop.on_hover_text("Stop").clicked() {
                        intents.push(ComposerIntent::Stop);
                    }
                } else {
                    let send = context.frame(ui).icon_tile_button(
                        BuiltinIcon::Play,
                        12.0,
                        Some(visuals.selection.stroke.color),
                    );
                    if send.on_hover_text("Send (Enter)").clicked() {
                        intents.push(ComposerIntent::Send);
                    }
                }
            });
            ui.add_space(4.0);
            // In a narrow panel each control has a row of its own (egui doesn't
            // wrap them); else they share one.
            let narrow = ui.available_width() < 340.0;
            let layout = if narrow {
                egui::Layout::top_down(egui::Align::Min)
            } else {
                egui::Layout::left_to_right(egui::Align::Center)
            };
            let full = ui.available_width();
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Ask or Agent.
                let mode = if chat.agent { "Agent" } else { "Ask" };
                egui::ComboBox::from_id_salt("copilot-chat-mode")
                    .selected_text(egui::RichText::new(mode).small())
                    .width(64.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(!chat.agent, "Ask")
                            .on_hover_text("Answers and code to copy or insert")
                            .clicked()
                        {
                            chat.agent = false;
                        }
                        if ui
                            .selectable_label(chat.agent, "Agent")
                            .on_hover_text("Reads, edits and creates files itself, asking before each")
                            .clicked()
                        {
                            chat.agent = true;
                        }
                    });
                // The model.
                if !chat.models.is_empty() {
                    let current = chat.model().map(str::to_owned);
                    let label = chat
                        .models
                        .iter()
                        .find(|model| Some(&model.id) == current.as_ref())
                        .map_or_else(String::new, |model| model.name.clone());
                    let mut picked = None;
                    // At most what's left of the row (it wraps under when that's
                    // too little), its name cut short rather than the box widening.
                    // Its arrow and padding come on top of the width it's given.
                    let width = if narrow { full - 40.0 } else { (full - 64.0 - 170.0 - 60.0).max(120.0) };
                    egui::ComboBox::from_id_salt("copilot-chat-model")
                        .width(width.clamp(60.0, 220.0))
                        .truncate()
                        .selected_text(egui::RichText::new(label).small())
                        .show_ui(ui, |ui| {
                            for model in &chat.models {
                                let chosen = Some(&model.id) == current.as_ref();
                                let mut name = model.name.clone();
                                if model.vision {
                                    name.push_str("  (images)");
                                }
                                if ui.selectable_label(chosen, name).clicked() {
                                    picked = Some(model.id.clone());
                                }
                            }
                        });
                    if picked.is_some() {
                        chat.model = picked;
                    }
                }
                // How hard it thinks, where the model can be told.
                let efforts = chat.efforts();
                if !efforts.is_empty() {
                    let shown = chat.effort.clone().unwrap_or_else(|| "Default".into());
                    let mut picked = None;
                    egui::ComboBox::from_id_salt("copilot-chat-effort")
                        .width(if narrow { (full - 40.0).max(60.0) } else { 130.0 })
                        .truncate()
                        .selected_text(egui::RichText::new(format!("Thinking: {shown}")).small())
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(chat.effort.is_none(), "Default").clicked() {
                                picked = Some(None);
                            }
                            for effort in &efforts {
                                if ui
                                    .selectable_label(chat.effort.as_ref() == Some(effort), effort)
                                    .clicked()
                                {
                                    picked = Some(Some(effort.clone()));
                                }
                            }
                        });
                    if let Some(picked) = picked {
                        chat.effort = picked;
                    }
                }

            });
        });
}

fn chip(ui: &mut egui::Ui, text: egui::RichText, on: bool) -> egui::Response {
    let fill = if on {
        ui.visuals().widgets.inactive.weak_bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
            .corner_radius(4.0),
    )
}

/// The Add Context popup under the composer: type to search, Enter or a
/// click adds.
pub fn draw_picker(ui: &mut egui::Ui, picker: &mut ContextPicker, at: egui::Rect, intents: &mut Vec<ComposerIntent>) {
    if !picker.open {
        return;
    }
    let width = at.width().min(520.0);
    let area = egui::Area::new(egui::Id::new("copilot-context-picker"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(at.left(), (at.top() - 320.0).max(0.0)))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(width);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut picker.query)
                        .hint_text("Add a file or folder…")
                        .desired_width(f32::INFINITY),
                );
                search.request_focus();
                if search.changed() {
                    picker.selected = 0;
                }
                let Some(files) = &picker.files else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(ui.text_style_height(&egui::TextStyle::Body) * 0.8));
                        ui.weak("Finding the project's files…");
                    });
                    return;
                };
                let query = bedtime_ui::picker::FuzzyQuery::new(&picker.query);
                let root = picker.root.clone().unwrap_or_default();
                let mut found: Vec<(i32, &PathBuf, bool, String)> = files
                    .iter()
                    .filter_map(|(path, folder)| {
                        let relative = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
                        let (score, _) = query.score(&relative)?;
                        Some((score, path, *folder, relative))
                    })
                    .collect();
                found.sort_by(|a, b| b.0.cmp(&a.0).then(a.3.len().cmp(&b.3.len())));
                found.truncate(12);
                if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    picker.selected = (picker.selected + 1).min(found.len().saturating_sub(1));
                }
                if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    picker.selected = picker.selected.saturating_sub(1);
                }
                if found.is_empty() {
                    ui.weak("Nothing matches");
                }
                for (index, (_, path, folder, relative)) in found.iter().enumerate() {
                    let label = format!("{relative}{}", if *folder { "/" } else { "" });
                    if ui.selectable_label(index == picker.selected, label).clicked() {
                        intents.push(ComposerIntent::Add((*path).clone()));
                        picker.open = false;
                    }
                }
                if ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && let Some((_, path, _, _)) = found.get(picker.selected)
                {
                    intents.push(ComposerIntent::Add((*path).clone()));
                    picker.open = false;
                }
            });
        });
    if ui.input(|i| i.key_pressed(egui::Key::Escape))
        || ui.input(|i| i.pointer.any_pressed())
            && !area.response.rect.contains(ui.input(|i| i.pointer.interact_pos()).unwrap_or_default())
    {
        picker.open = false;
    }
}

/// Files dragged over the panel (from the file tree, or from outside bEd):
/// taken here rather than opened, with the drop shown. Returns what was
/// dropped.
pub fn take_drops(ui: &egui::Ui, panel: egui::Rect) -> Vec<PathBuf> {
    let ctx = ui.ctx();
    let over = ctx.pointer_latest_pos().is_some_and(|at| panel.contains(at));
    if !over {
        return Vec::new();
    }
    let (hovering, dropped) = ui.input(|input| {
        (
            !input.raw.hovered_files.is_empty(),
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_owned())
                .collect::<Vec<_>>(),
        )
    });
    let tree = egui::DragAndDrop::payload::<PanelFactoryPayload>(ctx)
        .and_then(|payload| payload.content::<DraggedPaths>());
    if !hovering && dropped.is_empty() && tree.is_none() {
        return Vec::new();
    }
    PanelFactoryPayload::reserve_for_content(ctx);
    if let Some(tree) = tree {
        if ui.input(|i| i.pointer.primary_released()) {
            egui::DragAndDrop::take_payload::<PanelFactoryPayload>(ctx);
            return tree.paths.clone();
        }
    } else if !dropped.is_empty() {
        return dropped;
    }
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("copilot-drop")));
    painter.rect_filled(panel.shrink(2.0), 6.0, ui.visuals().selection.bg_fill.gamma_multiply(0.25));
    painter.rect_stroke(
        panel.shrink(2.0),
        6.0,
        egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
        egui::StrokeKind::Inside,
    );
    painter.text(
        panel.center(),
        egui::Align2::CENTER_CENTER,
        "Drop to add to the chat",
        egui::FontId::proportional(14.0),
        ui.visuals().strong_text_color(),
    );
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_image_goes_as_a_png_data_url() {
        let rgba = [255, 0, 0, 255].repeat(4 * 3);
        let image = ImageAttachment::from_rgba("Pasted".into(), 4, 3, rgba).unwrap();
        assert!(image.url.starts_with("data:image/png;base64,iVBOR"), "{}", &image.url[..40]);
        assert!(image.pixels.is_some());
        assert!(ImageAttachment::from_rgba("Bad".into(), 4, 3, vec![0; 5]).is_err());
    }

    #[test]
    fn added_paths_are_images_files_or_folders_once_each() {
        let folder = std::env::temp_dir().join(format!("bed-copilot-paths-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let png = folder.join("a.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255])).save(&png).unwrap();
        let notes = folder.join("notes.md");
        std::fs::write(&notes, "hi").unwrap();
        let mut chat = Chat::default();
        let problems = add_paths(&mut chat, &[png.clone(), notes.clone(), folder.join("sub"), notes.clone()]);
        assert!(problems.is_empty(), "{problems:?}");
        let kinds: Vec<&str> = chat
            .attachments
            .iter()
            .map(|a| match a {
                Attachment::Image(_) => "image",
                Attachment::File(_) => "file",
                Attachment::Folder(_) => "folder",
            })
            .collect();
        assert_eq!(kinds, ["image", "file", "folder"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
