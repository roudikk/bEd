//! Suggestions in the editor. While an editor has the keyboard (one caret,
//! nothing selected, no completion menu), Copilot's asked what comes next
//! after a pause in typing (`suggest::Debounce`), and its answer is shown
//! as the editor's inline hint: grey text at the caret.
//!
//! The editor handles the keys and the typing-through itself, and says
//! what became of the hint (`InlineHintEvent`); the server's told what it
//! needs: `didShowCompletion` when one shows, the item's command when it's
//! accepted whole, `didPartialAcceptCompletion` for a word. Alt+] and
//! Alt+[ go through the alternatives answered, asking for more (an invoked
//! request) the first time there's only one.
use crate::{
    Asked, Copilot, CopilotSettings, documents,
    protocol::{self, InlineItem},
    rpc::RpcError,
    suggest::{self, Shown, Spot},
};
use bedtime_code::{
    editor::{EditorPanel, Indentation, InlineHint, InlineHintEvent},
    lsp::Encoding,
};
use bevy::prelude::*;
use serde_json::Value;
use std::time::{Duration, Instant};

/// Take what editors say became of hints, note the editor last focused,
/// and take hints away while Copilot can't suggest.
pub fn follow_editors(world: &mut World) {
    if let Some((panel, _)) = documents::focused_editor(world) {
        world.resource_mut::<Copilot>().last_editor = Some(panel);
    }
    let panels: Vec<Entity> = world
        .query_filtered::<Entity, With<EditorPanel>>()
        .iter(world)
        .collect();
    let ready = world.resource::<Copilot>().ready() && world.resource::<CopilotSettings>().enabled;
    for panel in panels {
        // Looked at before changing (a changed panel is saved again).
        let untouched = world.get::<EditorPanel>(panel).is_none_or(|editor| {
            !editor.view.has_inline_events() && (ready || editor.view.inline_hint.is_none())
        });
        if untouched {
            continue;
        }
        let events = {
            let Some(mut editor) = world.get_mut::<EditorPanel>(panel) else {
                continue;
            };
            if !ready && editor.view.inline_hint.is_some() {
                editor.view.inline_hint = None;
            }
            editor.view.take_inline_events()
        };
        for event in events {
            handled(world, panel, event);
        }
    }
    if !ready {
        world.resource_mut::<Copilot>().shown = None;
    }
}

/// Where a suggestion could go in the focused editor now, if anywhere: the
/// panel and the spot. Nowhere while it shows one already (typed through,
/// say), or where one was just dismissed.
fn current_spot(world: &World) -> Option<(Entity, Spot)> {
    let (panel, document) = documents::focused_editor(world)?;
    let copilot = world.resource::<Copilot>();
    let settings = world.resource::<CopilotSettings>();
    let synced = copilot.documents.get(&document)?;
    let view = &world.get::<EditorPanel>(panel)?.view;
    if !settings.suggests_in(synced.language)
        || !view.has_keyboard()
        || view.caret_count() != 1
        || !view.selection().range().is_empty()
        || view.is_composing()
        || view.assisting()
        || view.settings.read_only
    {
        return None;
    }
    let spot = Spot {
        document,
        revision: synced.revision,
        caret: view.selection().head(),
    };
    let revision = documents::text(world, document)?.1;
    if revision != synced.revision {
        // Not sent yet: next frame.
        return None;
    }
    if let Some(hint) = &view.inline_hint
        && hint.revision == spot.revision
        && hint.at == spot.caret
    {
        return None;
    }
    if copilot.dismissed == Some(spot) {
        return None;
    }
    Some((panel, spot))
}

