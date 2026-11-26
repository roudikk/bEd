//! Code actions, rename, find references and formatting, as actions on the
//! focused editor. Each request goes to the server at once or fails at once;
//! only each kind's latest answer is used. Edits apply to open documents as
//! one undoable change each (left unsaved), and to other files on disk if
//! they haven't changed since they were read.
use super::{
    Answer, Ask, AskKind, CodeAction, DocumentServer, Encoding, LanguageServer, Location,
    RequestOrigin, WorkspaceEdit, documents::answering_server, language_activity, server_of,
};
use crate::editor::{EditorOutput, EditorPanel, Indentation, editor_id, word_at};
use bedtime_document::{BufferEdit, TextBuffer};
use bedtime_ui::{UiContext, egui};
use bedtime_workbench::{
    Action, ActionAppExt, ActionInvocation, ActionResult, BedtimeWorldExt, DocumentId,
    DocumentReference, EditOptions, Handler, Notification, Panel, PathOptions, Place, Root,
};
use bevy::prelude::*;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

pub struct CodeActions;
impl Action for CodeActions {
    const KEY: &'static str = "code.actions";
    const LABEL: &'static str = "Code Actions…";
}

pub struct RenameSymbol;
impl Action for RenameSymbol {
    const KEY: &'static str = "code.rename";
    const LABEL: &'static str = "Rename Symbol…";
}

pub struct FindReferences;
impl Action for FindReferences {
    const KEY: &'static str = "code.find_references";
    const LABEL: &'static str = "Find References";
}

pub struct FormatDocument;
impl Action for FormatDocument {
    const KEY: &'static str = "code.format";
    const LABEL: &'static str = "Format Document";
}

/// Each kind's latest request, and what's open: the code action menu, the
/// rename box, references to open.
#[derive(Resource, Default)]
struct Asks {
    latest: HashMap<AskKind, RequestOrigin>,
    next_ticket: u64,
    menu: Option<Menu>,
    rename: Option<RenameBox>,
    /// What references were asked for (the panel's title).
    references_of: String,
    /// Where they were asked from: that file, line and column, which the
    /// usages leave out (it's what the caret is on).
    references_at: Option<(PathBuf, u32, u32)>,
    /// The usages popup, over the editor they were asked in.
    usages: Option<UsagesPopup>,
    /// References clicked, opened in `Update` (opening can close panels):
    /// where, and the panel to open it away from (the References panel's),
    /// or none to open it as Go to Definition does.
    open: Vec<(Option<Entity>, PathBuf, u32, u32)>,
}

struct Menu {
    panel: Entity,
    actions: Vec<CodeAction>,
    selected: usize,
}

struct RenameBox {
    panel: Entity,
    byte: usize,
    name: String,
    focused: bool,
}

pub(crate) fn install(app: &mut App) {
    let editing =
        |world: &World, panel: Option<Entity>| panel.is_some_and(|p| server_of(world, p).is_some());
    app.init_resource::<Asks>()
        .add_action_handler::<CodeActions>(Handler::new(code_actions).available_when(editing))
        .add_action_handler::<RenameSymbol>(Handler::new(rename).available_when(editing))
        .add_action_handler::<FindReferences>(Handler::new(find_references).available_when(editing))
        .add_action_handler::<FormatDocument>(Handler::new(format).available_when(editing))
        .add_systems(Update, open_references);
}

/// Send `ask` about `panel`'s document now, or say why it can't be.
fn ask(world: &mut World, panel: Entity, ask: Ask) -> Result<(), String> {
    let (server, mut origin) = answering_server(world, panel)?;
    let mut asks = world.resource_mut::<Asks>();
    asks.next_ticket += 1;
    origin.ticket = asks.next_ticket;
    asks.latest.insert(ask.kind(), origin);
    world
        .get::<LanguageServer>(server)
        .ok_or("The language server has stopped")?
        .handle
        .ask(origin, ask)
}

/// The focused editor and its document's text.
fn editor(world: &World, invocation: &ActionInvocation) -> Result<(Entity, TextBuffer), String> {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    world
        .get::<EditorPanel>(panel)
        .ok_or("No editor is focused")?;
    let document = world
        .get::<DocumentReference>(panel)
        .ok_or("No document is shown")?
        .document();
    let workbench = world.bedtime();
    let text = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle).cloned())
        .map_err(|e| e.to_string())?;
    Ok((panel, text))
}

fn code_actions(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let (panel, _) = editor(world, &invocation)?;
    let range = world
        .get::<EditorPanel>(panel)
        .unwrap()
        .view
        .selection()
        .range();
    request_code_actions(world, panel, range)
}

/// Ask what can be done at `range` in `panel`'s document; the answer opens
/// the menu (`offered_code_actions`).
pub fn request_code_actions(
    world: &mut World,
    panel: Entity,
    range: std::ops::Range<usize>,
) -> Result<(), String> {
    ask(world, panel, Ask::CodeActions { range })
}

