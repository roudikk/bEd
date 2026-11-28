//! Rainbow brackets: each pair coloured by how deeply it's nested, as VS
//! Code's bracket pair colourization and IntelliJ's Rainbow Brackets do.
//! Brackets in strings and comments don't count.
use super::TextBuffer;
use bedtime_ui::egui::Color32;
use std::{ops::Range, sync::Arc};

/// VS Code's bracket colours: gold, orchid, blue.
pub(super) const INKS: [Color32; 3] = [
    Color32::from_rgb(0xFF, 0xD7, 0x00),
    Color32::from_rgb(0xDA, 0x70, 0xD6),
    Color32::from_rgb(0x17, 0x9F, 0xFF),
];

/// Files past this size aren't scanned.
const LARGEST: usize = 2 * 1024 * 1024;

/// Each bracket's byte and its colour, in order, for a revision (and the
/// analysis whose strings and comments it skipped).
#[derive(Default)]
pub(super) struct Rainbow {
    key: Option<(u64, Option<u64>)>,
    pub inks: Arc<Vec<(usize, Color32)>>,
}

impl Rainbow {
    /// The brackets of `text` at `revision`, found again when it or the
    /// analysis changed.
    pub fn update(
        &mut self,
        text: &TextBuffer,
        revision: u64,
        observation: Option<&crate::syntax::Observation>,
    ) {
        let observation = observation.filter(|o| o.key.revision == revision);
        let key = (revision, observation.map(|o| o.key.revision));
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        if text.len() > LARGEST {
            self.inks = Arc::default();
            return;
        }
        let skip: Vec<Range<usize>> = observation
            .map(|o| {
                o.highlights
                    .iter()
                    .filter(|h| {
                        let capture = &*h.capture;
                        capture.starts_with("string")
                            || capture.starts_with("comment")
                            || capture.starts_with("character")
                    })
                    .map(|h| h.range.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.inks = Arc::new(
            brackets(&text.to_string(), &skip)
                .into_iter()
                .map(|(at, depth)| (at, INKS[depth % INKS.len()]))
                .collect(),
        );
    }
}

/// Each bracket's byte and nesting depth (a pair shares one), skipping the
/// sorted `skip` ranges. A closer with no opener takes depth 0.
fn brackets(text: &str, skip: &[Range<usize>]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut depth = 0usize;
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
        let depths: Vec<(char, usize)> = found
            .iter()
            .map(|&(at, depth)| (text.as_bytes()[at] as char, depth))
            .collect();
        assert_eq!(
            depths,
            [('(', 0), ('[', 1), (']', 1), ('{', 1), ('}', 1), (')', 0)]
        );
    }
}
