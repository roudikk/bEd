//! Line breakpoints, kept with the workspace: set and removed from the
//! editor's gutter (or Ctrl+F8 at the caret), edited from a right-click
//! (a condition, enabled or not), and moved with their line as the text
//! around them is edited, as IntelliJ's are.
use crate::session::{BreakpointSet, LineBreakpoint};
use bedtime_code::debugging::{BreakpointRequest, file_key};
use bedtime_document::TextBuffer;
use bedtime_persistence::Persisted;
use bedtime_workbench::{BedtimeWorldExt as _, DocumentId};
use bevy::{ecs::message::MessageCursor, prelude::*};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// A line breakpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breakpoint {
    pub file: PathBuf,
    /// From 0.
    pub line: usize,
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Stop only when this holds; empty for always.
    #[serde(default)]
    pub condition: String,
    /// A logpoint's message: printed instead of stopping; empty for a
    /// breakpoint that stops.
    #[serde(default)]
    pub log: String,
}

fn enabled() -> bool {
    true
}

/// The workspace's breakpoints, and whether they're muted.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize, Persisted)]
#[persisted(key = "breakpoints")]
pub struct Breakpoints {
    #[serde(default)]
    pub list: Vec<Breakpoint>,
    /// Mute Breakpoints: none stops the program.
    #[serde(default)]
    pub muted: bool,
}

impl Breakpoints {
    fn position(&self, file: &Path, line: usize) -> Option<usize> {
        let key = file_key(file);
        self.list
            .iter()
            .position(|b| b.line == line && file_key(&b.file) == key)
    }

    /// Set one on `line` of `file`, or remove the one there.
    pub fn toggle(&mut self, file: &Path, line: usize) {
        match self.position(file, line) {
            Some(index) => {
                self.list.remove(index);
            }
            None => self.list.push(Breakpoint {
                file: bedtime_host::plain_path(file),
                line,
                enabled: true,
                condition: String::new(),
                log: String::new(),
            }),
        }
    }

    pub fn remove(&mut self, file: &Path, line: usize) {
        if let Some(index) = self.position(file, line) {
            self.list.remove(index);
        }
    }

    pub fn edit(&mut self, file: &Path, line: usize, enabled: bool, condition: String, log: String) {
        if let Some(index) = self.position(file, line) {
            let breakpoint = &mut self.list[index];
            breakpoint.enabled = enabled;
            breakpoint.condition = condition;
            breakpoint.log = log;
        }
    }

    /// What a debugger is to stop at: the enabled ones, unless muted, by
    /// file.
    pub fn set(&self) -> BreakpointSet {
        if self.muted {
            return Vec::new();
        }
        let mut by_file: Vec<(PathBuf, Vec<LineBreakpoint>)> = Vec::new();
        for breakpoint in self.list.iter().filter(|b| b.enabled) {
            let file = bedtime_host::plain_path(&breakpoint.file);
            let line = LineBreakpoint {
                line: breakpoint.line,
                condition: Some(breakpoint.condition.trim().to_owned()).filter(|c| !c.is_empty()),
                log: Some(breakpoint.log.trim().to_owned()).filter(|l| !l.is_empty()),
            };
            match by_file.iter_mut().find(|(known, _)| file_key(known) == file_key(&file)) {
                Some((_, lines)) => lines.push(line),
                None => by_file.push((file, vec![line])),
            }
        }
        for (_, lines) in &mut by_file {
            lines.sort_by_key(|line| line.line);
        }
        by_file
    }
}

/// The gutter's requests.
pub(crate) fn requests(world: &mut World, mut cursor: Local<MessageCursor<BreakpointRequest>>) {
    let requests: Vec<BreakpointRequest> = cursor
        .read(world.resource::<Messages<BreakpointRequest>>())
        .cloned()
        .collect();
    if requests.is_empty() {
        return;
    }
    let mut breakpoints = world.resource_mut::<Breakpoints>();
    for request in requests {
        match request {
            BreakpointRequest::Toggle { file, line } => breakpoints.toggle(&file, line),
            BreakpointRequest::Remove { file, line } => breakpoints.remove(&file, line),
            BreakpointRequest::Edit {
                file,
                line,
                enabled,
                condition,
                log,
            } => breakpoints.edit(&file, line, enabled, condition, log),
        }
    }
}

/// Where each open file's breakpoints are in its text: the revision, and
/// each breakpoint's (by index) byte, at its line's first character.
#[derive(Resource, Default)]
pub(crate) struct Anchors {
    files: HashMap<PathBuf, (DocumentId, u64, Vec<(usize, usize)>)>,
    /// The breakpoints they're of.
    of: Vec<Breakpoint>,
}

/// The byte a breakpoint on `line` holds to: its first non-blank character,
/// so a line typed above (or Enter at its start) moves it down, and Enter
/// at its end doesn't.
fn anchor(text: &TextBuffer, line: usize) -> usize {
    let range = text.line_range(line.min(text.line_count().saturating_sub(1)));
    text.leading_whitespace_end(line.min(text.line_count().saturating_sub(1)), range.end)
}

