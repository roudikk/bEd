//! The completion list as IntelliJ has it: asked for as soon as a word is
//! started, then filtered here as the typing goes on (asked again only when
//! the server says its list wasn't all of it). Enter inserts the chosen item,
//! Tab replaces the rest of the word with it; its edit is made for the text
//! as it is by then, and a command it comes with (kotlin-lsp's way of
//! inserting) runs once the edit's in.
use super::Assist;
use crate::editor::{CompletionEdit, EditorOutput, EditorPanel, TextEdit};
use crate::lsp::{
    CompletionEntry, Completions, LanguageQuery, QueryKind, RequestOrigin, ServerActivity,
    cancel_query, choice, completion_context, request_query,
};
use bedtime_document::TextBuffer;
use bedtime_ui::egui;
use bedtime_workbench::{BedtimeWorldExt, Notification};
use bevy::prelude::*;
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

/// How long an accepted item waits for its resolved details (an import it
/// adds) before it's inserted as it is.
const ACCEPT_PATIENCE: f64 = 1.5;
/// How long an item chosen from a remembered list waits for the server's.
const REMEMBERED_PATIENCE: f64 = 6.0;
/// How long an inserted item waits for its edit to be in before its command
/// (or its parameters) follows.
const AFTER_ACCEPT_PATIENCE: f64 = 3.0;
/// How long a request may take before it's asked again for the word as it
/// is by then. A server can take far longer for one letter than for a
/// word (kotlin-lsp answers `r` in 5 to 8 seconds, `remember` in under one),
/// but most lists take it about a second: asking again sooner cancels
/// every request while typing goes on, and no list ever comes. Meanwhile
/// the list that's coming is filtered by what's typed since, as IntelliJ's.
const REASK_AFTER: f64 = 2.5;

pub(super) struct CompletionSession {
    /// Where the word being completed starts: the list is filtered by the
    /// text from here to the caret.
    anchor: usize,
    /// Asked for (Ctrl+Space) or after a trigger character (`.`): shown
    /// before any of the word is typed.
    open_empty: bool,
    supports_resolve: bool,
    /// The request on its way, and the word as it was when asked, and when.
    pending: Option<RequestOrigin>,
    asked: String,
    asked_at: f64,
    /// The trigger character it was opened with, asked with again until a
    /// list comes.
    trigger: Option<String>,
    pub(super) list: Option<Completions>,
    /// The items shown, best first: indexes into `list`'s items.
    pub(super) shown: Vec<usize>,
    /// The word `shown` was filtered by.
    filtered: Option<String>,
    /// The item selected (its index in `list`), kept selected as the list
    /// is filtered; across a new list, the item it was (`keep`).
    selected: Option<usize>,
    keep: Option<CompletionEntry>,
    /// A resolve on its way: for the item at this index, or for `accepting`.
    resolving: Option<(RequestOrigin, Option<usize>)>,
    resolved: HashSet<usize>,
    accepting: Option<Accepting>,
    /// What's being completed, for `Memory`: the receiver before the `.`.
    remember_as: Option<String>,
    /// `list` is a remembered one, shown while the server's comes: an item
    /// chosen from it waits for that.
    remembered: bool,
    /// Its word is an anchored completion's (`AnchoredCompletions`): any
    /// characters but a value's delimiters.
    loose: bool,
    /// `anchored_changed()`'s count when it was last asked.
    epoch: u64,
}

/// What an anchored completion's list needs between frames: where the caret
/// was when last typed at, and the last `anchored_changed()` seen.
#[derive(Default)]
pub(super) struct AnchoredState {
    typed_at: Option<usize>,
    epoch: u64,
}

/// The lists a server gave after a receiver (`listState.`), at most
/// `MEMORY_LISTS` of them: the next completion of the same receiver shows
/// its last list at once (filtered as typed), as IntelliJ's appears to,
/// while the server works out the new one (kotlin-lsp takes over a second
/// after every edit) — which replaces it when it comes.
#[derive(Default)]
pub(super) struct Memory {
    lists: std::collections::HashMap<String, Vec<CompletionEntry>>,
    order: std::collections::VecDeque<String>,
}

const MEMORY_LISTS: usize = 256;

impl Memory {
    fn remember(&mut self, key: &str, items: &[CompletionEntry]) {
        if items.is_empty() {
            return;
        }
        if self.lists.insert(key.to_owned(), items.to_vec()).is_none() {
            self.order.push_back(key.to_owned());
            while self.order.len() > MEMORY_LISTS {
                if let Some(old) = self.order.pop_front() {
                    self.lists.remove(&old);
                }
            }
        }
    }
}

/// The receiver a completion at `anchor` is for: the chain before its `.`
/// (`state.links.`), or `None` when there's no `.` (a name on its own,
/// whose list depends on where it's typed).
fn receiver(text: &TextBuffer, anchor: usize) -> Option<String> {
    let line = text.line_start(text.line_of(anchor));
    let before = text.range_text(line..anchor);
    let chain: Vec<char> = before
        .chars()
        .rev()
        .take_while(|c| is_word(*c) || matches!(c, '.' | '?' | '!' | ':'))
        .collect();
    let chain: String = chain.into_iter().rev().collect();
    let receiver = chain.trim_start_matches(['.', ':']);
    (receiver.ends_with('.') || receiver.ends_with("::"))
        .then(|| receiver.to_owned())
        .filter(|r| r.trim_end_matches(['.', ':', '?', '!']).chars().any(is_word))
}

