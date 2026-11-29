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
use bedtime_ui::{UiContext, egui, layouts::ModalAppExt as _};
use bedtime_workbench::{
    Action, ActionAppExt, ActionInvocation, ActionResult, BedtimeWorldExt, DocumentId,
    DocumentReference, EditOptions, Handler, Notification, Panel, PathOptions, Place, Root,
};
use bevy::prelude::*;
pub use usages::{ReferencesPanel, show_places};
use usages::{UsagesPopup, draw_usages, show_usages};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

mod constructors;
mod hierarchy;
pub(crate) use constructors::class_at as constructor_class_at;
mod related;
mod usages;
pub use hierarchy::{CallHierarchy, HierarchyPanel, TypeHierarchy};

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

/// What implements the symbol at the caret (IntelliJ's Ctrl+Alt+B).
pub struct GoToImplementation;
impl Action for GoToImplementation {
    const KEY: &'static str = "code.go_to_implementation";
    const LABEL: &'static str = "Go to Implementation";
}

/// IntelliJ's Go to Type Declaration (Ctrl+Shift+B): where the type of
/// the name at the caret is declared.
pub struct GoToTypeDefinition;
impl Action for GoToTypeDefinition {
    const KEY: &'static str = "code.go_to_type_definition";
    const LABEL: &'static str = "Go to Type Definition";
}

/// IntelliJ's Go to Super Method (Ctrl+U): the type a class extends, the
/// member an override overrides.
pub struct GoToSuper;
impl Action for GoToSuper {
    const KEY: &'static str = "code.go_to_super";
    const LABEL: &'static str = "Go to Super";
}

pub struct FindReferences;
impl Action for FindReferences {
    const KEY: &'static str = "code.find_references";
    const LABEL: &'static str = "Find References";
}

/// IntelliJ's Optimize Imports (Ctrl+Alt+O): the server's organize-imports
/// action for the file, applied.
pub struct OptimizeImports;
impl Action for OptimizeImports {
    const KEY: &'static str = "code.optimize_imports";
    const LABEL: &'static str = "Optimize Imports";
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
    /// The rename asked of the server: the name's old text and its new.
    renaming: Option<(String, String)>,
    /// A rename waiting for the server to finish loading the project: its
    /// panel, byte, new name, since when.
    deferred_rename: Option<(Entity, usize, String, std::time::Instant)>,
    /// The rename last asked: its panel, byte and new name, and how often
    /// it has been asked again since the server couldn't do it yet.
    last_rename: Option<(Entity, usize, String, u32)>,
    /// When to ask it again (kotlin-lsp refuses while a Gradle import
    /// replaces its project model: "cannot be analyzed in the context of
    /// the current session").
    rename_retry: Option<std::time::Instant>,
    /// A type Ctrl+clicked in a hover: the symbol search's ticket and the
    /// name looked for.
    type_lookup: Option<(u64, String)>,
    /// What references were asked for (the panel's title).
    references_of: String,
    /// The references asked are a constructor's: only calls are shown.
    constructions: bool,
    /// Where they were asked from: that file, line and column, which the
    /// usages leave out (it's what the caret is on).
    references_at: Option<(PathBuf, u32, u32)>,
    /// The usages popup, over the editor they were asked in.
    usages: Option<UsagesPopup>,
    /// The plugins' actions for the code actions asked last (their panel),
    /// put in the menu with the server's answer.
    local: Option<(Entity, Vec<LocalAction>)>,
    /// Where the last Cmd/Ctrl-click was (its panel, the bottom left of the
    /// name clicked, when): the usages popup it brings opens there.
    click_anchor: Option<(Entity, egui::Pos2, std::time::Instant)>,
    /// References clicked, opened in `Update` (opening can close panels):
    /// where, and the panel to open it away from (the References panel's),
    /// or none to open it as Go to Definition does.
    open: Vec<(Option<Entity>, PathBuf, u32, u32)>,
}

struct Menu {
    panel: Entity,
    actions: Vec<CodeAction>,
    selected: usize,
    /// What the menu's plugin-given actions do, by their index here.
    local: Vec<LocalAction>,
}

/// The kind of a plugin's own action in the menu (a quick fix, so it's
/// listed with the server's fixes).
const LOCAL_KIND: &str = "quickfix.bedtime.local";