/// The code actions offered in `panel`'s menu, while it's open.
pub fn offered_code_actions(world: &World, panel: Entity) -> Option<&[CodeAction]> {
    let menu = world.resource::<Asks>().menu.as_ref()?;
    (menu.panel == panel).then_some(menu.actions.as_slice())
}

/// Do the menu's code action `index` (and close the menu).
pub fn choose_code_action(world: &mut World, panel: Entity, index: usize) {
    let mut asks = world.resource_mut::<Asks>();
    if asks.menu.as_ref().is_some_and(|menu| menu.panel == panel)
        && let Some(action) = asks.menu.take().unwrap().actions.get(index).cloned()
    {
        perform(world, panel, action);
    }
}

/// Rename the symbol at `byte` in `panel`'s document to `name`, everywhere.
pub fn rename_symbol(
    world: &mut World,
    panel: Entity,
    byte: usize,
    name: String,
) -> Result<(), String> {
    ask(world, panel, Ask::Rename { byte, name })
}

/// Find where the symbol at `byte` is used; the answer opens in References.
pub fn find_references_at(world: &mut World, panel: Entity, byte: usize) -> Result<(), String> {
    debug!("find references at byte {byte} in {panel}");
    ask(world, panel, Ask::References { byte })
}

/// Format `panel`'s document with its editor's indentation.
pub fn format_document(world: &mut World, panel: Entity) -> Result<(), String> {
    let indentation = world
        .get::<EditorPanel>(panel)
        .ok_or("No editor")?
        .view
        .settings
        .indentation;
    ask(
        world,
        panel,
        Ask::Format {
            tab_size: indentation.width() as u32,
            spaces: indentation != Indentation::Tabs,
        },
    )
}

/// Open the rename box at the word at the caret.
fn rename(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let (panel, text) = editor(world, &invocation)?;
    let head = world
        .get::<EditorPanel>(panel)
        .unwrap()
        .view
        .selection()
        .head();
    let word = symbol_at(&text, head).ok_or("There's no name here to rename")?;
    world.resource_mut::<Asks>().rename = Some(RenameBox {
        panel,
        byte: word.start,
        name: text.range_text(word),
        focused: false,
    });
    Ok(())
}

fn find_references(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let (panel, text) = editor(world, &invocation)?;
    let head = world
        .get::<EditorPanel>(panel)
        .unwrap()
        .view
        .selection()
        .head();
    show_usages_at(world, panel, &text, head)
}

/// Find the usages of the name at `byte` in `panel`'s `text`; they show in
/// a popup over the editor (`draw_usages`).
pub(crate) fn show_usages_at(
    world: &mut World,
    panel: Entity,
    text: &TextBuffer,
    byte: usize,
) -> Result<(), String> {
    let word = symbol_at(text, byte).ok_or("There's no name here")?;
    let line = text.line_of(word.start);
    let column = text
        .range_text(text.line_start(line)..word.start)
        .encode_utf16()
        .count();
    let file = panel_file(world, panel);
    let mut asks = world.resource_mut::<Asks>();
    asks.references_of = text.range_text(word.clone());
    asks.references_at = file.map(|file| (file, line as u32, column as u32));
    find_references_at(world, panel, word.start)
}

/// The file `panel`'s document is (as its language server knows it).
fn panel_file(world: &World, panel: Entity) -> Option<PathBuf> {
    let document = world.get::<DocumentReference>(panel)?.document();
    world
        .get::<DocumentServer>(document.0)
        .map(|server| server.file.clone())
}

fn format(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let (panel, _) = editor(world, &invocation)?;
    format_document(world, panel)
}

/// The name at `byte`, or just before it (the caret after a name).
fn symbol_at(text: &TextBuffer, byte: usize) -> Option<std::ops::Range<usize>> {
    let is_name = |range: &std::ops::Range<usize>| {
        !range.is_empty()
            && text
                .range_text(range.clone())
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_')
    };
    let here = word_at(text, byte);
    if is_name(&here) {
        return Some(here);
    }
    (byte > 0)
        .then(|| word_at(text, text.previous_grapheme(byte)))
        .filter(is_name)
}

fn label(kind: AskKind) -> &'static str {
    match kind {
        AskKind::CodeActions | AskKind::ResolveCodeAction | AskKind::Command => "Code action",
        AskKind::Rename => "Rename",
        AskKind::References => "Find References",
        AskKind::Format => "Format",
    }
}

fn tell(world: &mut World, notification: Notification) {
    world.bedtime_mut().notify(notification);
}

/// Format `panel`'s document before saving it: the request's ticket.
pub(crate) fn format_for_save(world: &mut World, panel: Entity) -> Result<u64, String> {
    format_document(world, panel)?;
    Ok(world
        .resource::<Asks>()
        .latest
        .get(&AskKind::Format)
        .map_or(0, |origin| origin.ticket))
}