/// An item chosen, waiting for a newer list (the server's own may know
/// only its latest) or for its details (auto-imports, say).
struct Accepting {
    entry: CompletionEntry,
    /// Where its list was asked, in `entry.raw.source`.
    byte: usize,
    replaces: bool,
    resolved: bool,
    since: f64,
}

/// Something to do once the accepted edit's in.
pub(super) struct AfterAccept {
    /// The text's revision when it was accepted.
    revision: u64,
    /// Its edit changed nothing (kotlin-lsp's are empty): its command runs
    /// at once.
    unchanged: bool,
    since: f64,
    command: Option<Value>,
    /// A call was completed: show its parameters.
    pub(super) parameters: bool,
    /// Its edit isn't in yet: once it is, a caret left on an empty block's
    /// `{` (`init {`, inserted by a command that can't place the caret) goes
    /// into the block (`into_block`).
    block: bool,
}

impl AfterAccept {
    /// Whether the text has changed since: the edit, or the command's.
    pub(super) fn edited(&self, revision: u64) -> bool {
        revision != self.revision
    }
}

impl CompletionSession {
    /// The word typed so far, while the caret's still in it.
    fn word(&self, text: &TextBuffer, caret: usize) -> Option<String> {
        if caret < self.anchor || caret - self.anchor > 256 || caret > text.len() {
            return None;
        }
        let word = text.range_text(self.anchor..caret);
        let fits = if self.loose { word.chars().all(is_loose) } else { word.chars().all(is_word) };
        (fits && (self.open_empty || !word.is_empty())).then_some(word)
    }
}

pub(super) fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A character of an anchored completion's word: a crate's name (`-`), a
/// version (`^1.0`): anything but whitespace and a value's delimiters.
fn is_loose(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '"' | '\'' | ',' | '[' | ']' | '{' | '}' | '=' | '#')
}

/// Where the word ending at `byte` starts.
fn word_start(text: &TextBuffer, byte: usize) -> usize {
    let line = text.line_start(text.line_of(byte));
    let before = text.range_text(line..byte);
    let length: usize = before
        .chars()
        .rev()
        .take_while(|c| is_word(*c))
        .map(char::len_utf8)
        .sum();
    byte - length
}

/// The text of `panel`'s document as it is now.
pub(super) fn current_text(world: &World, panel: Entity) -> Option<TextBuffer> {
    let document = world
        .get::<bedtime_workbench::DocumentReference>(panel)?
        .document();
    let workbench = world.bedtime();
    workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle).cloned())
        .ok()
}

/// Close the list, and forget what was asked for it.
pub(super) fn clear(world: &mut World, panel: Entity, state: &mut Assist) {
    if state.completion.take().is_none() {
        return;
    }
    cancel_query(world, panel, QueryKind::Completion);
    cancel_query(world, panel, QueryKind::Resolve);
    if let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
        editor.view.clear_completions();
    }
}

/// A list arrived for the session.
pub(super) fn listed(state: &mut Assist, origin: RequestOrigin, list: Completions) {
    let Assist { completion, memory, .. } = state;
    let Some(session) = completion else {
        return;
    };
    if session.pending != Some(origin) {
        return;
    }
    session.pending = None;
    // Asked before anything of the word was typed: the receiver's whole
    // list, worth remembering.
    if let Some(key) = &session.remember_as
        && session.asked.is_empty()
    {
        memory.remember(key, &list.items);
    }
    session.remembered = false;
    // The chosen item, as this list has it: the server may only know its
    // latest list's items.
    if let Some(accepting) = &mut session.accepting
        && let Some(entry) = list
            .items
            .iter()
            .find(|entry| same_item(entry, &accepting.entry))
    {
        accepting.entry = entry.clone();
        accepting.byte = list.byte;
        accepting.resolved = !session.supports_resolve;
    }
    session.keep = session
        .selected
        .take()
        .and_then(|index| session.list.as_ref()?.items.get(index).cloned());
    session.list = Some(list);
    session.filtered = None;
    session.resolved.clear();
    session.resolving = None;
}

/// How long a server has to answer before the file's own names show.
const WORDS_AFTER: f64 = 0.12;

/// The names in `text` that `word` (at `anchor..caret`) could be, as entries
/// of bEd's own: the nearest first, at most a hundred.
fn file_words(text: &TextBuffer, anchor: usize, caret: usize, word: &str) -> Vec<CompletionEntry> {
    let source = text.to_string();
    let mut seen = HashSet::new();
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut start = None;
    for (index, c) in source.char_indices().chain(std::iter::once((source.len(), ' '))) {
        if is_word(c) {
            start.get_or_insert(index);
        } else if let Some(from) = start.take() {
            let name = &source[from..index];
            if from != anchor
                && name.len() > word.len()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && rank(word, name).is_some()
                && seen.insert(name.to_owned())
            {
                found.push((from.abs_diff(caret), name.to_owned()));
            }
        }
    }
    found.sort();
    found
        .into_iter()
        .take(100)
        .map(|(_, name)| CompletionEntry {
            label: name.clone(),
            kind: 1,
            detail: String::new(),
            documentation: Default::default(),
            filter: name.clone(),
            sort: String::new(),
            edit: CompletionEdit {
                primary: TextEdit {
                    range: anchor..caret,
                    replacement: name,
                },
                additional: Vec::new(),
                snippet: false,
            },
            replace_end: caret,
            command: None,
            raw: crate::lsp::CompletionData {
                value: std::sync::Arc::new(Value::Null),
                bytes: 0,
                source: text.clone(),
            },
        })
        .collect()
}