/// Ask after a pause, withdrawing what's superseded.
pub fn suggest(world: &mut World) {
    let now = Instant::now();
    let ready = world.resource::<Copilot>().ready();
    let current = if ready { current_spot(world) } else { None };
    // A hint the caret has left (or the text, other than by typing it)
    // goes.
    if let Some((panel, document)) = documents::focused_editor(world) {
        let revision = documents::text(world, document).map(|(_, revision)| revision);
        let stale = world.get::<EditorPanel>(panel).is_some_and(|editor| {
            let selection = editor.view.selection();
            editor.view.inline_hint.as_ref().is_some_and(|hint| {
                hint.at != selection.head()
                    || !selection.range().is_empty()
                    || revision.is_some_and(|revision| revision != hint.revision)
            })
        });
        if stale {
            if let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
                editor.view.inline_hint = None;
            }
            world.resource_mut::<Copilot>().shown = None;
        }
    }
    let spot = current.map(|(_, spot)| spot);
    let (due, wait) = {
        let mut copilot = world.resource_mut::<Copilot>();
        if let Some(withdrawn) = copilot.debounce.at(spot, now) {
            copilot.cancel(withdrawn);
        }
        // Moved on from where one was dismissed.
        if spot.is_some() && copilot.dismissed.is_some() && copilot.dismissed != spot {
            copilot.dismissed = None;
        }
        let due = copilot.debounce.due(now);
        (due, copilot.debounce.wait(now))
    };
    if let Some(spot) = due {
        ask(world, spot, false);
    } else if let Some(wait) = wait {
        // Once for each pause, not every frame of it.
        let at = now + wait;
        let scheduled = world.resource::<Copilot>().wake_at;
        let apart = |a: Instant, b: Instant| a.max(b) - a.min(b);
        if scheduled.is_none_or(|scheduled| scheduled < now || apart(scheduled, at) > Duration::from_millis(5)) {
            world.resource_mut::<Copilot>().wake_at = Some(at);
            crate::wake_after(world, wait + Duration::from_millis(2));
        }
    }
}

/// Ask for suggestions at `spot`: automatically, or `invoked` (for
/// alternatives).
fn ask(world: &mut World, spot: Spot, invoked: bool) {
    let Some((text, revision)) = documents::text(world, spot.document) else {
        return;
    };
    if revision != spot.revision {
        return;
    }
    let Ok(position) = Encoding::Utf16.position(&text, spot.caret) else {
        return;
    };
    let indentation = world
        .query::<(&EditorPanel, &bedtime_workbench::DocumentReference)>()
        .iter(world)
        .find(|(_, reference)| reference.document().entity() == spot.document)
        .map(|(editor, _)| editor.view.settings.indentation)
        .unwrap_or_default();
    let (tab_size, insert_spaces) = match indentation {
        Indentation::Tabs => (4, false),
        Indentation::TwoSpaces => (2, true),
        Indentation::FourSpaces => (4, true),
        Indentation::EightSpaces => (8, true),
    };
    let mut copilot = world.resource_mut::<Copilot>();
    let Some(synced) = copilot.documents.get(&spot.document).cloned() else {
        return;
    };
    let params = protocol::inline_completion(&synced.uri, synced.version, position, invoked, tab_size, insert_spaces);
    if let Some(id) = copilot.request(
        "textDocument/inlineCompletion",
        params,
        Asked::Inline { cycling: invoked },
    ) && !invoked
    {
        copilot.debounce.asked(id, spot);
    }
}

/// Suggestions came for request `id`.
pub fn answered(world: &mut World, id: u64, cycling: bool, result: Result<Value, RpcError>) {
    let items: Vec<InlineItem> = result
        .as_ref()
        .map(protocol::inline_items)
        .unwrap_or_default();
    if cycling {
        let Some(shown) = world.resource::<Copilot>().shown.clone() else {
            return;
        };
        let Some((text, revision)) = documents::text(world, shown.spot.document) else {
            return;
        };
        if revision != shown.spot.revision {
            return;
        }
        let mut shown = shown;
        shown.extend(items, &text);
        if shown.items.len() > 1 {
            shown.cycle(shown.forward);
        }
        show(world, shown);
        return;
    }
    let Some(spot) = world.resource_mut::<Copilot>().debounce.answered(id) else {
        return;
    };
    let Some((text, revision)) = documents::text(world, spot.document) else {
        return;
    };
    // Not where one was just dismissed (an answer still on its way then).
    if revision != spot.revision || world.resource::<Copilot>().dismissed == Some(spot) {
        return;
    }
    let tag = {
        let mut copilot = world.resource_mut::<Copilot>();
        copilot.next_tag += 1;
        copilot.next_tag
    };
    if let Some(shown) = Shown::new(spot, items, &text, tag) {
        show(world, shown);
    }
}

