//! Local History, as IntelliJ keeps it: every file's text as it was saved
//! (and as it was first opened), kept in bEd's data folder whether or not
//! Git has it; bounded (the newest 100 a file, a month's, labelled ones
//! kept). Show Local History lists a file's versions: choosing one shows
//! the editor's text against it inline; Revert puts it back (undoably);
//! Label names one. Recently Deleted Files brings back a file that's gone.
use crate::{EditorComparison, EditorPanel, TransientComparison};
use bedtime_document::{BufferEdit, TextBuffer};
use bedtime_ui::{
    UiContext, egui,
    layouts::ModalAppExt as _,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
    theme::color,
};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, DocumentId,
    DocumentReference, EditOptions, Handler, MenusAppExt as _, Notification, PathOptions,
    StandardMenu,
};
use bevy::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub struct ShowLocalHistory;
impl Action for ShowLocalHistory {
    const KEY: &'static str = "code.local_history";
    const LABEL: &'static str = "Show Local History";
}

pub struct RecentlyDeleted;
impl Action for RecentlyDeleted {
    const KEY: &'static str = "code.recently_deleted";
    const LABEL: &'static str = "Recently Deleted Files…";
}

/// A file's versions kept, at most.
const KEEP: usize = 100;
/// How long unlabelled versions are kept.
const KEEP_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Files larger than this aren't kept.
const MAX_BYTES: usize = 2 << 20;

/// One kept version of a file.
#[derive(Clone, Debug)]
struct Version {
    /// When, in milliseconds since 1970: its name in the file's folder.
    millis: u128,
    label: Option<String>,
}

fn now_millis() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// bEd's local history folder: under its data folder.
fn root(world: &World) -> Option<PathBuf> {
    let base = world
        .get_resource::<bedtime_workbench::persistence::PersistenceDirectory>()?
        .0
        .clone()?;
    Some(base.join("local-history"))
}

/// A file's folder in the history: named for its path.
fn folder(root: &Path, file: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let plain = bedtime_host::plain_path(file).to_string_lossy().to_lowercase();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    plain.hash(&mut hasher);
    root.join(format!("{:016x}", hasher.finish()))
}

/// The versions of `file` kept, newest first.
fn versions(root: &Path, file: &Path) -> Vec<Version> {
    let folder = folder(root, file);
    let mut found: Vec<Version> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let millis: u128 = name.strip_suffix(".txt")?.parse().ok()?;
            let label = std::fs::read_to_string(folder.join(format!("{millis}.label")))
                .ok()
                .map(|label| label.trim().to_owned())
                .filter(|label| !label.is_empty());
            Some(Version { millis, label })
        })
        .collect();
    found.sort_by(|a, b| b.millis.cmp(&a.millis));
    found
}

fn version_text(root: &Path, file: &Path, millis: u128) -> Option<String> {
    std::fs::read_to_string(folder(root, file).join(format!("{millis}.txt"))).ok()
}

/// Keep `text` as `file`'s newest version, unless it's what's kept already;
/// with `label`, named (kept even when it's the same text). Older versions
/// past the bounds go.
fn record(root: &Path, file: &Path, text: &str, label: Option<&str>) -> std::io::Result<()> {
    if text.len() > MAX_BYTES {
        return Ok(());
    }
    let folder = folder(root, file);
    let kept = versions(root, file);
    let same = kept
        .first()
        .and_then(|newest| version_text(root, file, newest.millis))
        .is_some_and(|newest| newest == text);
    if same && label.is_none() {
        return Ok(());
    }
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("path"), bedtime_host::plain_path(file).to_string_lossy().as_bytes())?;
    let millis = match kept.first() {
        Some(newest) if same => newest.millis,
        _ => {
            let millis = now_millis().max(kept.first().map_or(0, |v| v.millis + 1));
            std::fs::write(folder.join(format!("{millis}.txt")), text)?;
            millis
        }
    };
    if let Some(label) = label {
        std::fs::write(folder.join(format!("{millis}.label")), label)?;
    }
    // The bounds: the newest KEEP, a month's; labelled ones stay.
    let oldest = now_millis().saturating_sub(KEEP_FOR.as_millis());
    for (index, version) in versions(root, file).iter().enumerate() {
        if version.label.is_none() && (index >= KEEP || version.millis < oldest) {
            let _ = std::fs::remove_file(folder.join(format!("{}.txt", version.millis)));
        }
    }
    Ok(())
}

/// Files with history whose file is gone: the path and its newest version.
fn deleted(root: &Path) -> Vec<(PathBuf, u128)> {
    let mut found: Vec<(PathBuf, u128)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = PathBuf::from(std::fs::read_to_string(entry.path().join("path")).ok()?);
            if path.exists() {
                return None;
            }
            let newest = versions(root, &path).first()?.millis;
            Some((path, newest))
        })
        .collect();
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found
}

