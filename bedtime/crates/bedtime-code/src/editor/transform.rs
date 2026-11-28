//! Text actions on the selection (or the caret's word, or the file's lines):
//! sorting, reversing and de-duplicating lines, and changing case, as
//! IntelliJ's Edit ▸ Sort Lines, Toggle Case (Ctrl+Shift+U) and VS Code's
//! Transform to Upper/Lower/Title/Snake/Camel/Kebab Case.
use super::{TextBuffer, TextEdit, TextSelection, TextSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    SortLines,
    ReverseLines,
    UniqueLines,
    Upper,
    Lower,
    /// Lower if it has any upper case, else upper (IntelliJ's Toggle Case).
    ToggleCase,
    Title,
    Camel,
    Snake,
    Kebab,
}

impl Transform {
    fn on_lines(self) -> bool {
        matches!(self, Transform::SortLines | Transform::ReverseLines | Transform::UniqueLines)
    }
}

/// The edit `transform` makes to `selection` of `text`, and the selection
/// after it; `None` when it changes nothing.
pub(super) fn transform(
    text: &TextBuffer,
    selection: TextSelection,
    transform: Transform,
) -> Option<(TextEdit, TextSelection)> {
    let range = selection.range();
    let range = if transform.on_lines() {
        // The selection's whole lines; with none (or within a line, where
        // there's nothing to order), the file's.
        if text.line_of(range.start) == text.line_of(range.end) {
            0..text.len()
        } else {
            let first = text.line_start(text.line_of(range.start));
            let last_line = text.line_of(range.end);
            // A selection ending at a line's start doesn't take that line.
            let end = if range.end == text.line_start(last_line) && last_line > text.line_of(range.start) {
                range.end
            } else {
                text.line_start(last_line + 1)
            };
            first..end
        }
    } else if range.is_empty() {
        super::word_at(text, range.start)
    } else {
        range
    };
    if range.is_empty() {
        return None;
    }
    let before = text.range_text(range.clone());
    let after = apply(&before, transform);
    if after == before {
        return None;
    }
    let selection = TextSelection {
        anchor: range.start,
        head: range.start + after.len(),
    };
    Some((
        TextEdit {
            range,
            replacement: after,
        },
        selection,
    ))
}

/// `text` transformed.
pub(super) fn apply(text: &str, transform: Transform) -> String {
    match transform {
        Transform::SortLines | Transform::ReverseLines | Transform::UniqueLines => {
            lines(text, transform)
        }
        Transform::Upper => text.to_uppercase(),
        Transform::Lower => text.to_lowercase(),
        Transform::ToggleCase => {
            if text.chars().any(char::is_uppercase) {
                text.to_lowercase()
            } else {
                text.to_uppercase()
            }
        }
        Transform::Title => title(text),
        Transform::Camel => join_words(text, |index, word| {
            if index == 0 {
                word.to_lowercase()
            } else {
                capitalised(word)
            }
        }, ""),
        Transform::Snake => join_words(text, |_, word| word.to_lowercase(), "_"),
        Transform::Kebab => join_words(text, |_, word| word.to_lowercase(), "-"),
    }
}

/// The lines sorted (naturally: "item2" before "item10"), reversed or
/// without repeats, in their line endings, the last keeping its own.
fn lines(text: &str, transform: Transform) -> String {
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing = text.ends_with('\n');
    let mut rows: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .map(|row| row.strip_suffix('\r').unwrap_or(row))
        .collect();
    match transform {
        Transform::SortLines => rows.sort_by(|a, b| natural(a, b)),
        Transform::ReverseLines => rows.reverse(),
        Transform::UniqueLines => {
            let mut seen = std::collections::HashSet::new();
            rows.retain(|row| seen.insert(*row));
        }
        _ => {}
    }
    let mut out = rows.join(ending);
    if trailing {
        out.push_str(ending);
    }
    out
}

