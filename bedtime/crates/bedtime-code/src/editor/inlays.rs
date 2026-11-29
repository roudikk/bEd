//! Inlay hints a language server gives (inferred types, parameter names),
//! drawn after their line's text as faint chips (rust-analyzer's chaining
//! hints' place), so the text itself never moves.
//!
//! They're kept by their line's text, not its number: while typing, a line
//! keeps its hints until its own text changes, and lines added above don't
//! move them onto the wrong line.
use super::TextBuffer;
use std::collections::HashMap;

/// One hint, at a byte of the text it was given for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHint {
    pub byte: usize,
    pub label: String,
    /// A parameter's name (else an inferred type).
    pub parameter: bool,
    /// What double-clicking it inserts, and where (the server's text edit:
    /// a type written out).
    pub insert: Option<(usize, String)>,
}

/// A document's hints, as chips by line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlayHints {
    pub revision: u64,
    by_line: HashMap<String, Vec<String>>,
    /// Each chip's insertion, by line as `by_line`: its place counted from
    /// the line's first non-blank character.
    inserts: HashMap<String, Vec<Option<(usize, String)>>>,
}

impl InlayHints {
    /// `hints` for `text` (at `revision`), grouped into each line's chips: a
    /// type as `name: Type` (the name before it), the parameters together
    /// as `(a, b)`.
    pub fn new(text: &TextBuffer, revision: u64, hints: Vec<InlayHint>) -> Self {
        let mut lines: Vec<(usize, Vec<String>, Vec<String>, Vec<Option<(usize, String)>>)> = Vec::new();
        for hint in hints {
            let byte = hint.byte.min(text.len());
            let line = text.line_of(byte);
            // A closing brace's hint (rust-analyzer's `fn name` after a
            // `}`): the folds and sticky headers say that already.
            let content = text.range_text(text.line_range(line));
            if content.trim().chars().all(|c| matches!(c, '}' | ')' | ']' | ';' | ',')) {
                continue;
            }
            let index = match lines.iter().position(|(l, ..)| *l == line) {
                Some(index) => index,
                None => {
                    lines.push((line, Vec::new(), Vec::new(), Vec::new()));
                    lines.len() - 1
                }
            };
            let label = hint.label.trim();
            if hint.parameter {
                let name = label.trim_end_matches(':').trim();
                if !name.is_empty() {
                    lines[index].2.push(name.to_owned());
                }
                continue;
            }
            let chip = match label.strip_prefix(':') {
                Some(ty) => {
                    let before = text.range_text(text.line_range(line).start..byte);
                    let name: String = before
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    if name.is_empty() {
                        ty.trim().to_owned()
                    } else {
                        format!("{name}: {}", ty.trim())
                    }
                }
                None => label.to_owned(),
            };
            if !chip.is_empty() {
                lines[index].1.push(chip);
                // Counted from the line's first non-blank character, as the
                // line's key is its trimmed text.
                let insert = hint.insert.and_then(|(at, inserted)| {
                    let range = text.line_range(line);
                    let content = text.range_text(range.clone());
                    let first = range.start + (content.len() - content.trim_start().len());
                    (at >= first && at <= range.end).then(|| (at - first, inserted))
                });
                lines[index].3.push(insert);
            }
        }
        let mut by_line = HashMap::new();
        let mut inserts = HashMap::new();
        // Chips are found by their line's text: a text on two lines would
        // put one line's chips on both.
        let mut seen: HashMap<String, usize> = HashMap::new();
        for line in 0..text.line_count() {
            let key = text.range_text(text.line_range(line)).trim().to_owned();
            if !key.is_empty() {
                *seen.entry(key).or_default() += 1;
            }
        }
        for (line, mut chips, parameters, mut edits) in lines {
            if !parameters.is_empty() {
                chips.push(format!("({})", parameters.join(", ")));
                edits.push(None);
            }
            let key = text.range_text(text.line_range(line)).trim().to_owned();
            if !key.is_empty() && seen.get(&key) == Some(&1) {
                by_line.insert(key.clone(), chips);
                inserts.insert(key, edits);
            }
        }
        Self { revision, by_line, inserts }
    }

    /// Ready-made chips at bytes of `text` (code lenses' titles).
    pub fn from_chips(text: &TextBuffer, revision: u64, chips: Vec<(usize, String)>) -> Self {
        let mut by_line: HashMap<String, Vec<String>> = HashMap::new();
        let mut sorted = chips;
        sorted.sort_by_key(|(byte, _)| *byte);
        for (byte, chip) in sorted {
            let line = text.line_of(byte.min(text.len()));
            let key = text.range_text(text.line_range(line)).trim().to_owned();
            if !key.is_empty() {
                let entry = by_line.entry(key).or_default();
                if !entry.contains(&chip) {
                    entry.push(chip);
                }
            }
        }
        Self { revision, by_line, inserts: HashMap::new() }
    }

    /// What the `chip`th chip of the line whose text is `line` inserts, and
    /// where, from the line's first non-blank character.
    pub fn insert(&self, line: &str, chip: usize) -> Option<&(usize, String)> {
        self.inserts.get(line.trim())?.get(chip)?.as_ref()
    }

    /// The chips of the line whose text (trimmed) is `line`.
    pub fn chips(&self, line: &str) -> Option<&[String]> {
        self.by_line.get(line.trim()).map(Vec::as_slice).filter(|chips| !chips.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_become_chips_by_line_text() {
        let source = "let total = sum(a, b);\nfoo(1);\n";
        let text = TextBuffer::from(source);
        let hints = InlayHints::new(
            &text,
            1,
            vec![
                InlayHint { byte: 9, label: ": i32".into(), parameter: false, insert: Some((9, ": i32".into())) },
                InlayHint { byte: 16, label: "left:".into(), parameter: true, insert: None },
                InlayHint { byte: 19, label: "right:".into(), parameter: true, insert: None },
                InlayHint { byte: 27, label: "count:".into(), parameter: true, insert: None },
            ],
        );
        assert_eq!(hints.chips("let total = sum(a, b);").unwrap(), ["total: i32", "(left, right)"]);
        assert_eq!(hints.chips("    foo(1);").unwrap(), ["(count)"]);
        assert!(hints.chips("bar();").is_none());
        assert_eq!(hints.insert("let total = sum(a, b);", 0), Some(&(9, ": i32".to_owned())));
        assert_eq!(hints.insert("let total = sum(a, b);", 1), None);
        // A closing brace's hint, and a line whose text is on two lines.
        let text = TextBuffer::from("fn a() {\n    let x = 1;\n}\nfn b() {\n    let x = 1;\n}\n");
        let hints = InlayHints::new(
            &text,
            1,
            vec![
                InlayHint { byte: 19, label: "fn a".into(), parameter: false, insert: None },
                InlayHint { byte: 18, label: ": i32".into(), parameter: false, insert: None },
            ],
        );
        assert!(hints.chips("}").is_none());
        assert!(hints.chips("let x = 1;").is_none());
    }
}
