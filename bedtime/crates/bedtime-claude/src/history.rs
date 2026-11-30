//! Past conversations in this folder, as Claude Code saved them
//! (`~/.claude/projects/<folder>/<session id>.jsonl`), newest first, each
//! named by its title or its first message.
use serde_json::Value;
use std::io::Read as _;
use std::path::Path;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct Past {
    pub id: String,
    pub title: String,
    pub modified: SystemTime,
}

/// The conversations saved for `folder`, newest first (at most `limit`).
pub fn list(folder: &Path, limit: usize) -> Vec<Past> {
    let Some(saved) = crate::cli::transcripts_folder(folder) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&saved) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "jsonl"))
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((entry.path(), modified))
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.1));
    files
        .into_iter()
        .filter_map(|(path, modified)| {
            let id = path.file_stem()?.to_string_lossy().into_owned();
            let title = title(&path)?;
            Some(Past { id, title, modified })
        })
        .take(limit)
        .collect()
}

/// A conversation's name: its title if it has one (set by Claude Code or
/// renamed), else its first message; `None` for one with no message.
fn title(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(256 * 1024).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let mut first = None;
    let mut named = None;
    for line in head.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        match entry.get("type").and_then(Value::as_str) {
            Some("custom-title" | "ai-title") => {
                if let Some(title) = entry.get("customTitle").or_else(|| entry.get("aiTitle")).and_then(Value::as_str) {
                    named = Some(title.to_owned());
                }
            }
            Some("summary") if named.is_none() => {
                named = entry.get("summary").and_then(Value::as_str).map(str::to_owned);
            }
            Some("user") if first.is_none() && entry.get("isMeta").and_then(Value::as_bool) != Some(true) => {
                let text = match entry.pointer("/message/content") {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .find(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                        .and_then(|part| part.get("text").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_owned(),
                    _ => String::new(),
                };
                let text = text.trim();
                if !text.is_empty() && !text.starts_with('<') && !text.starts_with("Caveat:") {
                    first = Some(text.lines().next().unwrap_or_default().to_owned());
                }
            }
            _ => {}
        }
    }
    let title = named.or(first)?;
    Some(match title.char_indices().nth(80) {
        Some((at, _)) => format!("{}…", &title[..at]),
        None => title,
    })
}

/// How long ago, in a word or two.
pub fn ago(when: SystemTime) -> String {
    let seconds = SystemTime::now().duration_since(when).map(|age| age.as_secs()).unwrap_or(0);
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}
