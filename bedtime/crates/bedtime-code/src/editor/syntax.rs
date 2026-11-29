//! Drawing analysis in the editor: colours from highlights, kept (mapped
//! through edits) while a newer analysis runs. Folds and outlines are only
//! used at their own revision.
use super::*;
use crate::syntax::{AnalysisSession, AnalysisStatus, Highlight, Observation};
use std::sync::Arc;

/// Submit a session's text for analysis (the workbench does this for
/// documents in `update_syntax`).
#[cfg(test)]
pub(crate) fn update_analysis(
    session: &mut AnalysisSession,
    document: &dyn TextSession,
    language: &str,
) -> Result<(), EditorError> {
    let snapshot = document.snapshot()?;
    let base = session.key().and_then(|key| {
        document
            .changes_since(key.revision)
            .ok()
            .flatten()
            .filter(|commits| commits.iter().all(|c| c.changes.is_some()))
            .map(|_| key.revision)
    });
    session.request(Arc::new(snapshot.text), snapshot.revision, language, base);
    session.poll();
    Ok(())
}

/// The theme's code colours (moved to bedtime-ui, where viewers share them).
pub use bedtime_ui::theme::SyntaxPalette;

/// Imports this many lines long or more are folded when a file opens.
const IMPORTS_FOLDED_FROM: usize = 4;

/// Where a file's imports are, from its text alone (the analysis says
/// exactly, a moment later): the first `import` (Kotlin, Java, Scala,
/// Python) or `use` (Rust) to the end of the last, blank lines and comments
/// between them.
pub(super) fn imports_in(text: &str, language: &str) -> Option<std::ops::Range<usize>> {
    let starts = |line: &str| match language {
        "rust" => line.starts_with("use ") && !line.starts_with("pub "),
        "python" => line.starts_with("import ") || line.starts_with("from "),
        _ => line.starts_with("import "),
    };
    let mut start = None;
    let mut end = 0;
    let mut depth = 0i32;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let body_end = at + line.trim_end().len();
        if depth > 0 {
            // Inside a Rust `use a::{…}` across lines.
            depth += trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            end = body_end;
        } else if starts(trimmed) {
            if start.is_none() {
                start = Some(at + (line.len() - line.trim_start().len()));
            }
            depth += trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            end = body_end;
        } else if start.is_some()
            && !(trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') && language == "python")
        {
            break;
        } else if start.is_none()
            && !(trimmed.is_empty()
                || trimmed.starts_with("package ")
                || trimmed.starts_with("//")
                || trimmed.starts_with("/*")
                || trimmed.starts_with('*')
                || trimmed.starts_with("#!")
                || trimmed.starts_with('@'))
        {
            // Code before any import: none to fold.
            return None;
        }
        at += line.len();
    }
    let start = start?;
    let lines = text[start..end].matches('\n').count() + 1;
    (lines >= IMPORTS_FOLDED_FROM).then_some(start..end)
}

impl EditorView {
    /// Fold the imports as the file opens, from its text, before its first
    /// analysis: once.
    /// Whether `fold_imports_early` still has anything to do (so a caller
    /// needn't read the text for it).
    pub fn wants_early_imports(&self) -> bool {
        self.language.is_some() && self.imports_guess.is_none() && self.imports_folded.is_none()
    }

    pub fn fold_imports_early(&mut self, text: &str) {
        if self.imports_guess.is_some() || self.imports_folded.is_some() {
            return;
        }
        let Some(language) = self.language else {
            return;
        };
        let head = self.selection.head;
        let guess = imports_in(text, language).filter(|range| !(range.start < head && head <= range.end));
        if let Some(range) = &guess {
            self.folding.collapse_now(range.clone());
        }
        self.imports_guess = Some(guess);
    }

