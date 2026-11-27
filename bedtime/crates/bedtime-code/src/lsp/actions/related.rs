//! After a class is renamed, IntelliJ's "Rename Variables": the variables
//! named after it (`albumState` for `AlbumState`, `currentAlbumState`,
//! `albumStateFlow`) are offered, ticked, for renaming too (`photoState`...).
//! Each chosen one is renamed by the language server, file by file, as a
//! rename of its own (so each scope's variable is its own symbol).
use super::*;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long one file's rename may take before it's given up on.
const FILE_PATIENCE: Duration = Duration::from_secs(20);

/// A variable name to offer, what it would become, and where it's found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Related {
    pub old: String,
    pub new: String,
    pub files: Vec<PathBuf>,
    pub chosen: bool,
}

#[derive(Resource, Default)]
pub(super) struct RelatedRenames {
    /// The dialog: the class renamed, and the names offered.
    pub offer: Option<(String, String, Vec<Related>)>,
    /// Chosen renames still to do: a file, the name in it, its new name.
    queue: VecDeque<(PathBuf, String, String)>,
    current: Option<Current>,
}

struct Current {
    file: PathBuf,
    old: String,
    new: String,
    panel: Option<Entity>,
    /// A rename asked at this byte, at this revision, when.
    asked: Option<(usize, u64, Instant)>,
    since: Instant,
}

/// `name` with its first letter in lower case (`AlbumState` → `albumState`).
fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// What `variable` becomes when the class it's named after, `old`, is
/// renamed `new`: the class's part replaced in its case. `None` when it
/// isn't named after it.
/// `AlbumState` as Rust names a variable: `album_state`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for (index, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn renamed_variable(variable: &str, old: &str, new: &str) -> Option<String> {
    if variable == old {
        return None;
    }
    // Rust's `album_state`, `album_state_rx`, `current_album_state`.
    if variable.contains('_') || variable == snake(old) {
        let (old_snake, new_snake) = (snake(old), snake(new));
        let parts: Vec<&str> = variable.split('_').collect();
        let old_parts: Vec<&str> = old_snake.split('_').collect();
        let at = parts.windows(old_parts.len()).position(|window| window == old_parts.as_slice())?;
        let mut out: Vec<String> = parts[..at].iter().map(|p| p.to_string()).collect();
        out.push(new_snake);
        out.extend(parts[at + old_parts.len()..].iter().map(|p| p.to_string()));
        return Some(out.join("_"));
    }
    let (old_lower, new_lower) = (lower_first(old), lower_first(new));
    // `albumState`, `albumStateFlow`: at the start, then a new word.
    if let Some(rest) = variable.strip_prefix(&old_lower)
        && rest.chars().next().is_none_or(|c| c.is_uppercase() || c.is_ascii_digit())
    {
        return Some(format!("{new_lower}{rest}"));
    }
    // `currentAlbumState`, `currentAlbumStateFlow`: after a word.
    if let Some(at) = variable.find(old)
        && at > 0
        && variable[at + old.len()..]
            .chars()
            .next()
            .is_none_or(|c| c.is_uppercase() || c.is_ascii_digit())
    {
        return Some(format!("{}{new}{}", &variable[..at], &variable[at + old.len()..]));
    }
    None
}

/// The names in `texts` (`(file, text)`) named after class `old`, as they'd
/// be renamed to follow `new`.
pub(super) fn related_names(old: &str, new: &str, texts: &[(PathBuf, String)]) -> Vec<Related> {
    let mut found: Vec<Related> = Vec::new();
    for (file, text) in texts {
        let mut start = None;
        for (index, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
            if c.is_alphanumeric() || c == '_' {
                start.get_or_insert(index);
                continue;
            }
            let Some(from) = start.take() else {
                continue;
            };
            let word = &text[from..index];
            // Variables start in lower case.
            if !word.starts_with(|c: char| c.is_lowercase()) {
                continue;
            }
            let Some(renamed) = renamed_variable(word, old, new) else {
                continue;
            };
            match found.iter_mut().find(|related| related.old == word) {
                Some(related) => {
                    if !related.files.contains(file) {
                        related.files.push(file.clone());
                    }
                }
                None => found.push(Related {
                    old: word.to_owned(),
                    new: renamed,
                    files: vec![file.clone()],
                    chosen: true,
                }),
            }
        }
    }
    found.sort_by(|a, b| a.old.cmp(&b.old));
    found
}

/// A class `old` was renamed `new`, in `files`: offer its variables.
pub(super) fn offer(world: &mut World, old: &str, new: &str, files: Vec<PathBuf>) {
    if !old.starts_with(|c: char| c.is_uppercase()) || old == new {
        return;
    }
    let texts: Vec<(PathBuf, String)> = files
        .into_iter()
        .filter_map(|file| {
            let text = match document_for(world, &file) {
                Some(document) => {
                    let workbench = world.bedtime();
                    workbench
                        .cast_document::<TextBuffer>(document)
                        .and_then(|handle| workbench.read_document(handle).map(|t| t.to_string()))
                        .ok()?
                }
                None => std::fs::read_to_string(&file).ok()?,
            };
            Some((file, text))
        })
        .collect();
    let related = related_names(old, new, &texts);
    if !related.is_empty() {
        world.resource_mut::<RelatedRenames>().offer = Some((old.to_owned(), new.to_owned(), related));
    }
}

