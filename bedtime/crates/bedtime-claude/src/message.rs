//! A message as Claude Code takes it, from the box: its text with what's
//! mentioned in it (chips, as in Copilot Chat: `@name`). A file mentioned
//! becomes `@path` from the folder, which Claude Code reads itself (a
//! folder, `@path/`); an image goes in where it's mentioned, as an image,
//! after `[Image 1]` in the text so the reply can name it.
use bedtime_copilot::composer::{Attachment, labels, spaced};
use bedtime_copilot::mentions::find;
use serde_json::{Value, json};
use std::path::Path;

/// The content blocks for `text` and its `attachments`.
pub fn content(text: &str, attachments: &[Attachment], root: Option<&Path>) -> Vec<Value> {
    let labels = labels(attachments);
    let names: Vec<&str> = labels.iter().map(String::as_str).collect();
    let shown = |path: &Path, folder: bool| {
        // From the folder, also when the two are spelt differently (a
        // short name, `ADMINI~1`, or a link): compared as they resolve.
        let relative = root
            .and_then(|root| {
                path.strip_prefix(root).ok().map(Path::to_path_buf).or_else(|| {
                    let (path, root) = (std::fs::canonicalize(path).ok()?, std::fs::canonicalize(root).ok()?);
                    path.strip_prefix(root).ok().map(Path::to_path_buf)
                })
            })
            .unwrap_or_else(|| path.to_path_buf());
        let mut shown = relative.to_string_lossy().replace('\\', "/");
        if folder {
            shown.push('/');
        }
        // Claude Code takes a path with spaces in quotes.
        if shown.contains(' ') { format!("@\"{shown}\"") } else { format!("@{shown}") }
    };
    let mut blocks = Vec::new();
    let mut pending = String::new();
    let mut at = 0;
    for (range, index) in find(text, &names) {
        pending.push_str(&text[at..range.start]);
        at = range.end;
        match &attachments[index] {
            Attachment::File(path) => pending.push_str(&shown(path, false)),
            Attachment::Folder(path) => pending.push_str(&shown(path, true)),
            Attachment::Image(image) => {
                // Plain spaces for Claude (the box's are no-break ones).
                pending.push_str(&format!("[{}]", spaced(&labels[index]).replace('\u{a0}', " ")));
                if let Some((media, data)) = data_url(&image.url) {
                    blocks.push(json!({ "type": "text", "text": std::mem::take(&mut pending) }));
                    blocks.push(json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": media, "data": data }
                    }));
                }
            }
        }
    }
    pending.push_str(&text[at..]);
    if !pending.trim().is_empty() || blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": pending }));
    }
    blocks
}

/// `data:image/png;base64,…` as its media type and data.
fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (media, data) = rest.split_once(";base64,")?;
    Some((media, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bedtime_copilot::composer::ImageAttachment;
    use std::path::PathBuf;

    #[test]
    fn files_become_at_paths_and_images_go_in_where_mentioned() {
        let root = PathBuf::from("/work");
        let attachments = vec![
            Attachment::File(root.join("src/main.rs")),
            Attachment::Folder(root.join("My Docs")),
            Attachment::Image(ImageAttachment::test("Image 1", "data:image/png;base64,AAAA")),
        ];
        let labels = labels(&attachments);
        let text = format!("Fix @{} using @{} and look at @{} please", labels[0], labels[1], labels[2]);
        let blocks = content(&text, &attachments, Some(&root));
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        assert_eq!(blocks[0]["text"], "Fix @src/main.rs using @\"My Docs/\" and look at [Image 1]");
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
        assert_eq!(blocks[1]["source"]["data"], "AAAA");
        assert_eq!(blocks[2]["text"], " please");
    }

    #[test]
    fn plain_text_is_one_block() {
        let blocks = content("hello", &[], None);
        assert_eq!(blocks, vec![json!({ "type": "text", "text": "hello" })]);
    }
}