/// A completion of bEd's own, not the server's: `label` (with `detail`)
/// replaces `range` (bytes, in the text as asked) with `insert`.
#[derive(Clone, Debug)]
pub struct LocalCompletion {
    pub label: String,
    pub detail: String,
    pub description: String,
    /// LSP's `CompletionItemKind`.
    pub kind: u64,
    pub insert: String,
    pub range: std::ops::Range<usize>,
    /// `insert` is a snippet (`$0`, `${1:name}`).
    pub snippet: bool,
}

/// Completions of bEd's own for files a language server doesn't complete
/// well (a Gradle script's catalog accessors): each provider is given the
/// file, its text as asked and where.
#[derive(Resource, Default)]
pub struct LocalCompletions(
    pub Vec<fn(&std::path::Path, &TextBuffer, usize) -> Vec<LocalCompletion>>,
);

/// Completions of bEd's own whose word isn't the word before the caret but
/// their `range` (a version in a string, `"1.0.2`; a crate's name, `serde-j`):
/// the list opens on any character typed there (a quote, a digit), stays
/// open while the range's characters are typed, and is filtered by them.
/// A provider that finds more later (from the network) says so with
/// [`anchored_changed`], and the list is asked again.
#[derive(Resource, Default)]
pub struct AnchoredCompletions(
    pub Vec<fn(&std::path::Path, &TextBuffer, usize) -> Vec<LocalCompletion>>,
);