/// Drop the answer to formatting request `ticket`, should it still come.
pub(crate) fn forget_format(world: &mut World, ticket: u64) {
    let mut asks = world.resource_mut::<Asks>();
    if asks
        .latest
        .get(&AskKind::Format)
        .is_some_and(|origin| origin.ticket == ticket)
    {
        asks.latest.remove(&AskKind::Format);
    }
}

/// A server's answer to one of these requests.
pub(crate) fn answered(
    world: &mut World,
    origin: RequestOrigin,
    kind: AskKind,
    result: Result<Answer, String>,
) {
    let mut asks = world.resource_mut::<Asks>();
    if asks.latest.get(&kind) != Some(&origin) {
        debug!("{} answered, but not the latest asked", label(kind));
        return;
    }
    debug!(
        "{} answered: {}",
        label(kind),
        if result.is_ok() { "ok" } else { "failed" }
    );
    asks.latest.remove(&kind);
    let Some(panel) = Entity::try_from_bits(origin.panel) else {
        return;
    };
    respond(world, origin, panel, kind, result);
    // A save may be waiting for it, done or not.
    if kind == AskKind::Format {
        crate::editor::formatted(world, origin.ticket);
    }
}

fn respond(
    world: &mut World,
    origin: RequestOrigin,
    panel: Entity,
    kind: AskKind,
    result: Result<Answer, String>,
) {
    let answer = match result {
        Ok(answer) => answer,
        Err(error) => {
            tell(
                world,
                Notification::warning(format!("{}: {error}", label(kind))),
            );
            return;
        }
    };
    match answer {
        Answer::CodeActions(actions) if actions.is_empty() => {
            tell(world, Notification::info("No code actions here"));
        }
        Answer::CodeActions(actions) => {
            world.resource_mut::<Asks>().menu = Some(Menu {
                panel,
                actions,
                selected: 0,
            });
        }
        Answer::CodeAction(action) => perform(world, panel, action),
        // Formatting is for the text it was asked about.
        Answer::Edit(_)
            if kind == AskKind::Format
                && world
                    .get::<DocumentReference>(panel)
                    .and_then(|r| world.bedtime().inspect_document(r.document()).ok())
                    .is_some_and(|info| info.revision != origin.revision) =>
        {
            tell(
                world,
                Notification::info("Format: the text changed meanwhile; not applied"),
            );
        }
        Answer::Edit(edit) => match apply_workspace_edit(world, &edit, label(kind)) {
            Ok(files) if kind == AskKind::Rename => tell(
                world,
                Notification::info(match files {
                    0 => "Nothing was renamed".to_owned(),
                    1 => "Renamed in 1 file".to_owned(),
                    n => format!("Renamed in {n} files"),
                }),
            ),
            Ok(_) => {}
            Err(error) => tell(
                world,
                Notification::warning(format!("{}: {error}", label(kind))),
            ),
        },
        Answer::References(locations) => show_usages(world, panel, locations),
        Answer::Done => {}
    }
}

/// Do a chosen code action: resolve it first if the server sent it bare,
/// then apply its edit and run its command.
fn perform(world: &mut World, panel: Entity, action: CodeAction) {
    if let Some(reason) = &action.disabled {
        tell(
            world,
            Notification::info(format!("{}: {reason}", action.title)),
        );
        return;
    }
    let result = if action.unresolved() {
        ask(world, panel, Ask::ResolveCodeAction(action.raw.clone()))
    } else {
        let encoding = language_activity(world, panel)
            .and_then(|activity| activity.encoding)
            .unwrap_or_default();
        let edited = match action.edit(encoding) {
            Some(edit) => edit.and_then(|edit| apply_workspace_edit(world, &edit, &action.title)),
            None => Ok(0),
        };
        edited.and_then(|_| match action.command() {
            Some(command) => ask(world, panel, Ask::Command(command)),
            None => Ok(()),
        })
    };
    if let Err(error) = result {
        tell(
            world,
            Notification::warning(format!("{}: {error}", action.title)),
        );
    }
}

/// Apply `edit`: to an open document as one undoable change (left unsaved),
/// else to the file on disk if it hasn't changed since it was read. Returns
/// how many files changed; every file is tried, and the problems reported.
pub(crate) fn apply_workspace_edit(
    world: &mut World,
    edit: &WorkspaceEdit,
    label: &str,
) -> Result<usize, String> {
    let mut changed = 0;
    let mut problems = Vec::new();
    for file in &edit.files {
        if file.edits.is_empty() {
            continue;
        }
        let path = file.uri.path();
        let result = match document_for(world, &path) {
            Some(document) => edit_document(world, document, &file.edits, edit.encoding, label),
            None => edit_file(&path, &file.edits, edit.encoding),
        };
        match result {
            Ok(()) => changed += 1,
            Err(error) => problems.push(format!(
                "{}: {error}",
                path.file_name().unwrap_or(path.as_os_str()).display()
            )),
        }
    }
    if problems.is_empty() {
        Ok(changed)
    } else {
        Err(problems.join("; "))
    }
}

