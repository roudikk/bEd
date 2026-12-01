//! What features need to know about a revision's text beyond its
//! highlights, found once on the analysis worker rather than by each
//! feature scanning the text on each keystroke: the doc comments' blocks,
//! the brackets and how deeply each is nested, and Git's conflicts.
use crate::{Highlight, conflicts::Conflict};
use std::ops::Range;

/// Files past this size get no bracket depths.
const LARGEST_FOR_BRACKETS: usize = 2 * 1024 * 1024;

/// The languages whose `///` and `/** */` comments are docs.
pub fn has_doc_comments(language: &str) -> bool {
    matches!(
        language,
        "kotlin" | "java" | "rust" | "swift" | "c" | "cpp" | "javascript" | "typescript" | "tsx"
            | "dart" | "scala" | "go"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Doc comments, whole lines each (empty in languages without them).
    pub doc_blocks: Vec<Range<usize>>,
    /// Each bracket's byte and nesting depth (a pair shares one), outside
    /// strings and comments.
    pub brackets: Vec<(usize, u32)>,
    /// Git's conflict markers.
    pub conflicts: Vec<Conflict>,
}

impl Facts {
    /// The facts of `text` in `language`, its strings and comments known
    /// from `highlights` (sorted, disjoint).
    pub fn of(text: &str, language: &str, highlights: &[Highlight]) -> Self {
        let doc_blocks = if has_doc_comments(language) { doc_blocks(text) } else { Vec::new() };
        let brackets = if text.len() > LARGEST_FOR_BRACKETS {
            Vec::new()
        } else {
            let skip: Vec<Range<usize>> = highlights
                .iter()
                .filter(|h| {
                    let capture = &*h.capture;
                    capture.starts_with("string")
                        || capture.starts_with("comment")
                        || capture.starts_with("character")
                })
                .map(|h| h.range.clone())
                .collect();
            brackets(text, &skip)
        };
        let conflicts = if text.contains("\n=======") || text.starts_with("=======") {
            crate::conflicts::parse(text)
        } else {
            Vec::new()
        };
        Self { doc_blocks, brackets, conflicts }
    }
}

/// The doc comments in `text`: runs of `///` or `//!` lines, and `/** … */`
/// starting their lines; whole lines each.
pub fn doc_blocks(text: &str) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    let mut lines = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        lines.push((at, at + line.trim_end_matches(['\n', '\r']).len(), line.trim_start()));
        at += line.len();
    }
    let mut index = 0;
    while index < lines.len() {
        let (start, _, body) = lines[index];
        if body.starts_with("///") && !body.starts_with("////") || body.starts_with("//!") {
            let marker = &body[..3];
            let mut last = index;
            while last + 1 < lines.len() && lines[last + 1].2.starts_with(marker) {
                last += 1;
            }
            blocks.push(start..lines[last].1);
            index = last + 1;
        } else if (body.starts_with("/**") && !body.starts_with("/**/")) || body.starts_with("/*!") {
            let mut last = index;
            while !lines[last].2[if last == index { 3 } else { 0 }..].contains("*/") && last + 1 < lines.len() {
                last += 1;
            }
            blocks.push(start..lines[last].1);
            index = last + 1;
        } else {
            index += 1;
        }
    }
    blocks
}

/// Each bracket's byte and nesting depth (a pair shares one), skipping the
/// sorted `skip` ranges. A closer with no opener takes depth 0.
pub fn brackets(text: &str, skip: &[Range<usize>]) -> Vec<(usize, u32)> {
    let mut found = Vec::new();
    let mut depth = 0u32;
    let mut next_skip = 0;
    for (at, byte) in text.bytes().enumerate() {
        if !matches!(byte, b'(' | b'[' | b'{' | b')' | b']' | b'}') {
            continue;
        }
        while next_skip < skip.len() && skip[next_skip].end <= at {
            next_skip += 1;
        }
        if skip.get(next_skip).is_some_and(|range| range.start <= at) {
            continue;
        }
        if matches!(byte, b'(' | b'[' | b'{') {
            found.push((at, depth));
            depth += 1;
        } else {
            depth = depth.saturating_sub(1);
            found.push((at, depth));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_share_their_depth_and_strings_are_skipped() {
        let text = "f(a[1], { \"(\" })";
        let quote = text.find('"').unwrap();
        let found = brackets(text, &[quote..quote + 3]);
        let depths: Vec<(char, u32)> = found
            .iter()
            .map(|&(at, depth)| (text.as_bytes()[at] as char, depth))
            .collect();
        assert_eq!(
            depths,
            [('(', 0), ('[', 1), (']', 1), ('{', 1), ('}', 1), (')', 0)]
        );
    }

    #[test]
    fn conflicts_and_doc_blocks_are_found() {
        let text = "/// a\n/// b\nfn x() {}\n<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> b\n";
        let facts = Facts::of(text, "rust", &[]);
        assert_eq!(facts.doc_blocks, [0..11]);
        assert_eq!(facts.conflicts.len(), 1);
        assert!(Facts::of(text, "python", &[]).doc_blocks.is_empty());
    }
}