static ANCHORED_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// An anchored provider has more to offer than when it was last asked: an
/// open list is asked again (and one that closed for want of items, where
/// it was typed, opens).
pub fn anchored_changed() {
    ANCHORED_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn anchored_epoch() -> u64 {
    ANCHORED_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

/// Where an anchored completion's word at `caret` starts, if any provider
/// has completions there.
fn anchored_start(world: &World, panel: Entity, text: &TextBuffer, caret: usize) -> Option<usize> {
    let providers = world.get_resource::<AnchoredCompletions>()?;
    let file = world
        .get::<bedtime_workbench::DocumentReference>(panel)
        .and_then(|reference| world.bedtime().document_file(reference.document()))?;
    providers
        .0
        .iter()
        .flat_map(|provider| provider(&file, text, caret))
        .map(|completion| completion.range.start)
        .min()
}

/// The local completions for `list`'s file, as server entries.
pub(super) fn local(world: &World, panel: Entity, list: &Completions) -> Vec<CompletionEntry> {
    let Some(file) = world
        .get::<bedtime_workbench::DocumentReference>(panel)
        .and_then(|reference| world.bedtime().document_file(reference.document()))
    else {
        return Vec::new();
    };
    let plain = world.get_resource::<LocalCompletions>().map(|p| p.0.clone()).unwrap_or_default();
    let anchored = world.get_resource::<AnchoredCompletions>().map(|p| p.0.clone()).unwrap_or_default();
    plain
        .iter()
        .chain(&anchored)
        .flat_map(|provider| provider(&file, &list.source, list.byte))
        .map(|completion| {
            // Shown at the right (without a server's label details).
            let description = match completion.detail.is_empty() {
                true => completion.description.clone(),
                false => format!("{}  {}", completion.detail, completion.description),
            };
            CompletionEntry {
                filter: completion.label.clone(),
                sort: String::new(),
                label: completion.label,
                kind: completion.kind,
                detail: description,
                documentation: Default::default(),
                replace_end: completion.range.end,
                edit: crate::editor::CompletionEdit {
                    primary: crate::editor::TextEdit {
                        range: completion.range,
                        replacement: completion.insert,
                    },
                    additional: Vec::new(),
                    snippet: completion.snippet,
                },
                command: None,
                raw: crate::lsp::CompletionData {
                    // Null: nothing to resolve with a server.
                    value: std::sync::Arc::new(serde_json::Value::Null),
                    bytes: 0,
                    source: list.source.clone(),
                },
            }
        })
        .collect()
}

/// A resolve arrived: the item's details, or (`None`) no more of them.
pub(super) fn resolved(state: &mut Assist, origin: RequestOrigin, entry: Option<CompletionEntry>) {
    let Some(session) = &mut state.completion else {
        return;
    };
    let Some((asked, index)) = session.resolving else {
        return;
    };
    if asked != origin {
        return;
    }
    session.resolving = None;
    match index {
        Some(index) => {
            if let Some(entry) = entry
                && let Some(item) = session.list.as_mut().and_then(|l| l.items.get_mut(index))
            {
                *item = entry;
            }
            session.resolved.insert(index);
        }
        None => {
            if let Some(accepting) = &mut session.accepting {
                if let Some(entry) = entry {
                    accepting.entry = entry;
                }
                accepting.resolved = true;
            }
        }
    }
}

/// The request for the session failed.
pub(super) fn failed(state: &mut Assist, origin: RequestOrigin, kind: QueryKind) {
    let Some(session) = &mut state.completion else {
        return;
    };
    match kind {
        QueryKind::Completion if session.pending == Some(origin) => session.pending = None,
        QueryKind::Resolve if session.resolving.is_some_and(|(asked, _)| asked == origin) => {
            if let Some((_, None)) = session.resolving
                && let Some(accepting) = &mut session.accepting
            {
                // Inserted as it is.
                accepting.resolved = true;
            }
            session.resolving = None;
        }
        _ => {}
    }
}

fn same_item(a: &CompletionEntry, b: &CompletionEntry) -> bool {
    // One of the file's own names (shown while the server took its time)
    // is the server's entry of that name: what it inserts is the server's.
    if a.kind == 1 && a.raw.value.is_null() || b.kind == 1 && b.raw.value.is_null() {
        return a.label == b.label;
    }
    a.label == b.label
        && a.kind == b.kind
        && a.raw.value["labelDetails"] == b.raw.value["labelDetails"]
}

/// Keep `panel`'s list current: start it as a word's typed, follow the
/// typing, insert what's chosen.
#[allow(clippy::too_many_arguments)]
pub(super) fn update(
    ui: &egui::Ui,
    world: &mut World,
    panel: Entity,
    output: &EditorOutput,
    state: &mut Assist,
    activity: Option<&ServerActivity>,
    live: bool,
    now: f64,
) {
    let caret = output.selection.head();
    let collapsed = output.selection.range().is_empty();
    let text = current_text(world, panel);
    run_after_accept(world, panel, output, state, now);
    // Still about the word at the caret?
    if let Some(session) = &state.completion {
        let alive = live
            && collapsed
            && !output.completion_dismissed
            && text
                .as_ref()
                .is_some_and(|text| session.word(text, caret).is_some());
        if !alive {
            clear(world, panel, state);
        }
    }
    let Some(text) = text else {
        return;
    };
    // An anchored completion's list (a version in a string): opened by
    // anything typed where a provider has items, or, where it was typed,
    // once a provider has found more (crates.io answered).
    let epoch = anchored_epoch();
    if output.typed.is_some() {
        state.anchored.typed_at = Some(caret);
    }
    let reopen = epoch != state.anchored.epoch
        && state.completion.is_none()
        && state.anchored.typed_at == Some(caret);
    state.anchored.epoch = epoch;
    let anchored = (live
        && collapsed
        && state.completion.is_none()
        && (output.typed.is_some() || output.completion_requested || reopen))
        .then(|| anchored_start(world, panel, &text, caret))
        .flatten();
    // Without a server that completes (none, or one still starting), bEd's
    // own entries alone: only where there are some.
    let activity = activity.filter(|a| a.supports_completion);
    if activity.is_none()
        && anchored.is_none()
        && state.completion.is_none()
        && (output.typed.is_none() && !output.completion_requested
            || local(
            world,
            panel,
            &Completions {
                incomplete: true,
                byte: caret,
                source: text.clone(),
                items: Vec::new(),
            },
        )
        .is_empty())
    {
        return;
    }
    if !live || !collapsed {
        return;
    }
    // Start a list: a word's begun, a trigger (`.`) typed, or Ctrl+Space.
    let typed = output.typed.as_deref();
    let dot = [".".to_owned()];
    let triggers = activity.map_or(&dot[..], |activity| &activity.completion_triggers[..]);
    let trigger = typed.and_then(|typed| triggers.iter().find(|t| typed.ends_with(t.as_str())));
    let typed_word = typed.is_some_and(|t| !t.is_empty() && t.chars().all(is_word));
    let requested = output.completion_requested;
    // Power Save Mode: only when asked.
    let saving = world
        .get_resource::<bedtime_workbench::PowerSaveMode>()
        .is_some_and(|mode| mode.0);
    if requested
        || anchored.is_some()
        || (!saving && state.completion.is_none() && (trigger.is_some() || typed_word))
    {
        let anchor = if let Some(start) = anchored {
            start
        } else if trigger.is_some() && !requested {
            caret
        } else {
            word_start(&text, caret)
        };
        // A number isn't a name to complete (a version is).
        let number = anchored.is_none()
            && text
                .range_text(anchor..caret)
                .starts_with(|c: char| c.is_ascii_digit());
        if requested || !number {
            let session = state.completion.get_or_insert_with(|| CompletionSession {
                anchor,
                open_empty: false,
                supports_resolve: activity.is_some_and(|a| a.supports_completion_resolve),
                pending: None,
                asked: String::new(),
                asked_at: now,
                trigger: trigger.filter(|_| !requested).cloned(),
                list: None,
                shown: Vec::new(),
                filtered: None,
                selected: None,
                keep: None,
                resolving: None,
                resolved: HashSet::new(),
                accepting: None,
                remember_as: None,
                remembered: false,
                loose: anchored.is_some(),
                epoch,
            });
            session.open_empty |= requested || trigger.is_some() || anchored.is_some();
            let context = completion_context(trigger.map(String::as_str), false);
            if !ask(world, panel, session, &state.memory, &text, caret, context, requested, now) {
                clear(world, panel, state);
                return;
            }
        }
    }
    let Some(session) = &mut state.completion else {
        return;
    };
    // Its provider found more since: asked again.
    if session.loose && session.epoch != epoch && session.pending.is_none() {
        ask(world, panel, session, &state.memory, &text, caret, completion_context(None, true), false, now);
        session.filtered = None;
    }
    let word = text.range_text(session.anchor..caret);
    // The server's list wasn't all of it: ask again for the word as it is
    // (one request at a time, so typing doesn't starve the answer; the last
    // list is shown, filtered, meanwhile). A request that's taking far
    // longer than most over fewer letters is asked again with them; one for
    // more letters than there are now (deleted since) is asked again at once.
    let incomplete = session.list.as_ref().is_none_or(|list| list.incomplete);
    let waiting = session.pending.is_some();
    let slow = waiting && now - session.asked_at > REASK_AFTER && word.starts_with(&session.asked);
    let gone_back = waiting && !word.starts_with(&session.asked);
    if incomplete && session.asked != word && (!waiting || slow || gone_back) {
        let context = if session.list.is_some() {
            completion_context(None, true)
        } else {
            completion_context(session.trigger.as_deref(), false)
        };
        ask(world, panel, session, &state.memory, &text, caret, context, false, now);
    }
    // The server's taking its time: the file's own names meanwhile, so the
    // list is there at once (the server's replaces them when it comes).
    if session.list.is_none()
        && session.pending.is_some()
        && now - session.asked_at > WORDS_AFTER
        && !word.is_empty()
    {
        // Once per request, found or not: not a scan each frame.
        let items = file_words(&text, session.anchor, caret, &word);
        session.list = Some(Completions {
            incomplete: true,
            byte: caret,
            source: text.clone(),
            items,
        });
        session.filtered = None;
    }
    if session.filtered.as_deref() != Some(word.as_str()) {
        refilter(world, panel, session, &word);
        let nothing = session.shown.is_empty()
            && session.pending.is_none()
            && session.accepting.is_none()
            && session.list.is_some();
        if nothing {
            clear(world, panel, state);
            return;
        }
    }
    let session = state.completion.as_mut().unwrap();
    if let Some(index) = output.completion_accepted
        && let Some(&item) = session.shown.get(index)
        && let Some(list) = &session.list
    {
        session.accepting = Some(Accepting {
            entry: list.items[item].clone(),
            byte: list.byte,
            replaces: output.completion_replaces,
            resolved: !session.supports_resolve || session.resolved.contains(&item),
            since: now,
        });
        session.resolving = None;
        cancel_query(world, panel, QueryKind::Resolve);
    }
    if session.accepting.is_some() {
        accept(world, panel, output, state, &text, now);
    } else if let Some(selected) = world
        .get::<EditorPanel>(panel)
        .and_then(|editor| editor.view.selected_completion())
        && let Some(&item) = session.shown.get(selected)
    {
        session.selected = Some(item);
        // The selected item's details, for its documentation.
        resolve(world, panel, session, Some(item));
    }
    if state
        .completion
        .as_ref()
        .is_some_and(|s| s.pending.is_some() || s.resolving.is_some())
    {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }
}

/// Ask for the list at `caret`. False when the server can't answer now.
#[allow(clippy::too_many_arguments)]
fn ask(
    world: &mut World,
    panel: Entity,
    session: &mut CompletionSession,
    memory: &Memory,
    text: &TextBuffer,
    caret: usize,
    context: Value,
    told: bool,
    now: f64,
) -> bool {
    // bEd's own entries show at once: a server can take seconds (or,
    // importing a build, not answer for its scripts at all).
    let interim = Completions {
        incomplete: true,
        byte: caret,
        source: text.clone(),
        items: Vec::new(),
    };
    let items = local(world, panel, &interim);
    let has_local = !items.is_empty();
    session.epoch = anchored_epoch();
    // An anchored completion's word starts where its items' do.
    if let Some(start) = anchored_start(world, panel, text, caret) {
        session.anchor = start;
        session.loose = true;
    }
    if has_local {
        session.list = Some(Completions { items, ..interim });
        session.filtered = None;
    }
    // The last list for this receiver, at once, until the server's comes.
    if session.remember_as.is_none() {
        session.remember_as = receiver(text, session.anchor);
        if let Some(items) = session
            .remember_as
            .as_ref()
            .and_then(|key| memory.lists.get(key))
            && (session.list.is_none() || has_local)
        {
            session.list = Some(Completions {
                incomplete: true,
                byte: caret,
                source: text.clone(),
                items: items.clone(),
            });
            session.remembered = true;
            session.filtered = None;
        }
    }
    session.asked = text.range_text(session.anchor..caret);
    session.asked_at = now;
    match request_query(
        world,
        panel,
        LanguageQuery::Completion {
            byte: caret,
            context,
        },
    ) {
        Ok(origin) => {
            session.pending = Some(origin);
            true
        }
        // Not asked: bEd's own entries alone, if there are any.
        Err(_) if has_local => true,
        Err(error) => {
            // Asked for (Ctrl+Space): say why not. Asked for you while
            // typing: just don't.
            if told {
                world
                    .bedtime_mut()
                    .notify(Notification::warning(format!("Completions: {error}")));
            }
            false
        }
    }
}

/// Show the items matching `word`, best first, keeping the selected one
/// selected if it's still there.
fn refilter(world: &mut World, panel: Entity, session: &mut CompletionSession, word: &str) {
    session.filtered = Some(word.to_owned());
    let Some(list) = &session.list else {
        return;
    };
    let mut ranked: Vec<(u8, usize)> = list
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| Some((rank(word, &item.filter)?, index)))
        .collect();
    // Stable: within a rank, the server's order (its relevance).
    ranked.sort_by_key(|(rank, _)| *rank);
    let Some(mut editor) = world.get_mut::<EditorPanel>(panel) else {
        return;
    };
    let shown: Vec<usize> = ranked.into_iter().map(|(_, index)| index).collect();
    let keep = match session.keep.take() {
        Some(kept) => shown
            .iter()
            .position(|index| same_item(&list.items[*index], &kept)),
        None => session
            .selected
            .and_then(|selected| shown.iter().position(|index| *index == selected)),
    };
    let choices: Vec<_> = shown.iter().map(|index| choice(&list.items[*index])).collect();
    editor.view.set_completions(choices);
    editor.view.set_completion_word(word);
    if let Some(keep) = keep {
        editor.view.select_completion(keep);
    }
    session.shown = shown;
}

/// How well `word` matches `candidate`, IntelliJ's way (lower is better):
/// a prefix, a prefix in another case, the starts of its humps
/// (`rMI` for `rememberMFInteraction`), or its letters in order. The first
/// letter always has to match.
pub(super) fn rank(word: &str, candidate: &str) -> Option<u8> {
    if word.is_empty() {
        return Some(0);
    }
    if candidate.starts_with(word) {
        return Some(0);
    }
    let lower = |s: &str| s.to_lowercase();
    if lower(candidate).starts_with(&lower(word)) {
        return Some(1);
    }
    let word: Vec<char> = word.chars().collect();
    let candidate: Vec<char> = candidate.chars().collect();
    if !candidate
        .first()
        .is_some_and(|c| c.to_lowercase().eq(word[0].to_lowercase()))
    {
        return None;
    }
    if humps(&word, &candidate, 0, 0) {
        return Some(2);
    }
    let mut letters = candidate.iter();
    word.iter()
        .all(|w| letters.any(|c| c.to_lowercase().eq(w.to_lowercase())))
        .then_some(3)
}

/// Whether `word[w..]` matches `candidate[c..]`: each letter continues the
/// hump being matched, or starts a later one.
fn humps(word: &[char], candidate: &[char], w: usize, c: usize) -> bool {
    if w == word.len() {
        return true;
    }
    let same = |a: char, b: char| a.to_lowercase().eq(b.to_lowercase());
    if c < candidate.len() && same(word[w], candidate[c]) && humps(word, candidate, w + 1, c + 1) {
        return true;
    }
    // A capital after a small letter, or an acronym's last capital (the `I`
    // of `MFInteraction`), or a letter after `_`.
    let starts = |i: usize| {
        let lower_next = candidate.get(i + 1).is_some_and(|c| c.is_lowercase());
        i > 0
            && (candidate[i].is_uppercase() && (!candidate[i - 1].is_uppercase() || lower_next)
                || !is_word(candidate[i - 1]) && is_word(candidate[i])
                || candidate[i - 1] == '_')
    };
    (c + 1..candidate.len())
        .filter(|&i| starts(i) && same(word[w], candidate[i]))
        .any(|i| humps(word, candidate, w + 1, i + 1))
}

/// Ask for an item's details: the selected one's (`index`), or the
/// accepted one's (`None`).
fn resolve(
    world: &mut World,
    panel: Entity,
    session: &mut CompletionSession,
    index: Option<usize>,
) {
    if !session.supports_resolve || session.resolving.is_some() {
        return;
    }
    // bEd's own entries have nothing to resolve.
    let local = |index: Option<usize>| match index {
        Some(index) => session
            .list
            .as_ref()
            .and_then(|list| list.items.get(index))
            .is_some_and(|item| item.raw.value.is_null()),
        None => session
            .accepting
            .as_ref()
            .is_some_and(|accepting| accepting.entry.raw.value.is_null()),
    };
    if local(index) {
        match index {
            Some(index) => {
                session.resolved.insert(index);
            }
            None => {
                if let Some(accepting) = &mut session.accepting {
                    accepting.resolved = true;
                }
            }
        }
        return;
    }
    let (item, byte) = match index {
        Some(index) => {
            if session.resolved.contains(&index) {
                return;
            }
            let Some(list) = &session.list else { return };
            (list.items[index].raw.clone(), list.byte)
        }
        None => {
            let Some(accepting) = &session.accepting else {
                return;
            };
            (accepting.entry.raw.clone(), accepting.byte)
        }
    };
    match request_query(world, panel, LanguageQuery::Resolve { byte, item }) {
        Ok(origin) => session.resolving = Some((origin, index)),
        Err(_) => match index {
            Some(index) => {
                session.resolved.insert(index);
            }
            None => {
                if let Some(accepting) = &mut session.accepting {
                    accepting.resolved = true;
                }
            }
        },
    }
}

/// Insert the accepted item once it's ready: a newer list asked for the
/// word as it is, and the item's details, have come (or taken too long).
fn accept(
    world: &mut World,
    panel: Entity,
    output: &EditorOutput,
    state: &mut Assist,
    text: &TextBuffer,
    now: f64,
) {
    let session = state.completion.as_mut().unwrap();
    let ready = |session: &CompletionSession| session.accepting.as_ref().unwrap().resolved;
    let since = session.accepting.as_ref().unwrap().since;
    // Chosen from a remembered list: what the server inserts comes with its
    // own list, so that's waited for (up to REMEMBERED_PATIENCE).
    if session.remembered && session.pending.is_some() && now - since < REMEMBERED_PATIENCE {
        return;
    }
    let patient = now - since < ACCEPT_PATIENCE;
    // Not waiting for a newer list (kotlin-lsp can take seconds): the entry
    // chosen is the one shown.
    if patient && !ready(session) {
        if session.resolving.is_none() {
            resolve(world, panel, session, None);
        }
        if !ready(session) {
            return;
        }
    }
    let accepting = session.accepting.take().unwrap();
    let caret = output.selection.head();
    let end = accepting.replaces.then_some(accepting.entry.replace_end);
    let edit = rebase(
        &accepting.entry.edit,
        end,
        &accepting.entry.raw.source,
        accepting.byte,
        text,
        caret,
    );
    clear(world, panel, state);
    let edit = edit.map(|edit| {
        typed_since_goes(edit, accepting.entry.command.is_some(), accepting.byte, caret)
    });
    let edit = match edit {
        Ok(edit) => edit,
        Err(error) => {
            world
                .bedtime_mut()
                .notify(Notification::warning(format!("Completion: {error}")));
            return;
        }
    };
    let unchanged = edit.primary.range.is_empty()
        && edit.primary.replacement.is_empty()
        && edit.additional.is_empty();
    if !unchanged && let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
        editor.view.queue_completion(output.revision, edit);
        // Applied when the editor next draws: now, not at the next input.
        bedtime_ui::repaint_now(world);
    }
    // A function, method or constructor: its parameters next.
    let call = matches!(accepting.entry.kind, 2..=4);
    state.after_accept = Some(AfterAccept {
        revision: output.revision,
        unchanged,
        since: now,
        command: accepting.entry.command,
        parameters: call,
        block: true,
    });
    run_after_accept(world, panel, output, state, now);
}