    pub fn set_syntax(&mut self, observation: Option<Arc<Observation>>) {
        if let Some(observation) = &observation {
            let identity = (observation.key.source, observation.key.language_generation);
            if self.syntax_identity.is_some_and(|old| old != identity) {
                self.unfold_all();
            }
            self.syntax_identity = Some(identity);
            // Imports of 4 lines or more fold when the file opens, as
            // IntelliJ's do, unless the caret's in them.
            if self.imports_folded != Some(identity) {
                self.imports_folded = Some(identity);
                let head = self.selection.head;
                let guessed = self.imports_guess.take().flatten();
                let wanted = observation
                    .imports
                    .as_ref()
                    .filter(|imports| {
                        imports.end_line - imports.start_line >= IMPORTS_FOLDED_FROM - 1
                            && !(imports.range.start < head && head <= imports.range.end)
                    })
                    .map(|imports| imports.range.clone());
                // Folded from the text already: corrected if it was wrong.
                if let Some(guessed) = &guessed
                    && Some(guessed) != wanted.as_ref()
                {
                    self.folding.uncollapse_now(guessed);
                }
                if let Some(range) = wanted {
                    let moved = guessed.as_ref() != Some(&range);
                    self.folding.collapse_now(range);
                    // Lines below moved up: a jump just made lands again.
                    self.reveal_again |= moved;
                }
                self.imports_guess = Some(None);
            }
        }
        self.syntax_highlights = observation.clone();
        self.syntax = observation;
    }
    /// Attach current analysis while preserving mapped colors during a refresh.
    /// Old observations never become current folding/navigation contributions.
    pub fn set_analysis(&mut self, session: &AnalysisSession) {
        if session.status() == &AnalysisStatus::Pending {
            self.syntax = None;
            let identity = session
                .key()
                .map(|key| (key.source, key.language_generation));
            if identity != self.syntax_identity {
                self.set_syntax(None);
                // Folds of another analysis go; on the first, the imports
                // folded from the text as it opened stay.
                if self.syntax_identity.is_some() {
                    self.unfold_all();
                }
                self.syntax_identity = identity;
            }
        } else {
            self.set_syntax(session.observation().cloned());
        }
    }

    pub(super) fn highlight_changes(
        &mut self,
        session: &dyn TextSession,
        snapshot: &TextSnapshot,
    ) -> Result<Option<Vec<TextDelta>>, EditorError> {
        let Some(observation) = &self.syntax_highlights else {
            return Ok(None);
        };
        let changes = if observation.key.revision == snapshot.revision {
            Some(Vec::new())
        } else {
            session
                .changes_since(observation.key.revision)?
                .and_then(|commits| {
                    commits
                        .into_iter()
                        .try_fold(Vec::new(), |mut changes, commit| {
                            changes.extend(commit.changes?);
                            Some(changes)
                        })
                })
        };
        let Some(mut changes) = changes else {
            // A journal gap or whole-source replacement removes positional knowledge.
            self.syntax_highlights = None;
            return Ok(None);
        };
        if let Some(composition) = &self.composition {
            changes.push(TextDelta {
                range: composition.selection.range(),
                inserted_bytes: composition.text.len(),
            });
        }
        Ok(Some(changes))
    }

    pub fn syntax(&self) -> Option<&Arc<Observation>> {
        self.syntax.as_ref()
    }
}

/// Query only the old spans covering this visible fragment, then map them forward.
/// Retained colors are presentation only; the observation's semantic ranges stay
/// revision-bound. No full-document span copying or remapping runs while typing.
pub(crate) fn mapped_highlights(
    observation: &Observation,
    changes: &[TextDelta],
    visible: Range<usize>,
) -> Vec<Highlight> {
    let mut original = visible.clone();
    for change in changes.iter().rev() {
        let end = change.range.start + change.inserted_bytes;
        let inverse = |position, right| {
            if position < change.range.start {
                position
            } else if position <= end {
                if right {
                    change.range.end
                } else {
                    change.range.start
                }
            } else {
                position - change.inserted_bytes + change.range.len()
            }
        };
        original = inverse(original.start, false)..inverse(original.end, true);
    }
    observation
        .highlights_in(original)
        .iter()
        .filter_map(|span| {
            let mut range = span.range.clone();
            for change in changes {
                range = change.map_position(range.start)..if range.end <= change.range.start {
                    range.end
                } else {
                    change.map_position(range.end)
                };
            }
            (!range.is_empty() && range.end > visible.start && range.start < visible.end).then(
                || Highlight {
                    range,
                    capture: span.capture.clone(),
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod imports_tests {
    use super::imports_in;

    #[test]
    fn imports_are_found_from_the_text() {
        let kotlin = "package a

import a.B
import a.C

import b.D
import b.E

class X
";
        let range = imports_in(kotlin, "kotlin").unwrap();
        assert_eq!(&kotlin[range], "import a.B
import a.C

import b.D
import b.E");
        let rust = "use std::{
    fs,
    io,
};
use a::b;

fn main() {}
";
        let range = imports_in(rust, "rust").unwrap();
        assert_eq!(&rust[range], "use std::{
    fs,
    io,
};
use a::b;");
        // Too few to fold, or code first.
        assert!(imports_in("import a
import b
class X
", "kotlin").is_none());
        assert!(imports_in("fn a() {}
use a::b;
use a::c;
use a::d;
use a::e;
", "rust").is_none());
    }
}
