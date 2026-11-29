//! Files, folders and images mentioned in a chat message where they're
//! talked about, as `@Name` in its text: drawn as chips (the file's icon, an
//! image's, and the name), an image shown on hover, a file's path. Added at
//! the caret (`@`, Add Context, a drop, a pasted image), removed whole by
//! Backspace or Delete. Sent in place: a file as its path in the text (and
//! its contents as context), an image in the message where it's mentioned,
//! between the text around it.
use crate::composer::Attachment;
use bedtime_ui::{UiContext, egui};
use serde_json::{Value, json};
use std::{ops::Range, path::Path, sync::Arc};

/// What a mention names, to draw it.
#[derive(Clone)]
pub struct Mention {
    /// As written after `@`.
    pub label: String,
    pub kind: MentionKind,
    /// A file's or folder's path; an image's source (its file, or pasted).
    pub detail: String,
    /// An image's thumbnail.
    pub texture: Option<egui::TextureHandle>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MentionKind {
    File,
    Folder,
    Image,
}

impl Mention {
    /// `attachment`, mentioned as `label` (`composer::labels`).
    pub fn of(attachment: &mut Attachment, label: String, ctx: &egui::Context) -> Self {
        match attachment {
            Attachment::File(path) => Self {
                label,
                kind: MentionKind::File,
                detail: path.display().to_string(),
                texture: None,
            },
            Attachment::Folder(path) => Self {
                label,
                kind: MentionKind::Folder,
                detail: path.display().to_string(),
                texture: None,
            },
            Attachment::Image(image) => Self {
                label,
                kind: MentionKind::Image,
                detail: image.source.clone(),
                texture: image.texture(ctx).cloned(),
            },
        }
    }
}

/// Where each of `labels` is mentioned in `text` (`@label`, the longest
/// label first where one starts another): its bytes and which label.
pub fn find(text: &str, labels: &[&str]) -> Vec<(Range<usize>, usize)> {
    let mut order: Vec<usize> = (0..labels.len()).filter(|&i| !labels[i].is_empty()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(labels[i].len()));
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = text[at..].find('@') {
        let start = at + offset;
        let rest = &text[start + 1..];
        match order.iter().find(|&&i| rest.starts_with(labels[i])) {
            Some(&i) => {
                let end = start + 1 + labels[i].len();
                found.push((start..end, i));
                at = end;
            }
            None => at = start + 1,
        }
    }
    found
}

/// Room inside a chip around its icon and name.
const PAD: f32 = 4.0;
/// Between a chip's icon and its name.
const GAP: f32 = 4.0;

/// `text` laid out with its mentions as chips: the `@` (not drawn) kept as
/// room for the icon, with room for the chip's padding around it and its
/// name (`decorate` paints the chips and icons).
pub fn layout(
    ui: &egui::Ui,
    text: &str,
    mentions: &[Mention],
    font: egui::FontId,
    color: egui::Color32,
    wrap: f32,
) -> Arc<egui::Galley> {
    let labels: Vec<&str> = mentions.iter().map(|m| m.label.as_str()).collect();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap;
    let plain = egui::TextFormat::simple(font, color);
    let mut at = 0;
    // Room for the padding at a chip's end, before the text after it.
    let mut after_chip = 0.0;
    for (range, _) in find(text, &labels) {
        if range.start > at {
            job.append(&text[at..range.start], after_chip, plain.clone());
        }
        job.append(
            "@",
            PAD,
            egui::TextFormat {
                color: egui::Color32::TRANSPARENT,
                ..plain.clone()
            },
        );
        job.append(&text[range.start + 1..range.end], GAP, plain.clone());
        at = range.end;
        after_chip = PAD;
    }
    if at < text.len() || text.is_empty() {
        job.append(&text[at..], after_chip, plain);
    }
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// Where a mention shows in a galley `layout` made: its chip on each row it
/// spans, its icon's square (on the row its `@` is on).
struct Placed {
    index: usize,
    start: usize,
    chips: Vec<egui::Rect>,
    icon: Option<egui::Rect>,
}

/// The mentions of `text` placed in `galley` (laid out by `layout`), in
/// galley coordinates.
fn placed(galley: &egui::Galley, text: &str, labels: &[&str]) -> Vec<Placed> {
    // Each mention's characters: its `@`'s index, then its name's end.
    let found = find(text, labels);
    let spans: Vec<(usize, usize)> = found
        .iter()
        .map(|(range, _)| {
            let start = text[..range.start].chars().count();
            (start, start + text[range.clone()].chars().count())
        })
        .collect();
    let size = galley
        .job
        .sections
        .first()
        .map_or(14.0, |section| section.format.font_id.size);
    // The text's middle: half the capitals' height above the baseline.
    let middle_above_baseline = size * 0.36;
    let mut out: Vec<Placed> = found
        .iter()
        .map(|(range, index)| Placed {
            index: *index,
            start: range.start,
            chips: Vec::new(),
            icon: None,
        })
        .collect();
    let mut row_start = 0;
    for row in &galley.rows {
        let first = row_start;
        row_start += row.char_count_including_newline().0;
        for (n, (at_char, end)) in spans.iter().enumerate() {
            let mut span: Option<(f32, f32, f32)> = None;
            for (i, glyph) in row.glyphs.iter().enumerate() {
                let char = first + i;
                if char < *at_char || char >= *end {
                    continue;
                }
                let left = row.pos.x + glyph.pos.x;
                let right = left + glyph.advance_width;
                let baseline = row.pos.y + glyph.pos.y;
                span = Some(match span {
                    None => (left, right, baseline),
                    Some((l, r, b)) => (l.min(left), r.max(right), b),
                });
                if char == *at_char {
                    let side = (size * 0.8).round();
                    let center = egui::pos2(left + glyph.advance_width / 2.0, baseline - middle_above_baseline);
                    out[n].icon = Some(egui::Rect::from_center_size(center, egui::vec2(side, side)));
                }
            }
            if let Some((left, right, baseline)) = span {
                let middle = baseline - middle_above_baseline;
                let height = (size + 5.0).min(row.rect().height() - 2.0);
                out[n].chips.push(egui::Rect::from_min_max(
                    egui::pos2(left - PAD, middle - height / 2.0),
                    egui::pos2(right + PAD, middle + height / 2.0),
                ));
            }
        }
    }
    out
}

/// The mentions' chips (painted at `behind`, a shape added before the
/// text, so they're under it) and icons on `galley` (drawn at `at`), and
/// on hover an image's picture or a file's path.
#[allow(clippy::too_many_arguments)]
pub fn decorate(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    galley: &egui::Galley,
    at: egui::Pos2,
    text: &str,
    mentions: &[Mention],
    clip: egui::Rect,
    behind: egui::layers::ShapeIdx,
) {
    let labels: Vec<&str> = mentions.iter().map(|m| m.label.as_str()).collect();
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| clip.contains(*p));
    let fill = ui.visuals().widgets.inactive.weak_bg_fill;
    let radius = egui::CornerRadius::same(4);
    let mut chips = Vec::new();
    for place in placed(galley, text, &labels) {
        let mention = &mentions[place.index];
        let rects: Vec<egui::Rect> = place.chips.iter().map(|r| r.translate(at.to_vec2())).collect();
        for rect in &rects {
            chips.push(egui::Shape::rect_filled(*rect, radius, fill));
        }
        if let Some(icon_room) = place.icon.map(|r| r.translate(at.to_vec2()))
            && clip.intersects(icon_room)
        {
            let text_ink = ui.visuals().text_color();
            let (icon, ink) = match mention.kind {
                MentionKind::File => {
                    let icon = bedtime_ui::file_icon(Path::new(&mention.detail));
                    let ink = bedtime_ui::icon_tint(icon)
                        .map(|rgb| bedtime_ui::theme::color(bedtime_ui::tint(&context.theme.palette, rgb)))
                        .unwrap_or(text_ink);
                    (icon, ink)
                }
                MentionKind::Folder => (bedtime_ui::BuiltinIcon::Folder, text_ink),
                MentionKind::Image => (bedtime_ui::BuiltinIcon::ViewerImage, text_ink),
            };
            context
                .frame(ui)
                .icon_tinted(icon, icon_room.min.into(), icon_room.width(), ink);
        }
        // Hovered: what it is.
        if pointer.is_some_and(|p| rects.iter().any(|r| r.contains(p))) {
            let id = ui.id().with(("mention", place.start));
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), id, egui::PopupAnchor::Pointer).show(|ui| {
                match (&mention.texture, mention.kind) {
                    (Some(texture), MentionKind::Image) => {
                        let size = texture.size_vec2();
                        let scale = (320.0 / size.x.max(1.0)).min(240.0 / size.y.max(1.0)).min(1.0);
                        ui.add(egui::Image::new((texture.id(), size * scale)).corner_radius(4.0));
                        if !mention.detail.is_empty() {
                            ui.weak(&mention.detail);
                        }
                    }
                    _ => {
                        ui.label(&mention.detail);
                    }
                }
            });
        }
    }
    ui.painter().set(behind, egui::Shape::Vec(chips));
}