/// The open text document of `file`, however either path is spelled
/// (Windows's verbatim `\\?\C:\…` paths and plain ones are the same file).
pub(crate) fn open_document(
    world: &World,
    file: &Path,
) -> Option<bedtime_workbench::DocumentHandle<TextBuffer>> {
    let workbench = world.bedtime();
    if let Some(handle) = workbench.document_for_file::<TextBuffer>(file) {
        return Some(handle);
    }
    let key = file_key(file);
    workbench
        .document_ids()
        .into_iter()
        .filter(|id| workbench.document_file(*id).is_some_and(|open| file_key(&open) == key))
        .find_map(|id| workbench.cast_document::<TextBuffer>(id).ok())
}

/// Move breakpoints with the edits to their files.
pub(crate) fn follow_edits(world: &mut World) {
    let list = world.resource::<Breakpoints>().list.clone();
    if list.is_empty() {
        world.resource_mut::<Anchors>().files.clear();
        return;
    }
    let mut files: Vec<PathBuf> = Vec::new();
    for breakpoint in &list {
        if !files.iter().any(|f| file_key(f) == file_key(&breakpoint.file)) {
            files.push(breakpoint.file.clone());
        }
    }
    let mut moved: Vec<(usize, usize)> = Vec::new();
    let mut anchors = std::mem::take(&mut *world.resource_mut::<Anchors>());
    let same_list = anchors.of == list;
    for file in files {
        let key = file_key(&file);
        let workbench = world.bedtime();
        let Some(handle) = open_document(world, &file) else {
            anchors.files.remove(&key);
            continue;
        };
        let Ok(info) = workbench.inspect_document(handle.id()) else {
            continue;
        };
        let Ok(text) = workbench.read_document(handle).cloned() else {
            continue;
        };
        if let Some((document, revision, held)) = anchors.files.get(&key)
            && same_list
            && *document == handle.id()
            && *revision != info.revision
        {
            let bytes: Vec<usize> = held.iter().map(|(_, byte)| *byte).collect();
            if let Some(now) = bedtime_code::debugging::map_positions(world, handle.id(), *revision, &bytes) {
                for ((index, _), byte) in held.iter().zip(now) {
                    let line = text.line_of(byte.min(text.len()));
                    if list.get(*index).is_some_and(|b| b.line != line) {
                        moved.push((*index, line));
                    }
                }
            }
        }
        let fresh = !same_list
            || anchors
                .files
                .get(&key)
                .is_none_or(|(document, revision, _)| *document != handle.id() || *revision != info.revision)
            || !moved.is_empty();
        if fresh {
            let held = list
                .iter()
                .enumerate()
                .filter(|(_, b)| file_key(&b.file) == key)
                .map(|(index, b)| {
                    let line = moved.iter().find(|(i, _)| *i == index).map_or(b.line, |(_, l)| *l);
                    (index, anchor(&text, line))
                })
                .collect();
            anchors.files.insert(key, (handle.id(), info.revision, held));
        }
    }
    if !moved.is_empty() {
        let mut breakpoints = world.resource_mut::<Breakpoints>();
        for (index, line) in moved {
            if let Some(breakpoint) = breakpoints.list.get_mut(index) {
                breakpoint.line = line;
            }
        }
        // Two on one line now (their lines joined): one stays.
        let mut seen: Vec<(PathBuf, usize)> = Vec::new();
        breakpoints.list.retain(|b| {
            let key = (file_key(&b.file), b.line);
            if seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        });
        anchors.of = breakpoints.list.clone();
    } else {
        anchors.of = list;
    }
    *world.resource_mut::<Anchors>() = anchors;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_breakpoint_toggles_and_keeps_its_settings() {
        let mut breakpoints = Breakpoints::default();
        let file = Path::new("/p/Main.kt");
        breakpoints.toggle(file, 4);
        breakpoints.toggle(file, 9);
        breakpoints.edit(file, 9, true, "count > 3".into(), String::new());
        assert_eq!(
            breakpoints.set(),
            [(
                PathBuf::from("/p/Main.kt"),
                vec![
                    LineBreakpoint { line: 4, condition: None, log: None },
                    LineBreakpoint { line: 9, condition: Some("count > 3".into()), log: None },
                ]
            )]
        );
        breakpoints.toggle(file, 4);
        breakpoints.edit(file, 9, false, String::new(), String::new());
        // Disabled: not given to the debugger.
        assert!(breakpoints.set().is_empty());
        breakpoints.edit(file, 9, true, String::new(), "n = {n}".into());
        // A logpoint: its message goes to the debugger with it.
        let set = breakpoints.set();
        assert_eq!(set[0].1[0], LineBreakpoint { line: 9, condition: None, log: Some("n = {n}".into()) });
        breakpoints.muted = true;
        assert!(breakpoints.set().is_empty());
    }

    #[test]
    fn a_breakpoint_holds_to_its_lines_first_character() {
        let text = TextBuffer::from("fn main() {\n    let x = 1;\n}\n");
        assert_eq!(anchor(&text, 1), "fn main() {\n    ".len());
        assert_eq!(anchor(&text, 0), 0);
    }

    #[test]
    fn persisted_breakpoints_read_back_with_defaults() {
        let read: Breakpoints = serde_json::from_str(r#"{"list":[{"file":"/p/a.rs","line":3}]}"#).unwrap();
        assert!(read.list[0].enabled);
        assert!(read.list[0].condition.is_empty());
        assert!(!read.muted);
    }
}