/// Compare with runs of digits as numbers, letters case-insensitively first.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    // Case only decides between lines otherwise the same.
    let tie = a.cmp(b);
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return tie,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        chars.next();
                    }
                    digits
                };
                let (m, n) = (number(&mut a), number(&mut b));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// Each word capitalised, the rest kept.
fn title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if start {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
            start = false;
        } else {
            out.push(c);
            start = c.is_whitespace() || c == '-' || c == '_';
        }
    }
    out
}

/// The identifier's words (split at `_`, `-`, spaces and case changes:
/// "parseHTTPResponse" is parse, HTTP, Response), joined again.
fn join_words(text: &str, word: impl Fn(usize, &str) -> String, separator: &str) -> String {
    // Each line on its own, its indentation kept.
    text.split('\n')
        .map(|line| {
            let body = line.trim_start();
            let indent = &line[..line.len() - body.len()];
            let words = words(body.trim_end());
            if words.is_empty() {
                return line.to_owned();
            }
            let joined: Vec<String> = words.iter().enumerate().map(|(i, w)| word(i, w)).collect();
            format!("{indent}{}{}", joined.join(separator), &body[body.trim_end().len()..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let previous = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        let boundary = c.is_uppercase()
            && previous.is_some_and(|p| {
                p.is_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_uppercase() && next.is_some_and(char::is_lowercase))
            });
        if boundary && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

impl super::EditorView {
    pub(super) fn run_transform(
        &mut self,
        id: bedtime_ui::egui::Id,
        session: &mut dyn super::TextSession,
        snapshot: &mut TextSnapshot,
        kind: Transform,
        now: f64,
    ) -> Result<(), super::EditorError> {
        if self.settings.read_only {
            return Ok(());
        }
        let Some((edit, selection)) = transform(&snapshot.text, self.selection, kind) else {
            return Ok(());
        };
        session.end_undo_group();
        self.apply_edit(id, session, snapshot, edit, selection, now)?;
        session.end_undo_group();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_sort_naturally_reverse_and_lose_repeats() {
        assert_eq!(apply("item10\nItem2\nitem1\n", Transform::SortLines), "item1\nItem2\nitem10\n");
        assert_eq!(apply("b\r\na\r\n", Transform::SortLines), "a\r\nb\r\n");
        assert_eq!(apply("1\n2\n3", Transform::ReverseLines), "3\n2\n1");
        assert_eq!(apply("a\nb\na\nc\nb\n", Transform::UniqueLines), "a\nb\nc\n");
    }

    #[test]
    fn case_changes() {
        assert_eq!(apply("Hello", Transform::ToggleCase), "hello");
        assert_eq!(apply("hello", Transform::ToggleCase), "HELLO");
        assert_eq!(apply("the quick-brown fox", Transform::Title), "The Quick-Brown Fox");
        assert_eq!(apply("parseHTTPResponse", Transform::Snake), "parse_http_response");
        assert_eq!(apply("user_id value", Transform::Camel), "userIdValue");
        assert_eq!(apply("MaxRetryCount", Transform::Kebab), "max-retry-count");
        assert_eq!(apply("  some_name  ", Transform::Camel), "  someName  ");
        assert_eq!(apply("version2Update", Transform::Snake), "version2_update");
    }

    #[test]
    fn the_caret_word_or_the_selected_lines_are_what_change() {
        let text = TextBuffer::from("let userName = 1;\nb\na\n");
        let caret = TextSelection { anchor: 6, head: 6 };
        let (edit, selection) = transform(&text, caret, Transform::Snake).unwrap();
        assert_eq!(edit.range, 4..12);
        assert_eq!(edit.replacement, "user_name");
        assert_eq!(selection.range(), 4..13);
        // Part of two lines selected: both lines sort.
        let lines = TextSelection { anchor: 19, head: 21 };
        let (edit, _) = transform(&text, lines, Transform::SortLines).unwrap();
        assert_eq!(edit.range, 18..22);
        assert_eq!(edit.replacement, "a\nb\n");
    }
}
