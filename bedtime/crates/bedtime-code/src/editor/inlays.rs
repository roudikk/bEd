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
}

/// A document's hints, as chips by line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlayHints {
    pub revision: u64,
    by_line: HashMap<String, Vec<String>>,
}

impl InlayHints {
    /// `hints` for `text` (at `revision`), grouped into each line's chips: a
    /// type as `name: Type` (the name before it), the parameters together
    /// as `(a, b)`.
    pub fn new(text: &TextBuffer, revision: u64, hints: Vec<InlayHint>) -> Self {
        let mut lines: Vec<(usize, Vec<String>, Vec<String>)> = Vec::new();
        for hint in hints {
            let byte = hint.byte.min(text.len());
            let line = text.line_of(byte);
            let index = match lines.iter().position(|(l, ..)| *l == line) {
                Some(index) => index,
                None => {
                    lines.push((line, Vec::new(), Vec::new()));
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
            }
        }
        let mut by_line = HashMap::new();
        for (line, mut chips, parameters) in lines {
            if !parameters.is_empty() {
                chips.push(format!("({})", parameters.join(", ")));
            }
            let key = text.range_text(text.line_range(line)).trim().to_owned();
            if !key.is_empty() {
                by_line.insert(key, chips);
            }
        }
        Self { revision, by_line }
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
        Self { revision, by_line }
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
                InlayHint { byte: 9, label: ": i32".into(), parameter: false },
                InlayHint { byte: 16, label: "left:".into(), parameter: true },
                InlayHint { byte: 19, label: "right:".into(), parameter: true },
                InlayHint { byte: 27, label: "count:".into(), parameter: true },
            ],
        );
        assert_eq!(hints.chips("let total = sum(a, b);").unwrap(), ["total: i32", "(left, right)"]);
        assert_eq!(hints.chips("    foo(1);").unwrap(), ["(count)"]);
        assert!(hints.chips("bar();").is_none());
    }
}