/// When, as a person says it: today's time, else the date too.
fn when(millis: u128) -> String {
    let at = UNIX_EPOCH + Duration::from_millis(millis as u64);
    let ago = SystemTime::now().duration_since(at).unwrap_or_default().as_secs();
    match ago {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", ago / 60),
        3600..86_400 => format!("{} h ago", ago / 3600),
        _ => format!("{} days ago", ago / 86_400),
    }
}

/// What each open document was last seen as: dirty or not, and its file.
#[derive(Resource, Default)]
struct Watched(HashMap<DocumentId, (bool, PathBuf)>);

/// Keep what's saved: a document going from changed to unchanged was
/// saved (or put back as it was, which is kept already). One first seen is
/// kept as it was opened, so the first save has something to go back to.
fn keep_saves(world: &mut World) {
    let Some(root) = root(world) else {
        return;
    };
    let mut editors = world.query_filtered::<&DocumentReference, With<EditorPanel>>();
    let documents: Vec<DocumentId> = editors.iter(world).map(DocumentReference::document).collect();
    let mut to_keep = Vec::new();
    let mut seen = std::mem::take(&mut world.resource_mut::<Watched>().0);
    let workbench = world.bedtime();
    for document in documents {
        let Ok(info) = workbench.inspect_document(document) else {
            continue;
        };
        let Some(file) = workbench.document_file(document) else {
            continue;
        };
        let read = || {
            workbench
                .cast_document::<TextBuffer>(document)
                .ok()
                .and_then(|handle| workbench.read_document(handle).ok().map(|text| text.to_string()))
        };
        match seen.get(&document) {
            // Not read yet: looked at again next time.
            None if !info.dirty && read().is_none_or(|text| text.is_empty() && info.revision == 0) => continue,
            None => {
                if !info.dirty
                    && let Some(text) = read()
                {
                    to_keep.push((file.clone(), text));
                }
            }
            Some((was_dirty, _)) if *was_dirty && !info.dirty && !info.saving => {
                if let Some(text) = read() {
                    to_keep.push((file.clone(), text));
                }
            }
            _ => {}
        }
        seen.insert(document, (info.dirty || info.saving, file));
    }
    world.resource_mut::<Watched>().0 = seen;
    for (file, text) in to_keep {
        if let Err(error) = record(&root, &file, &text, None) {
            debug!("Local history: {error}");
        }
    }
}

#[derive(Resource, Default)]
struct Browser {
    open: bool,
    surface: Option<Entity>,
    state: PickerState,
    rows: Rows,
    /// The editor whose file's history it is; none for deleted files.
    editor: Option<Entity>,
    file: PathBuf,
    /// Naming the selected version (or the current text, `None` row).
    labelling: Option<String>,
    chosen: Option<Choice>,
}

enum Choice {
    Compare(u128),
    Revert(u128),
    Label(Option<u128>, String),
    Restore(PathBuf, u128),
}

#[derive(Default)]
struct Rows {
    /// A version (`millis`, its label), or a deleted file (its path).
    items: Vec<(u128, String, Option<PathBuf>)>,
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for Rows {
    fn filter(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.shown = (0..self.items.len()).map(|i| (i, Vec::new())).collect();
            return;
        }
        let query = picker::FuzzyQuery::new(query);
        self.shown = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, (_, label, _))| query.score(label).map(|(_, at)| (index, at)))
            .collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        self.items[self.shown[row].0].1.clone()
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let (millis, label, _) = &self.items[*index];
        let palette = &context.theme.palette;
        let (text, accent, muted) = (color(palette.text), color(palette.accent), color(palette.muted));
        let font = egui::FontId::proportional(context.metrics.font_size);
        let mut job = picker::highlighted(label, matched, font.clone(), text, accent);
        job.append(&format!("   {}", when(*millis)), 0.0, egui::TextFormat::simple(font, muted));
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        ui.painter().galley(
            egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Watched>()
        .init_resource::<Browser>()
        .add_systems(Update, (keep_saves, act))
        .add_modal(draw)
        .add_action_handler::<ShowLocalHistory>(
            Handler::new(show).available_when(|world, panel| {
                panel.is_some_and(|panel| {
                    world.get::<EditorPanel>(panel).is_some() && world.get::<DocumentReference>(panel).is_some()
                })
            }),
        )
        .add_action_handler::<RecentlyDeleted>(Handler::new(show_deleted))
        .add_menu_item::<ShowLocalHistory>(StandardMenu::File, "history")
        .add_menu_item::<RecentlyDeleted>(StandardMenu::File, "history");
}

