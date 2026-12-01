//! The analysis' facts (doc comments, brackets, conflicts) for the text an
//! editor shows. The analysis finds them on its worker, once a revision;
//! while a newer one is on its way, the last are moved through the edits
//! made since, which costs as many steps as there are facts, not a scan of
//! the text. Only a file with no analysis yet (just opened, or in no
//! language) is scanned here.
use super::{TextDelta, TextSnapshot, conflicts::Conflict, docs, rainbow};
use crate::syntax::Observation;
use bedtime_ui::egui::Color32;
use std::{ops::Range, sync::Arc};

/// The facts of the text at one revision.
#[derive(Default)]
pub(super) struct ShownFacts {
    /// The revision shown, and the analysis they came from (none: scanned).
    key: Option<(u64, Option<u64>, bool)>,
    pub revision: u64,
    pub doc_blocks: Arc<Vec<Range<usize>>>,
    pub conflicts: Arc<Vec<Conflict>>,
    /// Each bracket's byte and colour (empty until analysed).
    pub inks: Arc<Vec<(usize, Color32)>>,
}

impl ShownFacts {
    /// Whether they've been found for a revision.
    pub fn is_set(&self) -> bool {
        self.key.is_some()
    }

    /// The facts of `snapshot`: `observation`'s, moved through `changes`
    /// (the edits since it, as the highlights are), or found from the text
    /// when there's no analysis to move.
    pub fn update(
        &mut self,
        snapshot: &TextSnapshot,
        language: Option<&'static str>,
        observation: Option<&Arc<Observation>>,
        changes: Option<&[TextDelta]>,
    ) {
        let source = observation.zip(changes);
        let key = (
            snapshot.revision,
            source.map(|(observation, _)| observation.key.revision),
            source.is_some(),
        );
        if self.key == Some(key) {
            return;
        }
        let _scope = bedtime_ui::perf::scope("editor: facts");
        self.key = Some(key);
        self.revision = snapshot.revision;
        match source {
            Some((observation, changes)) => {
                let facts = &observation.facts;
                self.doc_blocks = Arc::new(
                    facts
                        .doc_blocks
                        .iter()
                        .filter_map(|block| map_range(block, changes))
                        .collect(),
                );
                self.conflicts = Arc::new(
                    facts
                        .conflicts
                        .iter()
                        .filter_map(|conflict| map_conflict(conflict, changes))
                        .collect(),
                );
                self.inks = Arc::new(
                    facts
                        .brackets
                        .iter()
                        .filter_map(|&(at, depth)| {
                            map_range(&(at..at + 1), changes)
                                .filter(|moved| moved.len() == 1)
                                .map(|moved| (moved.start, rainbow::ink(depth)))
                        })
                        .collect(),
                );
            }
            None => {
                let doc_language = language.is_some_and(crate::syntax::facts::has_doc_comments);
                let text = snapshot.text.to_string();
                self.doc_blocks = Arc::new(if doc_language { docs::blocks_in(&text) } else { Vec::new() });
                self.conflicts = Arc::new(if text.contains("<<<<<<<") {
                    super::conflicts::parse(&text)
                } else {
                    Vec::new()
                });
                self.inks = Arc::default();
            }
        }
    }
}

/// `position` after `changes`, in order: text inserted at it goes before
/// it. With `right`, a position in a replaced range goes to its end, else to
/// its start.
fn map(mut position: usize, changes: &[TextDelta], right: bool) -> usize {
    for change in changes {
        let end = change.range.start + change.inserted_bytes;
        position = if position < change.range.start {
            position
        } else if position < change.range.end {
            // In what was replaced.
            if right { end } else { change.range.start }
        } else {
            position - change.range.len() + change.inserted_bytes
        };
    }
    position
}

/// `range` after `changes`, unless it was deleted whole.
fn map_range(range: &Range<usize>, changes: &[TextDelta]) -> Option<Range<usize>> {
    if changes.is_empty() {
        return Some(range.clone());
    }
    let start = map(range.start, changes, false);
    let end = map(range.end, changes, true).max(start);
    // A bracket whose byte was replaced is gone.
    if range.len() == 1 && end - start != 1 {
        return None;
    }
    (end > start || range.is_empty()).then_some(start..end)
}

fn map_conflict(conflict: &Conflict, changes: &[TextDelta]) -> Option<Conflict> {
    Some(Conflict {
        range: map_range(&conflict.range, changes)?,
        current: map_range(&conflict.current, changes).unwrap_or(0..0),
        base: conflict.base.as_ref().and_then(|base| map_range(base, changes)),
        incoming: map_range(&conflict.incoming, changes).unwrap_or(0..0),
        current_name: conflict.current_name.clone(),
        incoming_name: conflict.incoming_name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(range: Range<usize>, inserted_bytes: usize) -> TextDelta {
        TextDelta { range, inserted_bytes }
    }

    #[test]
    fn ranges_follow_the_edits_made_since() {
        // Typed before: moved along.
        assert_eq!(map_range(&(10..20), &[delta(0..0, 3)]), Some(13..23));
        // Typed inside, or at its end: it grows.
        assert_eq!(map_range(&(10..20), &[delta(15..15, 2)]), Some(10..22));
        assert_eq!(map_range(&(10..20), &[delta(20..20, 2)]), Some(10..22));
        // Typed at its start: before it.
        assert_eq!(map_range(&(10..20), &[delta(10..10, 2)]), Some(12..22));
        // Deleted whole: gone.
        assert_eq!(map_range(&(10..20), &[delta(5..25, 0)]), None);
        // After it: kept.
        assert_eq!(map_range(&(10..20), &[delta(30..31, 0)]), Some(10..20));
    }

    #[test]
    fn a_deleted_bracket_goes_and_others_move() {
        assert_eq!(map_range(&(4..5), &[delta(4..5, 0)]), None);
        assert_eq!(map_range(&(4..5), &[delta(0..1, 0)]), Some(3..4));
        // A character typed right before a bracket moves it.
        assert_eq!(map_range(&(4..5), &[delta(4..4, 1)]), Some(5..6));
        // Two edits in a row.
        assert_eq!(map_range(&(4..5), &[delta(0..0, 1), delta(0..0, 1)]), Some(6..7));
    }
}