/// The open document for the file at `path`.
fn document_for(world: &mut World, path: &Path) -> Option<DocumentId> {
    if let Some(entity) = world
        .query::<(Entity, &DocumentServer)>()
        .iter(world)
        .find(|(_, server)| server.file == path)
        .map(|(entity, _)| entity)
    {
        return Some(DocumentId(entity));
    }
    world
        .bedtime()
        .document_for_file::<TextBuffer>(path)
        .map(|handle| handle.id())
}

/// Edits converted to byte ranges in `text`, last first (so each applies to
/// the text the next one was made for). Overlapping edits are refused.
fn byte_edits(
    text: &TextBuffer,
    edits: &[(super::ProtocolRange, String)],
    encoding: Encoding,
) -> Result<Vec<(std::ops::Range<usize>, String)>, String> {
    let mut edits = edits
        .iter()
        .map(|(range, replacement)| Ok((encoding.range(text, *range)?, replacement.clone())))
        .collect::<Result<Vec<_>, String>>()?;
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    if edits.windows(2).any(|pair| pair[1].0.end > pair[0].0.start) {
        return Err("The server sent overlapping edits".into());
    }
    Ok(edits)
}

fn edit_document(
    world: &mut World,
    document: DocumentId,
    edits: &[(super::ProtocolRange, String)],
    encoding: Encoding,
    label: &str,
) -> Result<(), String> {
    let workbench = world.bedtime();
    let handle = workbench
        .cast_document::<TextBuffer>(document)
        .map_err(|e| e.to_string())?;
    let text = workbench
        .read_document(handle)
        .map_err(|e| e.to_string())?
        .clone();
    let revision = workbench
        .inspect_document(document)
        .map_err(|e| e.to_string())?
        .revision;
    let edits = byte_edits(&text, edits, encoding)?
        .into_iter()
        .map(|(range, replacement)| BufferEdit::new(range, replacement));
    world
        .bedtime_mut()
        .edit_document_transaction(handle, revision, edits, EditOptions::new(label))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn edit_file(
    path: &Path,
    edits: &[(super::ProtocolRange, String)],
    encoding: Encoding,
) -> Result<(), String> {
    let source = bedtime_filesystem::Filesystem::local().source(path);
    let read = source.read(256 * 1024 * 1024).map_err(|e| e.to_string())?;
    let original = std::str::from_utf8(&read.bytes).map_err(|_| "It isn't UTF-8 text")?;
    let text = TextBuffer::from(original);
    let mut edited = original.to_owned();
    for (range, replacement) in byte_edits(&text, edits, encoding)? {
        edited.replace_range(range, &replacement);
    }
    source
        .prepare_write(&mut std::io::Cursor::new(edited.into_bytes()))
        .and_then(|pending| {
            pending.commit(bedtime_filesystem::WriteExpectation::Contents(
                &mut std::io::Cursor::new(read.bytes),
            ))
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The code action menu and the rename box, drawn over `panel`'s editor.
pub(crate) fn draw(ui: &mut egui::Ui, world: &mut World, panel: Entity, output: &EditorOutput) {
    let popup = {
        let asks = world.resource::<Asks>();
        asks.menu.as_ref().is_some_and(|m| m.panel == panel)
            || asks.rename.as_ref().is_some_and(|r| r.panel == panel)
            || asks.usages.as_ref().is_some_and(|u| u.panel == panel)
    };
    if let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
        editor.popup = popup;
    }
    if !popup {
        return;
    }
    // The popup has the keys: the editor doesn't.
    if let Some(document) = world.get::<DocumentReference>(panel).map(|r| r.document()) {
        let id = editor_id(panel, document);
        if ui.memory(|memory| memory.has_focus(id)) {
            ui.memory_mut(|memory| memory.surrender_focus(id));
        }
    }
    let at = output.caret_rect.left_bottom();
    draw_menu(ui, world, panel, at);
    draw_rename(ui, world, panel, at);
    draw_usages(ui, world, panel, at);
}

fn draw_menu(ui: &mut egui::Ui, world: &mut World, panel: Entity, at: egui::Pos2) {
    let mut asks = world.resource_mut::<Asks>();
    let Some(menu) = asks.menu.as_mut().filter(|m| m.panel == panel) else {
        return;
    };
    let count = menu.actions.len();
    let (down, up, enter, escape) = ui.input_mut(|input| {
        (
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    if down {
        menu.selected = (menu.selected + 1) % count;
    }
    if up {
        menu.selected = (menu.selected + count - 1) % count;
    }
    let mut chosen = enter.then_some(menu.selected);
    // Drawn as egui draws menus (style, frame, layout, opening), so it looks
    // like the right-click menu; the keyboard's row looks hovered.
    let popup = egui::Popup::new(
        egui::Id::new((panel, "code-actions")),
        ui.ctx().clone(),
        at,
        ui.layer_id(),
    )
    .kind(egui::PopupKind::Menu)
    .layout(egui::Layout::top_down_justified(egui::Align::Min))
    .style(egui::containers::menu::menu_style)
    .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
    .show(|ui| {
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (index, action) in menu.actions.iter().enumerate() {
                    let selected = index == menu.selected;
                    let mut button = egui::Button::new(&action.title);
                    if selected {
                        button = button.fill(ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let response = ui.add_enabled(action.disabled.is_none(), button);
                    if selected && (down || up) {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        chosen = Some(index);
                    }
                    if let Some(reason) = &action.disabled {
                        response.on_disabled_hover_text(reason);
                    }
                }
            });
    });
    let popup_rect = popup.map(|shown| shown.response.rect);
    let clicked_outside = ui.input(|input| {
        input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pointer| !popup_rect.is_some_and(|rect| rect.contains(pointer)))
    });
    if escape || clicked_outside || chosen.is_some() {
        let menu = asks.menu.take().unwrap();
        if let Some(index) = chosen {
            perform(world, panel, menu.actions[index].clone());
        }
    }
}

fn draw_rename(ui: &mut egui::Ui, world: &mut World, panel: Entity, at: egui::Pos2) {
    let mut asks = world.resource_mut::<Asks>();
    let Some(rename) = asks.rename.as_mut().filter(|r| r.panel == panel) else {
        return;
    };
    let id = egui::Id::new((panel, "rename"));
    let mut done = None;
    egui::Area::new(id.with("area"))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .constrain_to(ui.ctx().content_rect().shrink(8.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut rename.name)
                        .id(id)
                        .hint_text("New name")
                        .desired_width(240.0),
                );
                if !rename.focused {
                    response.request_focus();
                    rename.focused = true;
                }
                let (enter, escape) = ui.input(|input| {
                    (
                        input.key_pressed(egui::Key::Enter),
                        input.key_pressed(egui::Key::Escape),
                    )
                });
                if escape {
                    done = Some(None);
                } else if response.lost_focus() {
                    done = Some(enter.then(|| (rename.byte, rename.name.trim().to_owned())));
                }
            });
        });
    if let Some(choice) = done {
        asks.rename = None;
        if let Some((byte, name)) = choice.filter(|(_, name)| !name.is_empty())
            && let Err(error) = rename_symbol(world, panel, byte, name)
        {
            tell(world, Notification::warning(format!("Rename: {error}")));
        }
    }
}

/// Where a symbol is used: files, then lines with their text. Clicking one
/// opens it there. Not saved with the layout.
#[bedtime_ui::panel]
#[derive(Default)]
pub struct ReferencesPanel {
    of: String,
    files: Vec<(PathBuf, Vec<Reference>)>,
}

struct Reference {
    line: u32,
    column: u32,
    text: String,
}

/// The usages popup: where a name is used, one row each, the keyboard's row
/// highlighted. Enter or a click opens one; Escape or a click elsewhere
/// closes it; "Open in panel" keeps them in the References panel.
struct UsagesPopup {
    panel: Entity,
    of: String,
    usages: Vec<Usage>,
    selected: usize,
    /// Scroll the selected row into view (it moved by key).
    reveal: bool,
}

#[derive(Clone)]
struct Usage {
    path: PathBuf,
    line: u32,
    /// UTF-16 code units, as the server counts them.
    column: u32,
    /// The line, trimmed, and where the name is in it (chars).
    text: String,
    name: std::ops::Range<usize>,
}

/// The usages in `locations`, in the order they're listed: `here`'s file
/// (where they were asked) first, then by path and position; the place
/// asked from itself left out.
fn usages(
    world: &mut World,
    locations: Vec<Location>,
    here: Option<&(PathBuf, u32, u32)>,
) -> Vec<Usage> {
    let mut files: BTreeMap<PathBuf, Vec<&Location>> = BTreeMap::new();
    for location in &locations {
        files.entry(location.uri.path()).or_default().push(location);
    }
    let mut found = Vec::new();
    for (path, locations) in files {
        // Each line's text, from the open document or the file.
        let text = match document_for(world, &path) {
            Some(document) => {
                let workbench = world.bedtime();
                workbench
                    .cast_document::<TextBuffer>(document)
                    .and_then(|handle| workbench.read_document(handle).map(|t| t.to_string()))
                    .ok()
            }
            None => std::fs::read_to_string(&path).ok(),
        };
        let lines: Vec<&str> = text.as_deref().map_or(Vec::new(), |t| t.lines().collect());
        for location in locations {
            let (start, end) = (location.range.start, location.range.end);
            if here.is_some_and(|(file, line, column)| {
                *file == path
                    && *line == start.line
                    && (start.character..=end.character).contains(column)
            }) {
                continue;
            }
            let line = lines.get(start.line as usize).copied().unwrap_or_default();
            let (text, name) = usage_text(
                line,
                start.character,
                (end.line == start.line).then_some(end.character),
            );
            found.push(Usage {
                path: path.clone(),
                line: start.line,
                column: start.character,
                text,
                name,
            });
        }
    }
    let first = here.map(|(file, _, _)| file.clone());
    found.sort_by(|a, b| {
        (Some(&a.path) != first.as_ref(), &a.path, a.line, a.column).cmp(&(
            Some(&b.path) != first.as_ref(),
            &b.path,
            b.line,
            b.column,
        ))
    });
    found
}

/// `line` trimmed (and cut to 200 characters), and where the UTF-16 range
/// `start..end` (to the name's end, without `end`) is in it, in chars.
fn usage_text(line: &str, start: u32, end: Option<u32>) -> (String, std::ops::Range<usize>) {
    let char_at = |units: u32| {
        let mut counted = 0;
        for (index, c) in line.chars().enumerate() {
            if counted >= units as usize {
                return index;
            }
            counted += c.len_utf16();
        }
        line.chars().count()
    };
    let lead = line.chars().take_while(|c| c.is_whitespace()).count();
    let text: String = line.trim().chars().take(200).collect();
    let length = text.chars().count();
    let from = char_at(start).saturating_sub(lead).min(length);
    let to = match end {
        Some(end) => char_at(end).saturating_sub(lead),
        None => {
            from + text
                .chars()
                .skip(from)
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .count()
        }
    }
    .clamp(from, length);
    (text, from..to)
}

/// The server's answer to Find References from `panel`: one usage opens at
/// once; more show in the popup over the editor (or, without one, in the
/// References panel).
fn show_usages(world: &mut World, panel: Entity, locations: Vec<Location>) {
    let here = world.resource_mut::<Asks>().references_at.take();
    let of = std::mem::take(&mut world.resource_mut::<Asks>().references_of);
    let usages = usages(world, locations, here.as_ref());
    match usages.as_slice() {
        [] => tell(world, Notification::info(format!("No usages of {of}"))),
        [only] => {
            let open = (None, only.path.clone(), only.line, only.column);
            world.resource_mut::<Asks>().open.push(open);
        }
        _ if world.get::<EditorPanel>(panel).is_some() => {
            world.resource_mut::<Asks>().usages = Some(UsagesPopup {
                panel,
                of,
                usages,
                selected: 0,
                reveal: true,
            });
        }
        _ => show_references(world, of, usages),
    }
}

/// The module and source set a file is in, as a Gradle build has them
/// (`feature/profile/impl · commonMain`), else its folder; relative to `root`.
fn usage_place(path: &Path, root: Option<&Path>) -> String {
    let relative = relative_to(path, root);
    let parts: Vec<String> = relative
        .parent()
        .into_iter()
        .flat_map(|parent| parent.components())
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    match parts.iter().position(|part| part == "src") {
        Some(src) => {
            let module = parts[..src].join("/");
            match parts.get(src + 1) {
                Some(set) if module.is_empty() => set.clone(),
                Some(set) => format!("{module} · {set}"),
                None => module,
            }
        }
        None => parts.join("/"),
    }
}

/// `path` under `root`, however the two are spelled: a canonical root is
/// verbatim on Windows (`\\?\C:\…`), and drive letters and case may differ.
fn relative_to(path: &Path, root: Option<&Path>) -> PathBuf {
    let Some(root) = root else {
        return path.to_owned();
    };
    if let Ok(relative) = path.strip_prefix(root) {
        return relative.to_owned();
    }
    let plain = |p: &Path| {
        let text = p.to_string_lossy().replace('\\', "/");
        text.strip_prefix("//?/").map(str::to_owned).unwrap_or(text)
    };
    let (full, base) = (plain(path), plain(root));
    let base = base.trim_end_matches('/');
    // Windows names files case-insensitively.
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    match full.get(..base.len()) {
        Some(head) if same(head, base) && full[base.len()..].starts_with('/') => {
            PathBuf::from(&full[base.len() + 1..])
        }
        _ => path.to_owned(),
    }
}

/// One row of the popup: the line with the name marked, and at the right
/// the file and line, then its module and source set.
fn draw_usage(
    ui: &mut egui::Ui,
    usage: &Usage,
    root: Option<&Path>,
    selected: bool,
    height: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let visuals = ui.visuals().clone();
    if selected {
        ui.painter()
            .rect_filled(rect, 3.0, visuals.selection.bg_fill.gamma_multiply(0.6));
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let body = egui::TextStyle::Body.resolve(ui.style());
    let (ink, weak) = (visuals.text_color(), visuals.weak_text_color());

    let mut right = egui::text::LayoutJob::default();
    let file = usage.path.file_name().unwrap_or_default().to_string_lossy();
    right.append(
        &format!("{file}:{}", usage.line + 1),
        0.0,
        egui::TextFormat::simple(body.clone(), ink),
    );
    let place = usage_place(&usage.path, root);
    if !place.is_empty() {
        right.append(&place, 10.0, egui::TextFormat::simple(body, weak));
    }
    right.wrap.max_width = rect.width() * 0.5;
    right.wrap.max_rows = 1;
    right.wrap.break_anywhere = true;
    let right = ui.painter().layout_job(right);
    let right_at = egui::pos2(
        rect.right() - 6.0 - right.size().x,
        rect.center().y - right.size().y / 2.0,
    );

    let chars: Vec<char> = usage.text.chars().collect();
    let piece = |range: std::ops::Range<usize>| chars[range].iter().collect::<String>();
    let plain = egui::TextFormat::simple(mono, ink);
    let marked = egui::TextFormat {
        background: visuals.selection.bg_fill.gamma_multiply(0.5),
        color: visuals.strong_text_color(),
        ..plain.clone()
    };
    let mut left = egui::text::LayoutJob::default();
    left.append(&piece(0..usage.name.start), 0.0, plain.clone());
    left.append(&piece(usage.name.clone()), 0.0, marked);
    left.append(&piece(usage.name.end..chars.len()), 0.0, plain);
    left.wrap.max_width = (rect.width() - right.size().x - 28.0).max(40.0);
    left.wrap.max_rows = 1;
    left.wrap.break_anywhere = true;
    let left = ui.painter().layout_job(left);

    let painter = ui.painter().with_clip_rect(rect);
    painter.galley(
        egui::pos2(rect.left() + 6.0, rect.center().y - left.size().y / 2.0),
        left,
        ink,
    );
    painter.galley(right_at, right, ink);
    // Read out (and found by scripts) as what it shows.
    let spoken = format!("{} — {file}:{} {place}", usage.text, usage.line + 1);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &spoken));
    response
}