fn show(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let editor = invocation.entity.ok_or("No editor is focused")?;
    let document = world
        .get::<DocumentReference>(editor)
        .map(DocumentReference::document)
        .ok_or("No editor is focused")?;
    let file = world.bedtime().document_file(document).ok_or("The editor has no file")?;
    let root = root(world).ok_or("bEd has no data folder for local history")?;
    let kept = versions(&root, &file);
    if kept.is_empty() {
        return Err("Nothing kept for this file yet: its versions are kept as it's saved".into());
    }
    let items = kept
        .iter()
        .enumerate()
        .map(|(index, version)| {
            let name = match (&version.label, index) {
                (Some(label), _) => label.clone(),
                (None, 0) => "Last saved".to_owned(),
                (None, _) => "Saved".to_owned(),
            };
            (version.millis, name, None)
        })
        .collect();
    open_browser(world, Some(editor), file, items);
    Ok(())
}

fn show_deleted(world: &mut World, _: ActionInvocation) -> ActionResult {
    let root = root(world).ok_or("bEd has no data folder for local history")?;
    let gone = deleted(&root);
    if gone.is_empty() {
        return Err("No deleted file has local history".into());
    }
    let items = gone
        .into_iter()
        .map(|(path, millis)| (millis, path.display().to_string(), Some(path)))
        .collect();
    open_browser(world, None, PathBuf::new(), items);
    Ok(())
}

fn open_browser(world: &mut World, editor: Option<Entity>, file: PathBuf, items: Vec<(u128, String, Option<PathBuf>)>) {
    let mut browser = world.resource_mut::<Browser>();
    browser.rows = Rows { items, shown: Vec::new() };
    browser.rows.filter("");
    browser.state = PickerState::default();
    browser.editor = editor;
    browser.file = file;
    browser.labelling = None;
    browser.open = true;
    browser.surface = None;
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut browser = world.resource_mut::<Browser>();
    if !browser.open {
        return false;
    }
    if *browser.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("local-history", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(260.0, 520.0);
    let area = egui::Modal::default_area(id.with("area"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.1));
    let state = &mut *browser;
    let deleted = state.editor.is_none();
    let selected = state
        .rows
        .shown
        .get(state.state.selected)
        .map(|(index, _)| state.rows.items[*index].clone());
    let mut close = false;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            let title = if deleted {
                "Recently Deleted Files".to_owned()
            } else {
                format!(
                    "Local History: {}",
                    state.file.file_name().unwrap_or_default().to_string_lossy()
                )
            };
            ui.label(egui::RichText::new(title).strong());
            ui.add_space(4.0);
            if let Some(label) = &mut state.labelling {
                ui.weak("Label for the selected version");
                let field = ui.add(egui::TextEdit::singleline(label).desired_width(f32::INFINITY));
                field.request_focus();
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                let (ok, cancel) = ui
                    .horizontal(|ui| (ui.button("OK").clicked() || enter, ui.button("Cancel").clicked()))
                    .inner;
                if ok && !label.trim().is_empty() {
                    state.chosen = Some(Choice::Label(selected.as_ref().map(|item| item.0), label.trim().to_owned()));
                    close = true;
                } else if cancel {
                    state.labelling = None;
                }
                return None;
            }
            let event = Picker::new(id, egui::Pos2::ZERO, width)
                .hint(if deleted {
                    "Type to filter; Enter restores the file"
                } else {
                    "Type to filter; Enter compares the editor with it"
                })
                .show_inside(ui, context, &mut state.state, &mut state.rows);
            if !deleted
                && let Some((millis, _, _)) = &selected
            {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Compare").clicked() {
                        state.chosen = Some(Choice::Compare(*millis));
                        close = true;
                    }
                    if ui.button("Revert to It").on_hover_text("Put this version's text back (undoable)").clicked() {
                        state.chosen = Some(Choice::Revert(*millis));
                        close = true;
                    }
                    if ui.button("Label…").clicked() {
                        state.labelling = Some(String::new());
                    }
                });
            }
            event
        });
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            if let Some((index, _)) = state.rows.shown.get(row) {
                let (millis, _, path) = state.rows.items[*index].clone();
                state.chosen = Some(match path {
                    Some(path) => Choice::Restore(path, millis),
                    None => Choice::Compare(millis),
                });
            }
            close = true;
        }
        Some(PickerEvent::Escaped | PickerEvent::ClickedOutside) => close = true,
        _ => {
            if state.labelling.is_some() {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    state.labelling = None;
                }
            } else {
                close |= shown.should_close();
            }
        }
    }
    if close {
        state.open = false;
    }
    true
}

/// On an editor comparing with one of its local versions.
#[derive(Component)]
struct ComparingLocal;