/// The "Rename Variables" dialog.
pub(super) fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut renames = world.resource_mut::<RelatedRenames>();
    let Some((old, new, related)) = renames.offer.as_mut() else {
        return false;
    };
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("rename-variables", context.surface));
    let mut answer = None;
    egui::Modal::new(id).show(&ctx, |ui| {
        ui.set_width(460.0);
        ui.heading("Rename Variables");
        ui.label(format!("Rename the variables named after {old} to follow {new}:"));
        ui.add_space(6.0);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for item in related.iter_mut() {
                let files = match item.files.len() {
                    1 => "1 file".to_owned(),
                    n => format!("{n} files"),
                };
                ui.checkbox(&mut item.chosen, format!("{} → {}   ({files})", item.old, item.new));
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Rename").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                answer = Some(true);
            }
            if ui.button("Skip").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                answer = Some(false);
            }
        });
    });
    match answer {
        Some(true) => {
            let (_, _, related) = renames.offer.take().unwrap();
            for item in related.into_iter().filter(|item| item.chosen) {
                for file in item.files {
                    renames.queue.push_back((file, item.old.clone(), item.new.clone()));
                }
            }
        }
        Some(false) => renames.offer = None,
        None => {}
    }
    true
}

/// The whole word `name` in `text`, its first place.
fn find_word(text: &str, name: &str) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut search = 0;
    while let Some(at) = text[search..].find(name) {
        let at = search + at;
        search = at + name.len();
        let before = text[..at].chars().last();
        let after = text[search..].chars().next();
        if !before.is_some_and(word) && !after.is_some_and(word) {
            return Some(at);
        }
    }
    None
}

/// Do the chosen renames, one at a time: open the file, ask the server to
/// rename the name's first place there, again until it's gone from it.
pub(super) fn work(world: &mut World) {
    let mut renames = world.resource_mut::<RelatedRenames>();
    if renames.current.is_none() {
        let Some((file, old, new)) = renames.queue.pop_front() else {
            return;
        };
        renames.current = Some(Current {
            file,
            old,
            new,
            panel: None,
            asked: None,
            since: Instant::now(),
        });
    }
    let current = renames.current.as_ref().unwrap();
    let (file, old, new) = (current.file.clone(), current.old.clone(), current.new.clone());
    let (since, current_panel) = (current.since, current.panel);
    if since.elapsed() > FILE_PATIENCE {
        world.resource_mut::<RelatedRenames>().current = None;
        return;
    }
    // The file open in an editor (a preview, the focus left where it was).
    let panel = match current_panel {
        Some(panel) if world.get_entity(panel).is_ok() => panel,
        _ => {
            let options = PathOptions {
                keep_focus: true,
                preview: true,
                ..default()
            };
            match world.bedtime_mut().open_path(&file, options) {
                Ok(panel) => {
                    if let Some(current) = world.resource_mut::<RelatedRenames>().current.as_mut() {
                        current.panel = Some(panel);
                    }
                    panel
                }
                Err(_) => {
                    world.resource_mut::<RelatedRenames>().current = None;
                    return;
                }
            }
        }
    };
    if answering_server(world, panel).is_err() {
        return;
    }
    let Some(document) = world.get::<DocumentReference>(panel).map(|r| r.document()) else {
        return;
    };
    let workbench = world.bedtime();
    let Ok(revision) = workbench.inspect_document(document).map(|info| info.revision) else {
        return;
    };
    let Some(text) = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle).map(|t| t.to_string()))
        .ok()
    else {
        return;
    };
    let asked = world.resource::<RelatedRenames>().current.as_ref().unwrap().asked;
    if let Some((_, asked_at, when)) = asked {
        // Waiting for the edit (the text changes); else given up on.
        if revision == asked_at && when.elapsed() < Duration::from_secs(8) {
            return;
        }
        if revision == asked_at {
            world.resource_mut::<RelatedRenames>().current = None;
            return;
        }
    }
    match find_word(&text, &old) {
        Some(byte) => {
            if rename_symbol(world, panel, byte, new).is_err() {
                world.resource_mut::<RelatedRenames>().current = None;
            } else if let Some(current) = world.resource_mut::<RelatedRenames>().current.as_mut() {
                current.asked = Some((byte, revision, Instant::now()));
            }
        }
        // Gone from this file: the next.
        None => world.resource_mut::<RelatedRenames>().current = None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_named_after_a_class_follow_it() {
        let rename = |variable| renamed_variable(variable, "AlbumState", "PhotoState");
        assert_eq!(rename("albumState").as_deref(), Some("photoState"));
        assert_eq!(rename("albumStateFlow").as_deref(), Some("photoStateFlow"));
        assert_eq!(rename("currentAlbumState").as_deref(), Some("currentPhotoState"));
        assert_eq!(rename("albumStatement"), None);
        assert_eq!(rename("album"), None);
        assert_eq!(rename("album_state").as_deref(), Some("photo_state"));
        assert_eq!(rename("current_album_state_rx").as_deref(), Some("current_photo_state_rx"));
        assert_eq!(rename("album_count"), None);
        let texts = vec![(
            PathBuf::from("A.kt"),
            "val albumState: AlbumState = x\nfun f(albumState: AlbumState, other: Int) = albumState\n".to_owned(),
        )];
        let found = related_names("AlbumState", "PhotoState", &texts);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].old.as_str(), found[0].new.as_str()), ("albumState", "photoState"));
        assert_eq!(find_word("xalbumState albumState", "albumState"), Some(12));
    }
}