/// Once the accepted edit's in, run its command.
fn run_after_accept(
    world: &mut World,
    panel: Entity,
    output: &EditorOutput,
    state: &mut Assist,
    now: f64,
) {
    let Some(after) = &mut state.after_accept else {
        return;
    };
    if now - after.since > AFTER_ACCEPT_PATIENCE
        || (after.command.is_none() && !after.parameters && !after.block)
    {
        state.after_accept = None;
        return;
    }
    // Its edit (or its command's) is in: the caret into an empty block.
    if after.block && after.command.is_none() && after.edited(output.revision) {
        after.block = false;
        if let Some(text) = current_text(world, panel)
            && let Some(edit) = into_block(&text, output.selection.head())
            && let Some(mut editor) = world.get_mut::<EditorPanel>(panel)
        {
            editor.view.queue_completion(output.revision, edit);
            bedtime_ui::repaint_now(world);
        }
        return;
    }
    if !after.unchanged && !after.edited(output.revision) {
        return;
    }
    if let Some(command) = after.command.take()
        && let Err(error) = crate::lsp::run_command(world, panel, command)
    {
        world
            .bedtime_mut()
            .notify(Notification::warning(format!("Completion: {error}")));
    }
}

/// With the caret just after a `{` that opens an empty block (`init {`,
/// a blank line, `}`), the edit putting it on the block's first line,
/// indented a step past the `{`'s line.
fn into_block(text: &TextBuffer, caret: usize) -> Option<CompletionEdit> {
    if caret == 0 || caret > text.len() || text.byte(caret - 1) != Some(b'{') {
        return None;
    }
    let line = text.line_of(caret);
    if !text.range_text(caret..text.line_range(line).end).trim().is_empty() || line + 2 >= text.line_count() {
        return None;
    }
    let inner = text.line_range(line + 1);
    let closing = text.range_text(text.line_range(line + 2));
    if !text.range_text(inner.clone()).trim().is_empty() || !closing.trim_start().starts_with('}') {
        return None;
    }
    let own = text.range_text(text.line_range(line));
    let indent: String = own.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let step = if indent.starts_with('\t') { "\t" } else { "    " };
    // From the `{` to the blank line's end (keeping the line ending).
    let blank = text.range_text(inner.clone());
    let kept = blank.len() - blank.trim_end_matches(['\r', '\n']).len();
    let end = inner.end - kept;
    let eol = if text.range_text(caret..inner.start).contains("\r\n") { "\r\n" } else { "\n" };
    Some(CompletionEdit {
        primary: TextEdit {
            range: caret..end,
            replacement: format!("{eol}{indent}{step}"),
        },
        additional: Vec::new(),
        snippet: false,
    })
}