fn draw_usages(ui: &mut egui::Ui, world: &mut World, panel: Entity, at: egui::Pos2) {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let mut asks = world.resource_mut::<Asks>();
    let Some(popup) = asks.usages.as_mut().filter(|u| u.panel == panel) else {
        return;
    };
    let count = popup.usages.len();
    let keys = ui.input_mut(|input| {
        [
            egui::Key::ArrowDown,
            egui::Key::ArrowUp,
            egui::Key::PageDown,
            egui::Key::PageUp,
            egui::Key::Home,
            egui::Key::End,
            egui::Key::Enter,
            egui::Key::Escape,
        ]
        .map(|key| input.consume_key(egui::Modifiers::NONE, key))
    });
    let [down, up, page_down, page_up, home, end, enter, escape] = keys;
    let before = popup.selected;
    if down {
        popup.selected = (popup.selected + 1) % count;
    }
    if up {
        popup.selected = (popup.selected + count - 1) % count;
    }
    if page_down {
        popup.selected = (popup.selected + 10).min(count - 1);
    }
    if page_up {
        popup.selected = popup.selected.saturating_sub(10);
    }
    if home {
        popup.selected = 0;
    }
    if end {
        popup.selected = count - 1;
    }
    let reveal = popup.reveal || popup.selected != before;
    popup.reveal = false;
    let mut chosen = enter.then_some(popup.selected);
    let mut to_panel = false;
    let id = egui::Id::new((panel, "usages"));
    let height = {
        let style = ui.style();
        egui::TextStyle::Monospace
            .resolve(style)
            .size
            .max(egui::TextStyle::Body.resolve(style).size)
            + 8.0
    };
    let shown = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .constrain_to(ui.ctx().content_rect().shrink(8.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(720.0_f32.min(ui.ctx().content_rect().width() - 32.0));
                ui.horizontal(|ui| {
                    ui.strong(format!("Usages of {}", popup.of));
                    ui.weak(match count {
                        1 => "1 usage".to_owned(),
                        n => format!("{n} usages"),
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        to_panel = ui
                            .small_button("Open in panel")
                            .on_hover_text("Keep these in the References panel")
                            .clicked();
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(height * 14.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, height, count, |ui, rows| {
                        for index in rows {
                            let usage = &popup.usages[index];
                            let selected = index == popup.selected;
                            let response = draw_usage(ui, usage, root.as_deref(), selected, height);
                            if selected && reveal {
                                response.scroll_to_me(None);
                            }
                            let shown_path = relative_to(&usage.path, root.as_deref())
                                .display()
                                .to_string();
                            if response.on_hover_text(shown_path).clicked() {
                                chosen = Some(index);
                            }
                        }
                    });
            });
        });
    let clicked_outside = ui.input(|input| {
        input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pointer| !shown.response.rect.contains(pointer))
    });
    if escape || clicked_outside || chosen.is_some() || to_panel {
        let popup = asks.usages.take().unwrap();
        if let Some(index) = chosen {
            let usage = &popup.usages[index];
            asks.open
                .push((None, usage.path.clone(), usage.line, usage.column));
        } else if to_panel {
            show_references(world, popup.of, popup.usages);
        }
    }
}

/// Show `usages` in the current layout's References panel, made if needed.
fn show_references(world: &mut World, of: String, usages: Vec<Usage>) {
    let mut files: BTreeMap<PathBuf, Vec<Reference>> = BTreeMap::new();
    for usage in usages {
        files.entry(usage.path).or_default().push(Reference {
            line: usage.line,
            column: usage.column,
            text: usage.text,
        });
    }
    for references in files.values_mut() {
        references.sort_by_key(|reference| (reference.line, reference.column));
    }
    let content = ReferencesPanel {
        of,
        files: files.into_iter().collect(),
    };
    let Some(layout) = world.bedtime().layouts().active() else {
        return;
    };
    match world.bedtime().layouts().find::<ReferencesPanel>(layout) {
        Some(panel) => {
            world.entity_mut(panel).insert(content);
            let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
        }
        None => {
            world.spawn((content, Place::largest()));
            world.flush();
        }
    }
}

impl Panel for ReferencesPanel {
    const LABEL: &'static str = "References";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let Some(references) = world.get::<ReferencesPanel>(panel) else {
            return;
        };
        let root = world.get_resource::<Root>().map(|root| root.0.clone());
        let mut open = None;
        let count: usize = references.files.iter().map(|(_, refs)| refs.len()).sum();
        egui::ScrollArea::vertical()
            .id_salt((panel, "references"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE.inner_margin(8).show(ui, |ui| {
                    ui.weak(match count {
                        1 => format!("1 reference to {}", references.of),
                        n => format!("{n} references to {}", references.of),
                    });
                    for (path, lines) in &references.files {
                        ui.add_space(context.metrics.spacing[0]);
                        let shown = root
                            .as_ref()
                            .and_then(|root| path.strip_prefix(root).ok())
                            .unwrap_or(path);
                        ui.strong(shown.display().to_string());
                        for reference in lines {
                            let text = egui::RichText::new(format!(
                                "{:>5}  {}",
                                reference.line + 1,
                                reference.text
                            ))
                            .monospace();
                            if ui.add(egui::Button::selectable(false, text)).clicked() {
                                open = Some((
                                    Some(panel),
                                    path.clone(),
                                    reference.line,
                                    reference.column,
                                ));
                            }
                        }
                    }
                });
            });
        if let Some(open) = open {
            world.resource_mut::<Asks>().open.push(open);
        }
    }
}