/// An action a plugin adds to Alt+Enter's menu for the code at the caret
/// (detekt's fix for its finding there, say): its title, and what it does.
#[derive(Clone)]
pub struct LocalAction {
    pub title: String,
    pub run: std::sync::Arc<dyn Fn(&mut World, Entity) -> Result<(), String> + Send + Sync>,
}

/// What a plugin offers in Alt+Enter's menu for `range` of `panel`'s
/// document: `app.world_mut().resource_mut::<LocalCodeActions>().0.push(..)`.
#[derive(Resource, Default)]
pub struct LocalCodeActions(pub Vec<fn(&World, Entity, std::ops::Range<usize>) -> Vec<LocalAction>>);

/// The plugins' actions for `range`, as menu entries.
fn local_actions(world: &World, panel: Entity, range: std::ops::Range<usize>) -> Vec<LocalAction> {
    world
        .get_resource::<LocalCodeActions>()
        .map(|providers| {
            providers
                .0
                .iter()
                .flat_map(|provider| provider(world, panel, range.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn local_entry(index: usize, action: &LocalAction) -> CodeAction {
    CodeAction {
        title: action.title.clone(),
        kind: Some(LOCAL_KIND.to_owned()),
        disabled: None,
        raw: std::sync::Arc::new(serde_json::json!({ "bedtime_local": index })),
    }
}

struct RenameBox {
    panel: Entity,
    byte: usize,
    name: String,
    /// The name as it was.
    from: String,
    focused: bool,
}

pub(crate) fn install(app: &mut App) {
    let editing =
        |world: &World, panel: Option<Entity>| panel.is_some_and(|p| server_of(world, p).is_some());
    app.init_resource::<Asks>()
        .init_resource::<LocalCodeActions>()
        // In any editor: plugins (detekt) offer fixes without a server.
        .add_action_handler::<CodeActions>(Handler::new(code_actions).available_when(
            |world: &World, panel: Option<Entity>| panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some()),
        ))
        .add_action_handler::<RenameSymbol>(Handler::new(rename).available_when(editing))
        .add_action_handler::<FindReferences>(Handler::new(find_references).available_when(editing))
        .add_action_handler::<GoToImplementation>(
            Handler::new(|world, invocation| {
                let (panel, _) = editor(world, &invocation)?;
                let byte = world.get::<EditorPanel>(panel).unwrap().view.selection().head();
                find_implementations_at(world, panel, byte)
            })
            .available_when(editing),
        )
        .add_action_handler::<FormatDocument>(Handler::new(format).available_when(editing))
        .add_action_handler::<GoToTypeDefinition>(
            Handler::new(|world, invocation| {
                let (panel, _) = editor(world, &invocation)?;
                let byte = world.get::<EditorPanel>(panel).unwrap().view.selection().head();
                ask(world, panel, Ask::TypeDefinition { byte })
            })
            .available_when(editing),
        )
        .add_action_handler::<GoToSuper>(
            Handler::new(|world, invocation| {
                let (panel, _) = editor(world, &invocation)?;
                let byte = world.get::<EditorPanel>(panel).unwrap().view.selection().head();
                let text = world
                    .get::<DocumentReference>(panel)
                    .and_then(|r| {
                        let workbench = world.bedtime();
                        let handle = workbench.cast_document::<TextBuffer>(r.document()).ok()?;
                        Some(workbench.read_document(handle).ok()?.to_string())
                    })
                    .ok_or("No text")?;
                let (at, member) = super::supers::target(&text, byte)
                    .ok_or("Nothing here extends or overrides anything")?;
                super::documents::super_definition(world, panel, at, member)
            })
            .available_when(editing),
        )
        .add_action_handler::<OptimizeImports>(
            Handler::new(|world, invocation| {
                let (panel, _) = editor(world, &invocation)?;
                optimize_imports(world, panel)
            })
            .available_when(editing),
        )
        .init_resource::<related::RelatedRenames>()
        .add_plugins(hierarchy::install)
        .add_modal(related::draw)
        .add_systems(Update, (open_references, related::work, deferred_rename, retry_rename));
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

/// Ask `panel`'s server for the workspace's symbols matching `query`: the
/// ticket the answer comes back with (`everywhere::found_symbols`).
pub fn ask_symbols(world: &mut World, panel: Entity, query: String) -> Result<u64, String> {
    ask(world, panel, Ask::Symbols { query })?;
    Ok(world.resource::<Asks>().next_ticket)
}

/// Go to the declaration of the type called `name` (Ctrl+click in a hover,
/// as in IntelliJ's quick documentation): the workspace's symbol of that
/// name, a class or interface first.
pub fn go_to_type(world: &mut World, panel: Entity, name: String) -> Result<(), String> {
    let ticket = ask_symbols(world, panel, name.clone())?;
    world.resource_mut::<Asks>().type_lookup = Some((ticket, name));
    Ok(())
}

/// The symbol `name` is best taken to mean: an exact name, a type before a
/// function before anything else.
fn best_type(symbols: &[super::WorkspaceSymbol], name: &str) -> Option<Location> {
    let rank = |kind: u64| match kind {
        5 | 10 | 11 | 23 | 26 => 0, // class, enum, interface, struct, type parameter
        6 | 9 | 12 => 1,           // method, constructor, function
        _ => 2,
    };
    symbols
        .iter()
        .filter(|symbol| symbol.name == name)
        .min_by_key(|symbol| rank(symbol.kind))
        .map(|symbol| symbol.location.clone())
}

/// Run a server's command (a completion's, say) for `panel`'s document; its
/// edits come back as the server's own.
pub fn run_command(world: &mut World, panel: Entity, command: serde_json::Value) -> Result<(), String> {
    ask(world, panel, Ask::Command(std::sync::Arc::new(command)))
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
    let (panel, text) = editor(world, &invocation)?;
    let revision = world
        .get::<DocumentReference>(panel)
        .and_then(|r| world.bedtime().inspect_document(r.document()).ok())
        .map_or(0, |info| info.revision);
    let view = &world.get::<EditorPanel>(panel).unwrap().view;
    let range = view.fix_range(&text, revision, view.selection().range());
    let local = local_actions(world, panel, range.clone());
    match request_code_actions(world, panel, range) {
        // The server's answer opens the menu, these with them.
        Ok(()) => {
            world.resource_mut::<Asks>().local = Some((panel, local));
            Ok(())
        }
        // No server: the plugins' own, if there are any.
        Err(_) if !local.is_empty() => {
            let actions = local.iter().enumerate().map(|(i, a)| local_entry(i, a)).collect();
            world.resource_mut::<Asks>().menu = Some(Menu {
                panel,
                actions,
                selected: 0,
                local,
            });
            Ok(())
        }
        Err(_) if server_of(world, panel).is_none() => Err("Nothing to fix or change here".into()),
        Err(error) => Err(error),
    }
}

/// Fixes first, as IntelliJ lists them: the server's preferred ones, then
/// quick fixes, then the rest (refactorings, source actions); usable ones
/// before those it says can't be used here.
fn rank_actions(actions: &mut [CodeAction]) {
    actions.sort_by_key(|action| {
        let preferred = action.raw["isPreferred"].as_bool() == Some(true);
        let kind = action.kind.as_deref().unwrap_or_default();
        let group = if preferred {
            0
        } else if kind.starts_with("quickfix") {
            1
        } else if kind.is_empty() {
            2
        } else {
            3
        };
        (action.disabled.is_some(), group)
    });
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
    if asks.menu.as_ref().is_some_and(|menu| menu.panel == panel) {
        let menu = asks.menu.take().unwrap();
        run_chosen(world, panel, menu, index);
    }
}

/// Do the `index`th of `menu`'s actions: a plugin's own, or the server's.
fn run_chosen(world: &mut World, panel: Entity, menu: Menu, index: usize) {
    let Some(action) = menu.actions.get(index).cloned() else {
        return;
    };
    let local = (action.kind.as_deref() == Some(LOCAL_KIND))
        .then(|| action.raw["bedtime_local"].as_u64())
        .flatten()
        .and_then(|i| menu.local.get(i as usize).cloned());
    match local {
        Some(local) => {
            if let Err(error) = (local.run)(world, panel) {
                tell(world, Notification::warning(format!("{}: {error}", action.title)));
            }
        }
        None => perform(world, panel, action),
    }
}

/// Rename the symbol at `byte` in `panel`'s document to `name`, everywhere.
pub fn rename_symbol(
    world: &mut World,
    panel: Entity,
    byte: usize,
    name: String,
) -> Result<(), String> {
    let mut asks = world.resource_mut::<Asks>();
    let tries = match &asks.last_rename {
        Some((p, b, n, tries)) if *p == panel && *b == byte && *n == name => *tries,
        _ => 0,
    };
    asks.last_rename = Some((panel, byte, name.clone(), tries));
    ask(world, panel, Ask::Rename { byte, name })
}

/// How often, and how far apart, a rename the server couldn't do while its
/// project model was being replaced is asked again.
const RENAME_RETRIES: u32 = 10;
const RENAME_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(3);

/// The server can't rename yet: its project is being re-imported.
fn rename_waits(error: &str) -> bool {
    error.contains("cannot be analyzed in the context of the current session")
        || error.contains("KaSession")
}

/// Ask a refused rename again once it's due.
fn retry_rename(world: &mut World) {
    let due = world
        .resource::<Asks>()
        .rename_retry
        .is_some_and(|at| at <= std::time::Instant::now());
    if !due {
        return;
    }
    let mut asks = world.resource_mut::<Asks>();
    asks.rename_retry = None;
    let Some((panel, byte, name, tries)) = asks.last_rename.clone() else {
        return;
    };
    asks.last_rename = Some((panel, byte, name.clone(), tries + 1));
    if let Err(error) = rename_symbol(world, panel, byte, name) {
        tell(world, Notification::warning(format!("Rename: {error}")));
    }
}

/// Find what implements the symbol at `byte` (IntelliJ's Go to
/// Implementation): one opens, several list as usages do.
pub fn find_implementations_at(world: &mut World, panel: Entity, byte: usize) -> Result<(), String> {
    let name = world
        .get::<DocumentReference>(panel)
        .and_then(|r| {
            let workbench = world.bedtime();
            let handle = workbench.cast_document::<TextBuffer>(r.document()).ok()?;
            let text = workbench.read_document(handle).ok()?;
            symbol_at(text, byte).map(|word| text.range_text(word))
        })
        .unwrap_or_default();
    let mut asks = world.resource_mut::<Asks>();
    asks.references_of = name;
    asks.references_at = None;
    ask(world, panel, Ask::Implementations { byte })
}

/// Find where the symbol at `byte` is used; the answer opens in References.
pub fn find_references_at(world: &mut World, panel: Entity, byte: usize) -> Result<(), String> {
    debug!("find references at byte {byte} in {panel}");
    ask(world, panel, Ask::References { byte })
}

/// Optimize Imports in `panel`'s document: Kotlin's and Java's here
/// (`crate::imports`), other languages' by their server.
pub fn optimize_imports(world: &mut World, panel: Entity) -> Result<(), String> {
    let document = world.get::<DocumentReference>(panel).ok_or("No editor")?.document();
    let file = world.bedtime().document_file(document);
    let java = match file.as_deref().and_then(|f| f.extension()).and_then(|e| e.to_str()) {
        Some("kt" | "kts") => false,
        Some("java") => true,
        _ => return ask(world, panel, Ask::OrganizeImports),
    };
    // Wildcards allowed: the server's own, which folds a package's imports
    // into `.*` as IntelliJ's style does.
    if wildcard_imports(world) {
        return ask(world, panel, Ask::OrganizeImports);
    }
    let workbench = world.bedtime();
    let handle = workbench
        .cast_document::<TextBuffer>(document)
        .map_err(|e| e.to_string())?;
    let text = workbench.read_document(handle).map_err(|e| e.to_string())?.to_string();
    let revision = workbench
        .inspect_document(document)
        .map_err(|e| e.to_string())?
        .revision;
    let unused = world
        .get::<EditorPanel>(panel)
        .map(|editor| editor.view.unused_ranges(revision))
        .unwrap_or_default();
    match crate::imports::optimize(&text, java, &unused) {
        None => tell(world, Notification::info("Optimize Imports: nothing to change")),
        Some((range, replacement)) => {
            world
                .bedtime_mut()
                .edit_document(
                    handle,
                    revision,
                    BufferEdit::new(range, replacement),
                    EditOptions::new("Optimize Imports"),
                )
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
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
        name: text.range_text(word.clone()),
        from: text.range_text(word),
        focused: false,
    });
    Ok(())
}

fn find_references(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let (panel, text) = editor(world, &invocation)?;
    // From the keyboard: at the caret.
    world.resource_mut::<Asks>().click_anchor = None;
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

/// IntelliJ's Ctrl+click on a constructor: where the class at `class_byte`
/// is constructed.
pub(crate) fn show_constructions_at(
    world: &mut World,
    panel: Entity,
    text: &TextBuffer,
    class_byte: usize,
) -> Result<(), String> {
    world.resource_mut::<Asks>().constructions = true;
    let result = show_usages_at(world, panel, text, class_byte);
    if result.is_err() {
        world.resource_mut::<Asks>().constructions = false;
    }
    result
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
        AskKind::Implementations => "Go to Implementation",
        AskKind::TypeDefinition => "Go to Type Definition",
        AskKind::Format => "Format",
        AskKind::OrganizeImports => "Optimize Imports",
        AskKind::Symbols => "Search Everywhere",
        AskKind::PrepareCalls | AskKind::Calls => "Call Hierarchy",
        AskKind::PrepareTypes | AskKind::Types => "Type Hierarchy",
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
        // Searching as it's typed: a failure is just no symbols.
        Err(_) if kind == AskKind::Symbols => return,
        // Re-importing: asked again shortly, as IntelliJ waits out a sync.
        Err(error)
            if kind == AskKind::Rename
                && rename_waits(&error)
                && world
                    .resource::<Asks>()
                    .last_rename
                    .as_ref()
                    .is_some_and(|(.., tries)| *tries < RENAME_RETRIES) =>
        {
            let first = world.resource::<Asks>().last_rename.as_ref().is_some_and(|(.., t)| *t == 0);
            if first {
                tell(
                    world,
                    Notification::info("Rename: the project is being re-imported; renaming once it can be"),
                );
            }
            world.resource_mut::<Asks>().rename_retry = Some(std::time::Instant::now() + RENAME_RETRY_AFTER);
            return;
        }
        Err(error) => {
            tell(
                world,
                Notification::warning(format!("{}: {error}", label(kind))),
            );
            return;
        }
    };
    match answer {
        Answer::CodeActions(actions) if kind == AskKind::OrganizeImports => {
            match actions.into_iter().find(|action| action.disabled.is_none()) {
                Some(action) => perform(world, panel, action),
                None => tell(world, Notification::info("Optimize Imports: nothing to change")),
            }
        }
        Answer::CodeActions(mut actions) => {
            // The plugins' own for the same place (asked with these), first.
            let local = world
                .resource_mut::<Asks>()
                .local
                .take()
                .filter(|(of, _)| *of == panel)
                .map(|(_, local)| local)
                .unwrap_or_default();
            if actions.is_empty() && local.is_empty() {
                tell(world, Notification::info("Nothing to fix or change here"));
                return;
            }
            rank_actions(&mut actions);
            let mut all: Vec<CodeAction> = local.iter().enumerate().map(|(i, a)| local_entry(i, a)).collect();
            all.extend(actions);
            world.resource_mut::<Asks>().menu = Some(Menu {
                panel,
                actions: all,
                selected: 0,
                local,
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
            Ok(files) if kind == AskKind::Rename => {
                tell(
                    world,
                    Notification::info(match files {
                        0 => "Nothing was renamed".to_owned(),
                        1 => "Renamed in 1 file".to_owned(),
                        n => format!("Renamed in {n} files"),
                    }),
                );
                // A class renamed: offer its variables, as IntelliJ does.
                if let Some((old, new)) = world.resource_mut::<Asks>().renaming.take() {
                    let paths = edit.files.iter().map(|file| file.uri.path()).collect();
                    related::offer(world, &old, &new, paths);
                }
            }
            Ok(_) => {}
            Err(error) => tell(
                world,
                Notification::warning(format!("{}: {error}", label(kind))),
            ),
        },
        Answer::References(locations) => show_usages(world, panel, locations),
        Answer::Implementations(locations) if kind == AskKind::TypeDefinition => {
            usages::show_found(world, panel, locations, usages::Found::TypeDefinitions)
        }
        Answer::Implementations(locations) => {
            usages::show_found(world, panel, locations, usages::Found::Implementations)
        }
        Answer::Symbols(symbols)
            if world
                .resource::<Asks>()
                .type_lookup
                .as_ref()
                .is_some_and(|(ticket, _)| *ticket == origin.ticket) =>
        {
            let (_, name) = world.resource_mut::<Asks>().type_lookup.take().unwrap();
            match best_type(&symbols, &name) {
                Some(location) => {
                    let start = location.range.start;
                    world.resource_mut::<Asks>().open.push((
                        None,
                        location.uri.path(),
                        start.line,
                        start.character,
                    ));
                }
                None => tell(world, Notification::info(format!("Go to Type: no declaration of {name} found"))),
            }
        }
        Answer::Symbols(symbols) => crate::everywhere::found_symbols(world, origin.ticket, symbols),
        Answer::Hierarchy(items) => hierarchy::answered(world, panel, kind, items),
        Answer::Done => {}
    }
}

/// Do a chosen code action: resolve it first if the server sent it bare,
/// then apply its edit and run its command.
/// A Cmd/Ctrl-click in `panel` at `at` (below the name clicked): the
/// usages popup it brings opens there, not at the caret (which a click
/// with Cmd/Ctrl doesn't move).
pub(crate) fn remember_click(world: &mut World, panel: Entity, at: egui::Pos2) {
    world.resource_mut::<Asks>().click_anchor = Some((panel, at, std::time::Instant::now()));
}

/// Whether `panel` shows the usages popup.
pub(crate) fn usages_open(world: &World, panel: Entity) -> bool {
    world
        .get_resource::<Asks>()
        .is_some_and(|asks| asks.usages.as_ref().is_some_and(|usages| usages.panel == panel))
}

/// Whether Optimize Imports may fold imports into `.*`.
fn wildcard_imports(world: &World) -> bool {
    world
        .get_resource::<crate::EditorDefaults>()
        .is_some_and(|defaults| defaults.wildcard_imports)
}

/// The server's organize-imports, for a Kotlin or Java file while wildcard
/// imports are off: kotlin-lsp's folds five imports of a package into one
/// `.*` (IntelliJ's default style), which detekt's WildcardImport rejects.
fn replaced_by_ours(world: &World, panel: Entity, action: &CodeAction) -> bool {
    let title = action.title.to_lowercase();
    let organizes = action
        .kind
        .as_deref()
        .is_some_and(|kind| kind.starts_with("source.organizeImports"))
        || title == "optimize imports"
        || title == "organize imports";
    let jvm = world
        .get::<DocumentReference>(panel)
        .and_then(|reference| world.bedtime().document_file(reference.document()))
        .and_then(|file| file.extension().map(|e| e.to_string_lossy().into_owned()))
        .is_some_and(|extension| matches!(extension.as_str(), "kt" | "kts" | "java"));
    organizes && jvm && !wildcard_imports(world)
}

fn perform(world: &mut World, panel: Entity, action: CodeAction) {
    if replaced_by_ours(world, panel, &action) {
        if let Err(error) = optimize_imports(world, panel) {
            tell(world, Notification::warning(format!("{}: {error}", action.title)));
        }
        return;
    }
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
/// Apply a server's edit to the files it names: open documents through
/// their editors' history, others on disk. Returns how many files changed.
pub fn apply_workspace_edit(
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
        .find(|(_, server)| super::protocol::same_file(&server.file, path))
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
pub(crate) fn draw(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    panel: Entity,
    output: &EditorOutput,
) {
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
    draw_usages(ui, world, context, panel, at);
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
            run_chosen(world, panel, menu, index);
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
                    done = Some(enter.then(|| {
                        (rename.byte, rename.name.trim().to_owned(), rename.from.clone())
                    }));
                }
            });
        });
    if let Some(choice) = done {
        asks.rename = None;
        if let Some((byte, name, from)) = choice.filter(|(_, name, _)| !name.is_empty()) {
            world.resource_mut::<Asks>().renaming = Some((from, name.clone()));
            match rename_symbol(world, panel, byte, name.clone()) {
                // Loading: done once it has (as IntelliJ waits out indexing).
                Err(error) if error.contains("is loading") || error.contains("is starting") => {
                    tell(world, Notification::info(format!("Rename: {error}; renaming once it's done")));
                    world.resource_mut::<Asks>().deferred_rename =
                        Some((panel, byte, name, std::time::Instant::now()));
                }
                Err(error) => tell(world, Notification::warning(format!("Rename: {error}"))),
                Ok(()) => {}
            }
        }
    }
}

/// A rename that waited for the server: asked once it can be (a minute at
/// most).
fn deferred_rename(world: &mut World) {
    let Some((panel, byte, name, since)) = world.resource_mut::<Asks>().deferred_rename.take() else {
        return;
    };
    match rename_symbol(world, panel, byte, name.clone()) {
        Ok(()) => {}
        Err(error) if since.elapsed().as_secs() < 60 && (error.contains("is loading") || error.contains("is starting")) => {
            world.resource_mut::<Asks>().deferred_rename = Some((panel, byte, name, since));
        }
        Err(error) => tell(world, Notification::warning(format!("Rename: {error}"))),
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