/// `@label ` put in `text` at the caret of the text field `id` (at its end
/// if it has none), the caret after it.
pub fn insert(ctx: &egui::Context, id: egui::Id, text: &mut String, label: &str) {
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let chars = text.chars().count();
    let at = state
        .cursor
        .char_range()
        .map_or(chars, |range| range.primary.index.0.max(range.secondary.index.0))
        .min(chars);
    let byte = text.char_indices().nth(at).map_or(text.len(), |(byte, _)| byte);
    let before = text[..byte].chars().next_back();
    let mut token = String::new();
    if before.is_some_and(|c| !c.is_whitespace()) {
        token.push(' ');
    }
    token.push('@');
    token.push_str(label);
    token.push(' ');
    text.insert_str(byte, &token);
    let caret = at + token.chars().count();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret))));
    state.store(ctx, id);
}

/// Backspace just after a mention, or Delete just before one, removes it
/// whole (its key taken). Returns whether one went.
pub fn delete_whole(ui: &egui::Ui, id: egui::Id, text: &mut String, labels: &[&str]) -> bool {
    let (back, forward) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::Backspace) && i.modifiers.is_none(),
            i.key_pressed(egui::Key::Delete) && i.modifiers.is_none(),
        )
    });
    if !back && !forward {
        return false;
    }
    let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) else {
        return false;
    };
    let Some(range) = state.cursor.char_range() else {
        return false;
    };
    if range.primary.index.0 != range.secondary.index.0 {
        return false;
    }
    let caret = text
        .char_indices()
        .nth(range.primary.index.0)
        .map_or(text.len(), |(byte, _)| byte);
    let hit = find(text, labels).into_iter().find(|(span, _)| {
        // Backspace after it, or after the space that follows it.
        back && (span.end == caret || (span.end + 1 == caret && text[span.end..].starts_with(' ')))
            || forward && span.start == caret
    });
    let Some((span, _)) = hit else {
        return false;
    };
    let end = if back && span.end + 1 == caret { caret } else { span.end };
    text.replace_range(span.start..end, "");
    let at = text[..span.start].chars().count();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at))));
    state.store(ui.ctx(), id);
    ui.ctx().input_mut(|i| {
        let key = if back { egui::Key::Backspace } else { egui::Key::Delete };
        i.consume_key(egui::Modifiers::NONE, key);
    });
    true
}