/// Show `shown`'s current item in the focused editor, if it's still where
/// it's for, and tell the server.
fn show(world: &mut World, shown: Shown) {
    let Some((panel, document)) = documents::focused_editor(world) else {
        return;
    };
    if document != shown.spot.document {
        return;
    }
    let (item, ghost, replaces) = shown.current().clone();
    {
        let Some(mut editor) = world.get_mut::<EditorPanel>(panel) else {
            return;
        };
        if editor.view.selection().head() != shown.spot.caret {
            return;
        }
        editor.view.inline_hint = Some(InlineHint {
            revision: shown.spot.revision,
            at: shown.spot.caret,
            text: ghost,
            replaces,
            tag: shown.tag,
        });
    }
    let mut copilot = world.resource_mut::<Copilot>();
    copilot.notify("textDocument/didShowCompletion", protocol::did_show(&item));
    copilot.shown = Some(shown);
    bedtime_ui::repaint_now(world);
}

/// What an editor said became of a hint.
fn handled(world: &mut World, panel: Entity, event: InlineHintEvent) {
    let tag = match &event {
        InlineHintEvent::Accepted { tag, .. }
        | InlineHintEvent::Dismissed { tag }
        | InlineHintEvent::Cycle { tag, .. } => *tag,
    };
    // Dismissed (Escape): none is asked for here again until the caret or
    // the text moves on, whichever suggestion it was. Kept only for the one
    // shown last, a dismissal of an older one (its answer replaced) was
    // lost, and a suggestion came back after the pause.
    if matches!(event, InlineHintEvent::Dismissed { .. }) {
        let caret = world.get::<EditorPanel>(panel).map(|editor| editor.view.selection().head());
        let document = documents::focused_editor(world)
            .filter(|(focused, _)| *focused == panel)
            .map(|(_, document)| document)
            .or_else(|| world.resource::<Copilot>().shown.as_ref().map(|shown| shown.spot.document));
        let revision = document.and_then(|document| documents::text(world, document).map(|(_, revision)| revision));
        let mut copilot = world.resource_mut::<Copilot>();
        copilot.shown = None;
        if let (Some(document), Some(caret), Some(revision)) = (document, caret, revision) {
            copilot.dismissed = Some(Spot { document, revision, caret });
        }
        // What was in flight for here goes too.
        if let Some(withdrawn) = copilot.debounce.at(None, std::time::Instant::now()) {
            copilot.cancel(withdrawn);
        }
        return;
    }
    let Some(mut shown) = world.resource::<Copilot>().shown.clone().filter(|shown| shown.tag == tag) else {
        return;
    };
    match event {
        InlineHintEvent::Accepted { text, whole: true, .. } => {
            let (item, ghost, _) = shown.current().clone();
            let mut copilot = world.resource_mut::<Copilot>();
            if shown.accepted > 0 {
                let length = suggest::accepted_length(&item, &ghost, shown.accepted + text.len());
                copilot.notify(
                    "textDocument/didPartialAcceptCompletion",
                    protocol::did_partial_accept(&item, length),
                );
            }
            if let Some(command) = &item.command {
                copilot.request("workspace/executeCommand", protocol::execute(command), Asked::Accepted);
            }
            copilot.shown = None;
        }
        InlineHintEvent::Accepted { text, whole: false, .. } => {
            shown.accepted += text.len();
            let (item, ghost, _) = shown.current().clone();
            let length = suggest::accepted_length(&item, &ghost, shown.accepted);
            let mut copilot = world.resource_mut::<Copilot>();
            copilot.notify(
                "textDocument/didPartialAcceptCompletion",
                protocol::did_partial_accept(&item, length),
            );
            copilot.shown = Some(shown);
        }
        // Taken above, whichever suggestion it was.
        InlineHintEvent::Dismissed { .. } => {}
        InlineHintEvent::Cycle { forward, .. } => {
            // Only where it was asked: typed into, its alternatives no
            // longer fit.
            let unmoved = world
                .get::<EditorPanel>(panel)
                .and_then(|editor| editor.view.inline_hint.as_ref())
                .is_some_and(|hint| hint.at == shown.spot.caret && hint.revision == shown.spot.revision);
            if !unmoved {
                return;
            }
            if shown.items.len() > 1 {
                shown.cycle(forward);
                show(world, shown);
            } else if !shown.cycled {
                shown.cycled = true;
                shown.forward = forward;
                let spot = shown.spot;
                world.resource_mut::<Copilot>().shown = Some(shown);
                ask(world, spot, true);
            }
        }
    }
}
