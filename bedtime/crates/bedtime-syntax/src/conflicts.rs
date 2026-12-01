//! Git's conflict markers in a file's text: each conflict's current side
//! (ours), its base (with `diff3` markers) and its incoming side (theirs),
//! what accepting one or both leaves, and which are simple: both sides the
//! same, or only one side changed from the base, or the two differing only
//! in whitespace (IntelliJ's Resolve Simple Conflicts).
//!
//! Plain `std`: bedtime-git includes this file too, to resolve simple
//! conflicts in files that aren't open.
use std::ops::Range;

/// One conflict: byte ranges in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// From the `<<<<<<<` line to the end of the `>>>>>>>` line.
    pub range: Range<usize>,
    /// The lines between the markers.
    pub current: Range<usize>,
    pub base: Option<Range<usize>>,
    pub incoming: Range<usize>,
    /// What the markers name the sides (`HEAD`, a branch).
    pub current_name: String,
    pub incoming_name: String,
}

/// Which side to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Current,
    Incoming,
    /// The current side, then the incoming one.
    Both,
}

fn marker<'a>(line: &'a str, mark: &str) -> Option<&'a str> {
    let rest = line.trim_end_matches(['\r', '\n']).strip_prefix(mark)?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| rest.trim())
}

/// The conflicts in `text`, in order. Markers that don't make a whole
/// conflict are left alone.
pub fn parse(text: &str) -> Vec<Conflict> {
    let mut found = Vec::new();
    // Where each part began: the start, the current side, the base, the
    // incoming side.
    let mut open: Option<(usize, usize, String, Option<usize>, Option<usize>)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let end = at + line.len();
        if let Some(name) = marker(line, "<<<<<<<") {
            open = Some((at, end, name.to_owned(), None, None));
        } else if let Some((_, _, _, base, incoming)) = &mut open {
            if marker(line, "|||||||").is_some() && base.is_none() && incoming.is_none() {
                *base = Some(at);
            } else if line.trim_end_matches(['\r', '\n']) == "=======" && incoming.is_none() {
                *incoming = Some(at);
            } else if let Some(name) = marker(line, ">>>>>>>")
                && let Some((start, current_start, current_name, base, Some(separator))) = open.take()
            {
                let current_end = base.unwrap_or(separator);
                let base = base.map(|base| {
                    let first = text[base..].find('\n').map_or(separator, |n| base + n + 1);
                    first..separator
                });
                found.push(Conflict {
                    range: start..end,
                    current: current_start..current_end,
                    base,
                    incoming: text[separator..].find('\n').map_or(at, |n| separator + n + 1)..at,
                    current_name,
                    incoming_name: name.to_owned(),
                });
            }
        }
        at = end;
    }
    found
}

/// What `conflict` becomes when `take` is kept.
pub fn resolve(text: &str, conflict: &Conflict, take: Take) -> String {
    let current = &text[conflict.current.clone()];
    let incoming = &text[conflict.incoming.clone()];
    match take {
        Take::Current => current.to_owned(),
        Take::Incoming => incoming.to_owned(),
        Take::Both => {
            let mut both = current.to_owned();
            if !both.is_empty() && !both.ends_with('\n') {
                both.push('\n');
            }
            both.push_str(incoming);
            both
        }
    }
}

/// What `conflict` resolves to when it's simple: the sides alike, or only
/// one changed from the base, or the two differing only in whitespace.
pub fn simple(text: &str, conflict: &Conflict) -> Option<String> {
    let current = &text[conflict.current.clone()];
    let incoming = &text[conflict.incoming.clone()];
    if current == incoming {
        return Some(current.to_owned());
    }
    if let Some(base) = &conflict.base {
        let base = &text[base.clone()];
        if current == base {
            return Some(incoming.to_owned());
        }
        if incoming == base {
            return Some(current.to_owned());
        }
    }
    current
        .split_whitespace()
        .eq(incoming.split_whitespace())
        .then(|| current.to_owned())
}

/// `text` with its simple conflicts resolved: the text, how many were
/// resolved, how many are left.
pub fn resolve_simple(text: &str) -> (String, usize, usize) {
    let conflicts = parse(text);
    let mut out = text.to_owned();
    let mut resolved = 0;
    // From the end, so earlier ranges stay put.
    for conflict in conflicts.iter().rev() {
        if let Some(kept) = simple(text, conflict) {
            out.replace_range(conflict.range.clone(), &kept);
            resolved += 1;
        }
    }
    (out, resolved, conflicts.len() - resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_WAY: &str = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\nb\n";
    const THREE_WAY: &str =
        "x\n<<<<<<< HEAD\nsame\n||||||| base\nsame\n=======\nchanged\n>>>>>>> feature\ny\n";

    #[test]
    fn conflicts_are_found_with_their_sides() {
        let found = parse(TWO_WAY);
        assert_eq!(found.len(), 1);
        let conflict = &found[0];
        assert_eq!(&TWO_WAY[conflict.current.clone()], "ours\n");
        assert_eq!(&TWO_WAY[conflict.incoming.clone()], "theirs\n");
        assert_eq!(conflict.current_name, "HEAD");
        assert_eq!(conflict.incoming_name, "feature");
        assert_eq!(&TWO_WAY[conflict.range.clone()], "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\n");
        assert_eq!(resolve(TWO_WAY, conflict, Take::Both), "ours\ntheirs\n");
        let three = parse(THREE_WAY);
        assert_eq!(&THREE_WAY[three[0].base.clone().unwrap()], "same\n");
        assert_eq!(&THREE_WAY[three[0].current.clone()], "same\n");
    }

    #[test]
    fn simple_conflicts_resolve_and_real_ones_stay() {
        // Only the incoming side changed from the base: it's taken.
        assert_eq!(resolve_simple(THREE_WAY), ("x\nchanged\ny\n".to_owned(), 1, 0));
        // Both changed differently: left for a person.
        assert_eq!(resolve_simple(TWO_WAY).1, 0);
        let spaces = "<<<<<<< HEAD\nlet a = 1;\n=======\nlet  a = 1;\n>>>>>>> x\n";
        assert_eq!(resolve_simple(spaces), ("let a = 1;\n".to_owned(), 1, 0));
    }
}