/// The message to send for `text`: a file or folder mentioned becomes its
/// path (from `root`) in backticks; an image goes in where it's mentioned,
/// after the text before it (`Image 1:`, so the reply can name it). Also
/// returns which attachments were mentioned.
pub fn message(text: &str, attachments: &[Attachment], root: Option<&Path>) -> (Value, Vec<usize>) {
    let labels = crate::composer::labels(attachments);
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let mut parts: Vec<Value> = Vec::new();
    let mut pending = String::new();
    let mut used = Vec::new();
    let mut at = 0;
    let shown = |path: &Path| {
        let relative = root.and_then(|root| path.strip_prefix(root).ok()).unwrap_or(path);
        relative.to_string_lossy().replace('\\', "/")
    };
    for (range, index) in find(text, &refs) {
        pending.push_str(&text[at..range.start]);
        at = range.end;
        if !used.contains(&index) {
            used.push(index);
        }
        match &attachments[index] {
            Attachment::File(path) => pending.push_str(&format!("`{}`", shown(path))),
            Attachment::Folder(path) => pending.push_str(&format!("`{}/`", shown(path))),
            Attachment::Image(image) => {
                pending.push_str(&format!("[{}]", crate::composer::spaced(&labels[index])));
                parts.push(json!({ "type": "text", "text": std::mem::take(&mut pending) }));
                parts.push(json!({ "type": "image_url", "imageUrl": { "url": image.url } }));
            }
        }
    }
    pending.push_str(&text[at..]);
    if parts.is_empty() {
        return (json!(pending), used);
    }
    if !pending.trim().is_empty() {
        parts.push(json!({ "type": "text", "text": pending }));
    }
    (Value::Array(parts), used)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_are_found_longest_label_first() {
        let found = find("see @a.rs and @a.rs.bak, not @b", &["a.rs", "a.rs.bak"]);
        assert_eq!(found, vec![(4..9, 0), (14..23, 1)]);
        assert!(find("mail me@home", &["a.rs"]).is_empty());
    }

    #[test]
    fn a_message_has_files_as_paths_and_images_in_place() {
        let root = std::env::temp_dir();
        let attachments = vec![
            Attachment::File(root.join("src").join("main.rs")),
            Attachment::Image(crate::composer::ImageAttachment::test("Image 1", "data:image/png;base64,AA")),
        ];
        let (sent, used) = message("Compare @main.rs with @Image\u{a0}1 please", &attachments, Some(&root));
        assert_eq!(used, vec![0, 1]);
        assert_eq!(sent[0]["text"], "Compare `src/main.rs` with [Image 1]");
        assert_eq!(sent[1]["imageUrl"]["url"], "data:image/png;base64,AA");
        assert_eq!(sent[2]["text"], " please");
        let (plain, used) = message("Only @main.rs", &attachments, Some(&root));
        assert_eq!(plain, json!("Only `src/main.rs`"));
        assert_eq!(used, vec![0]);
    }
}