/// An item the server inserts itself (kotlin-lsp's: an empty edit and a
/// command) is placed where the list was asked for, replacing the word as it
/// was then: what was typed since (`byte..caret`) goes first, or it's left
/// after the insertion (`firstVisibleItemIndexfirstVis`).
fn typed_since_goes(mut edit: CompletionEdit, by_command: bool, byte: usize, caret: usize) -> CompletionEdit {
    if by_command
        && caret > byte
        && edit.primary.replacement.is_empty()
        && edit.primary.range.is_empty()
        && edit.additional.is_empty()
    {
        edit.primary.range = byte..caret;
    }
    edit
}

/// `edit`, made for `source` when asked at `byte`, moved onto `text` with
/// the caret at `caret`: since then only the word being typed has changed,
/// by `caret - byte` bytes there. `replace_end` (Tab) ends the main edit
/// there instead, in `source`.
pub(super) fn rebase(
    edit: &CompletionEdit,
    replace_end: Option<usize>,
    source: &TextBuffer,
    byte: usize,
    text: &TextBuffer,
    caret: usize,
) -> Result<CompletionEdit, String> {
    let delta = text.len() as isize - source.len() as isize;
    if caret as isize - byte as isize != delta {
        return Err("the text changed elsewhere meanwhile".into());
    }
    // After where it was asked: moved along. Between there and the caret
    // (the word got shorter): gone, so the caret.
    let map = |at: usize| {
        if at >= byte {
            (at as isize + delta) as usize
        } else {
            at.min(caret)
        }
    };
    let moved = |edit: &TextEdit| TextEdit {
        range: map(edit.range.start)..map(edit.range.end),
        replacement: edit.replacement.clone(),
    };
    let mut primary = moved(&edit.primary);
    if let Some(end) = replace_end {
        primary.range.end = map(end).max(primary.range.start);
    }
    Ok(CompletionEdit {
        primary,
        additional: edit.additional.iter().map(moved).collect(),
        snippet: edit.snippet,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caret_left_on_an_empty_blocks_brace_goes_into_it() {
        let source = "class A {\n    init {\n\n    }\n}\n";
        let text = TextBuffer::from(source);
        let caret = source.find("init {").unwrap() + "init {".len();
        let edit = into_block(&text, caret).unwrap();
        let mut changed = text.clone();
        crate::lsp::BufferEdit::new(edit.primary.range.clone(), edit.primary.replacement.as_str()).apply(&mut changed).unwrap();
        assert_eq!(changed.to_string(), "class A {\n    init {\n        \n    }\n}\n");
        assert_eq!(edit.primary.range.start + edit.primary.replacement.len(), source.find("init {").unwrap() + "init {\n        ".len());
        // Not inside a block with text, nor mid-line.
        assert!(into_block(&TextBuffer::from("init {\n    x()\n}\n"), 6).is_none());
        assert!(into_block(&TextBuffer::from("a { b\n\n}\n"), 3).is_none());
    }

    #[test]
    fn a_receiver_is_the_chain_before_its_dot() {
        let text = TextBuffer::from("    val x = state.links.\n    listState.\n    foo\n    a::\n");
        let at = |needle: &str| text.to_string().find(needle).unwrap() + needle.len();
        assert_eq!(receiver(&text, at("state.links.")).as_deref(), Some("state.links."));
        assert_eq!(receiver(&text, at("listState.")).as_deref(), Some("listState."));
        assert_eq!(receiver(&text, at("foo") - 3), None);
        assert_eq!(receiver(&text, at("a::")).as_deref(), Some("a::"));
    }

    #[test]
    fn a_server_inserted_item_replaces_what_was_typed_since_it_was_asked() {
        let empty = |at: usize| CompletionEdit {
            primary: TextEdit {
                range: at..at,
                replacement: String::new(),
            },
            additional: Vec::new(),
            snippet: false,
        };
        // Asked after `listState.` (byte 10), `firstVis` typed since.
        let edit = typed_since_goes(empty(18), true, 10, 18);
        assert_eq!(edit.primary.range, 10..18);
        // Its own edit (not a command's) is left as it is.
        assert_eq!(typed_since_goes(empty(18), false, 10, 18).primary.range, 18..18);
        // Nothing typed since: nothing to take away.
        assert_eq!(typed_since_goes(empty(10), true, 10, 10).primary.range, 10..10);
    }

    #[test]
    fn matching_ranks_prefixes_then_humps_then_letters() {
        assert_eq!(rank("rem", "remember"), Some(0));
        assert_eq!(rank("Rem", "remember"), Some(1));
        assert_eq!(rank("rMI", "rememberMFInteraction"), Some(2));
        assert_eq!(rank("rbss", "rememberBottomSheetState"), Some(2));
        assert_eq!(rank("rmbr", "remember"), Some(3));
        // The first letter has to match.
        assert_eq!(rank("em", "remember"), None);
        assert_eq!(rank("", "anything"), Some(0));
        assert_eq!(rank("set_c", "set_completions"), Some(0));
        assert_eq!(rank("sc", "set_completions"), Some(2));
    }

    fn edit(range: std::ops::Range<usize>, replacement: &str) -> CompletionEdit {
        CompletionEdit {
            primary: TextEdit {
                range,
                replacement: replacement.into(),
            },
            additional: vec![TextEdit {
                range: 0..0,
                replacement: "import a\n".into(),
            }],
            snippet: false,
        }
    }

    #[test]
    fn an_item_from_an_earlier_list_covers_the_word_typed_since() {
        // Asked at `re|`, accepted at `remem|`.
        let source = TextBuffer::from("x re y");
        let text = TextBuffer::from("x remem y");
        let moved = rebase(&edit(2..4, "remember"), None, &source, 4, &text, 7).unwrap();
        assert_eq!(moved.primary.range, 2..7);
        assert_eq!(moved.additional[0].range, 0..0);
        // Tab replaces the rest of the word, wherever it ends now.
        let source = TextBuffer::from("x reber y");
        let text = TextBuffer::from("x remeber y");
        let moved = rebase(&edit(2..4, "remember"), Some(7), &source, 4, &text, 6).unwrap();
        assert_eq!(moved.primary.range, 2..9);
        // Backspaced: what was after the caret is gone.
        let source = TextBuffer::from("x reme y");
        let text = TextBuffer::from("x re y");
        let moved = rebase(&edit(2..6, "remember"), None, &source, 6, &text, 4).unwrap();
        assert_eq!(moved.primary.range, 2..4);
        // Changed elsewhere too: not guessed at.
        let text = TextBuffer::from("xx re y");
        assert!(rebase(&edit(2..6, "remember"), None, &source, 6, &text, 4).is_err());
    }
}