fn act(world: &mut World) {
    let Some(choice) = world.resource_mut::<Browser>().chosen.take() else {
        return;
    };
    let (editor, file) = {
        let browser = world.resource::<Browser>();
        (browser.editor, browser.file.clone())
    };
    let Some(root) = root(world) else {
        return;
    };
    let result = match choice {
        Choice::Compare(millis) => editor
            .ok_or_else(|| "The editor closed".to_owned())
            .and_then(|editor| compare(world, editor, &root, &file, millis)),
        Choice::Revert(millis) => editor
            .ok_or_else(|| "The editor closed".to_owned())
            .and_then(|editor| revert(world, editor, &root, &file, millis)),
        Choice::Label(millis, label) => {
            let text = match millis {
                Some(millis) => version_text(&root, &file, millis),
                None => std::fs::read_to_string(&file).ok(),
            };
            match text {
                Some(text) => {
                    // Labelling a version: name it where it is.
                    let folder = folder(&root, &file);
                    match millis {
                        Some(millis) => std::fs::write(folder.join(format!("{millis}.label")), &label)
                            .map_err(|error| error.to_string()),
                        None => record(&root, &file, &text, Some(&label)).map_err(|error| error.to_string()),
                    }
                    .map(|_| {
                        world
                            .bedtime_mut()
                            .notify(Notification::info(format!("Local History: labelled \"{label}\"")));
                    })
                }
                None => Err("That version is gone".into()),
            }
        }
        Choice::Restore(path, millis) => (|| {
            let text = version_text(&root, &path, millis).ok_or("That version is gone")?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, text).map_err(|error| error.to_string())?;
            world.bedtime_mut().open_path(&path, PathOptions::default()).map(|_| ())
        })(),
    };
    if let Err(error) = result {
        world
            .bedtime_mut()
            .notify(Notification::warning(format!("Local History: {error}")));
    }
}

/// The editor's text against `millis`'s version, inline.
fn compare(world: &mut World, editor: Entity, root: &Path, file: &Path, millis: u128) -> Result<(), String> {
    let text = version_text(root, file, millis).ok_or("That version is gone")?;
    if world.get::<EditorComparison>(editor).is_some() && world.get::<TransientComparison>(editor).is_none() {
        return Err("This editor is already showing a comparison".into());
    }
    let identity = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("local", millis, &text).hash(&mut hasher);
        hasher.finish()
    };
    world.entity_mut(editor).insert((
        ComparingLocal,
        TransientComparison,
        EditorComparison {
            comparison: crate::editor::diff::Comparison::new(identity, TextBuffer::from(text.as_str())),
            actions: Vec::new(),
        },
    ));
    let _ = world.bedtime_mut().layouts_mut().focus_panel(editor);
    Ok(())
}

/// Put `millis`'s version back in the editor, as one undoable edit.
fn revert(world: &mut World, editor: Entity, root: &Path, file: &Path, millis: u128) -> Result<(), String> {
    let text = version_text(root, file, millis).ok_or("That version is gone")?;
    let document = world
        .get::<DocumentReference>(editor)
        .map(DocumentReference::document)
        .ok_or("The editor closed")?;
    let workbench = world.bedtime();
    let handle = workbench.cast_document::<TextBuffer>(document).map_err(|e| e.to_string())?;
    let length = workbench.read_document(handle).map_err(|e| e.to_string())?.len();
    let revision = workbench.inspect_document(document).map_err(|e| e.to_string())?.revision;
    world
        .bedtime_mut()
        .edit_document(handle, revision, BufferEdit::new(0..length, text), EditOptions::new("Revert to Local Version"))
        .map(|_| ())
        .map_err(|e| e.to_string())?;
    world
        .entity_mut(editor)
        .remove::<(ComparingLocal, TransientComparison, EditorComparison)>();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_kept_once_newest_first_and_labelled() {
        let root = std::env::temp_dir().join(format!("bed-local-history-{}", now_millis()));
        let file = Path::new("C:/project/a.rs");
        record(&root, file, "one", None).unwrap();
        record(&root, file, "one", None).unwrap();
        std::thread::sleep(Duration::from_millis(3));
        record(&root, file, "two", None).unwrap();
        record(&root, file, "two", Some("before refactor")).unwrap();
        let kept = versions(&root, file);
        assert_eq!(kept.len(), 2);
        assert_eq!(version_text(&root, file, kept[0].millis).as_deref(), Some("two"));
        assert_eq!(kept[0].label.as_deref(), Some("before refactor"));
        assert_eq!(version_text(&root, file, kept[1].millis).as_deref(), Some("one"));
        // The file isn't there: it's listed as deleted.
        assert_eq!(deleted(&root).len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