/// Open clicked references (out of drawing: opening can close panels).
fn open_references(world: &mut World) {
    let open = std::mem::take(&mut world.resource_mut::<Asks>().open);
    for (from, path, line, column) in open {
        // Somewhere other than the references panel.
        let options = PathOptions {
            line: Some((line, column)),
            place: from.map(bedtime_workbench::Placement::From),
            ..default()
        };
        if let Err(error) = world.bedtime_mut().open_path(&path, options) {
            tell(world, Notification::warning(error));
        }
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn a_usage_line_is_trimmed_with_its_name_marked() {
        let (text, name) = usage_text("        MFAvatar(user = it)", 8, Some(16));
        assert_eq!(text, "MFAvatar(user = it)");
        assert_eq!(&text[name], "MFAvatar");
        // Without an end, to the end of the name; UTF-16 columns past emoji.
        let (text, name) = usage_text("val 🙂 = Thing()", 9, None);
        let marked: String = text.chars().skip(name.start).take(name.len()).collect();
        assert_eq!(marked, "Thing");
    }

    #[test]
    fn usages_say_their_module_and_source_set() {
        let root = Path::new("/repo");
        let file = Path::new("/repo/feature/profile/impl/src/commonMain/kotlin/a/B.kt");
        assert_eq!(
            usage_place(file, Some(root)),
            "feature/profile/impl · commonMain"
        );
        assert_eq!(
            usage_place(Path::new("/repo/src/main/x.rs"), Some(root)),
            "main"
        );
        assert_eq!(
            usage_place(Path::new("/repo/tools/x.py"), Some(root)),
            "tools"
        );
        #[cfg(windows)]
        {
            let root = Path::new(r"\\?\C:\Users\me\Repo");
            let file = Path::new(r"c:\users\me\repo\feature\album\impl\src\commonMain\kotlin\A.kt");
            assert_eq!(
                usage_place(file, Some(root)),
                "feature/album/impl · commonMain"
            );
        }
    }
}
