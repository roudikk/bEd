//! Keeping the server told about the files editors show: each opened
//! (`didOpen`) when an editor first shows it, sent whole again when it
//! changes (`didChange`, with a version counting up), closed when no
//! editor shows it, and the one being edited named (`didFocus`). Copilot
//! reads the open files around the one being edited for context.
use crate::{Copilot, protocol};
use bedtime_code::{
    editor::{EditorPanel, TextBuffer},
    lsp::FileUri,
};
use bedtime_workbench::{BedtimeWorldExt as _, DocumentId, DocumentReference, DocumentStatus};
use bevy::prelude::*;
use std::collections::HashMap;

/// Larger files aren't sent (nor suggested in).
const LARGEST: usize = 4 * 1024 * 1024;

/// A document as the server has it.
#[derive(Clone, Debug)]
pub struct Synced {
    pub uri: String,
    /// The LSP language id.
    pub language: &'static str,
    /// The version it was last sent as.
    pub version: i64,
    /// The document's revision at that version.
    pub revision: u64,
}

/// The documents editors show from files: their file and language.
fn shown(world: &mut World) -> HashMap<Entity, (std::path::PathBuf, &'static str)> {
    let documents: Vec<DocumentId> = world
        .query_filtered::<&DocumentReference, With<EditorPanel>>()
        .iter(world)
        .map(DocumentReference::document)
        .collect();
    let mut shown = HashMap::new();
    for document in documents {
        let Some(file) = world.bedtime().document_file(document) else {
            continue;
        };
        let language = bedtime_code::syntax::document_language(world, document, &file.to_string_lossy());
        shown.insert(document.entity(), (file, protocol::language_id(language)));
    }
    shown
}

/// The text of `document` and its revision, once it's loaded.
pub(crate) fn text(world: &World, document: Entity) -> Option<(TextBuffer, u64)> {
    let id = DocumentId(document);
    let workbench = world.bedtime();
    let info = workbench.inspect_document(id).ok()?;
    if info.status != DocumentStatus::Ready {
        return None;
    }
    let handle = workbench.cast_document::<TextBuffer>(id).ok()?;
    let text = workbench.read_document(handle).ok()?.clone();
    Some((text, info.revision))
}

/// Bring the server's documents in line with the editors'.
pub fn sync(world: &mut World) {
    if !world.resource::<Copilot>().initialized {
        return;
    }
    let shown = shown(world);
    let mut updates = Vec::new();
    for (&document, (file, language)) in &shown {
        let Some((text, revision)) = text(world, document) else {
            continue;
        };
        let synced = world.resource::<Copilot>().documents.get(&document).cloned();
        if synced.as_ref().is_some_and(|synced| synced.revision == revision) {
            continue;
        }
        if text.len() > LARGEST {
            continue;
        }
        let Ok(uri) = FileUri::from_path(file) else {
            continue;
        };
        updates.push((document, uri.as_str().to_owned(), *language, text, revision, synced));
    }
    let focused = focused_document(world);
    let mut copilot = world.resource_mut::<Copilot>();
    for (document, uri, language, text, revision, synced) in updates {
        let text = text.to_string();
        let next = match synced {
            Some(synced) if synced.uri == uri && synced.language == language => {
                let version = synced.version + 1;
                copilot.notify("textDocument/didChange", protocol::did_change(&uri, version, &text));
                version
            }
            synced => {
                if let Some(old) = synced {
                    copilot.notify("textDocument/didClose", protocol::did_close(&old.uri));
                }
                copilot.notify("textDocument/didOpen", protocol::did_open(&uri, language, 1, &text));
                1
            }
        };
        copilot.documents.insert(
            document,
            Synced {
                uri,
                language,
                version: next,
                revision,
            },
        );
    }
    let gone: Vec<Entity> = copilot
        .documents
        .keys()
        .filter(|document| !shown.contains_key(document))
        .copied()
        .collect();
    for document in gone {
        if let Some(synced) = copilot.documents.remove(&document) {
            copilot.notify("textDocument/didClose", protocol::did_close(&synced.uri));
        }
    }
    if focused != copilot.focused {
        copilot.focused = focused;
        if let Some(uri) = focused.and_then(|document| copilot.documents.get(&document)).map(|s| s.uri.clone()) {
            copilot.notify("textDocument/didFocus", protocol::did_focus(&uri));
        }
    }
}

/// The focused panel, if it's an editor: the panel and its document.
pub(crate) fn focused_editor(world: &World) -> Option<(Entity, Entity)> {
    let layouts = world.bedtime().layouts();
    let panel = layouts.focused_panel(layouts.active()?)?;
    world.get::<EditorPanel>(panel)?;
    let document = world.get::<DocumentReference>(panel)?.document().entity();
    Some((panel, document))
}

fn focused_document(world: &World) -> Option<Entity> {
    focused_editor(world).map(|(_, document)| document)
}
