//! When to ask for a suggestion, and what one shows. Asking waits for a
//! pause in typing ([`DELAY`]): each keystroke or caret move puts it off
//! again, and a question already asked for an earlier state is withdrawn
//! (`$/cancelRequest`), so only the latest is ever answered and shown.
//!
//! An answer's items replace a range of the document (usually the line up
//! to the caret, sometimes past it); what shows is the part beyond what's
//! already typed, and what it replaces after the caret (`hint_for`).
use crate::protocol::InlineItem;
use bedtime_code::{editor::TextBuffer, lsp::Encoding};
use bevy::prelude::Entity;
use std::time::{Duration, Instant};

/// The pause in typing before asking.
pub const DELAY: Duration = Duration::from_millis(75);

/// Where a suggestion is for: a document, as it is, with the caret at a
/// byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub document: Entity,
    pub revision: u64,
    pub caret: usize,
}

/// Waiting for a pause, and the question in flight.
#[derive(Debug, Default)]
pub struct Debounce {
    /// The spot last seen, and when it was first seen there.
    seen: Option<(Spot, Instant)>,
    /// Whether the spot seen has been asked about.
    asked: bool,
    /// The question in flight: its id and spot.
    in_flight: Option<(u64, Spot)>,
}

impl Debounce {
    /// The editor is at `spot` now (or nowhere a suggestion can go).
    /// Returns a question to withdraw, if moving on superseded one.
    pub fn at(&mut self, spot: Option<Spot>, now: Instant) -> Option<u64> {
        if self.seen.map(|(seen, _)| seen) == spot {
            return None;
        }
        self.seen = spot.map(|spot| (spot, now));
        self.asked = false;
        self.in_flight.take().map(|(id, _)| id)
    }

    /// The spot to ask about now, once it's been still for `DELAY`.
    pub fn due(&mut self, now: Instant) -> Option<Spot> {
        let (spot, since) = self.seen?;
        if self.asked || now.duration_since(since) < DELAY {
            return None;
        }
        self.asked = true;
        Some(spot)
    }

    /// How long until `due` will have something, if it will.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let (_, since) = self.seen?;
        (!self.asked).then(|| DELAY.saturating_sub(now.duration_since(since)))
    }

    /// The question about `spot` went out as `id`.
    pub fn asked(&mut self, id: u64, spot: Spot) {
        self.in_flight = Some((id, spot));
    }

    /// The answer to `id` came: the spot it's for, if it's still the one
    /// wanted (otherwise it's dropped).
    pub fn answered(&mut self, id: u64) -> Option<Spot> {
        match self.in_flight {
            Some((asked, spot)) if asked == id => {
                self.in_flight = None;
                (self.seen.map(|(seen, _)| seen) == Some(spot)).then_some(spot)
            }
            _ => None,
        }
    }

    /// Forget everything (Copilot stopped, or was turned off).
    pub fn reset(&mut self) -> Option<u64> {
        self.seen = None;
        self.asked = false;
        self.in_flight.take().map(|(id, _)| id)
    }

    /// Ask again at the spot seen (an alternative was wanted).
    pub fn again(&mut self) {
        self.asked = false;
        if let Some((_, since)) = &mut self.seen {
            *since = Instant::now() - DELAY;
        }
    }
}

/// What an item shows at `caret`: the text to insert there, and how many
/// bytes after the caret it replaces. Nothing when the item doesn't fit
/// what's typed (it starts differently, or its range is elsewhere), or adds
/// nothing.
pub fn hint_for(item: &InlineItem, text: &TextBuffer, caret: usize) -> Option<(String, usize)> {
    let range = match item.range {
        Some(range) => Encoding::Utf16.range(text, range).ok()?,
        None => caret..caret,
    };
    if !(range.start <= caret && caret <= range.end) {
        return None;
    }
    let typed = text.range_text(range.start..caret);
    let ghost = item.insert_text.strip_prefix(typed.as_str())?;
    let replaced = text.range_text(caret..range.end);
    // Retyping exactly what's there adds nothing.
    if ghost.is_empty() || ghost == replaced {
        return None;
    }
    // What's replaced stays on the caret's line (a multi-line replacement
    // after the caret would hide lines it doesn't show).
    if replaced.contains('\n') {
        return None;
    }
    Some((ghost.to_owned(), range.end - caret))
}

/// How much of `item`'s text has been accepted once `accepted` bytes of
/// `ghost` (the part of it that showed) are in: in UTF-16 units, as the
/// server counts, from the start of its text (what was typed counts).
pub fn accepted_length(item: &InlineItem, ghost: &str, accepted: usize) -> usize {
    let typed = item.insert_text.len().saturating_sub(ghost.len());
    let end = (typed + accepted).min(item.insert_text.len());
    let end = (0..=end)
        .rev()
        .find(|&i| item.insert_text.is_char_boundary(i))
        .unwrap_or(0);
    item.insert_text[..end].encode_utf16().count()
}

/// The shown suggestion: its spot, the items answered (those that show
/// something), which is shown, and the tag the editor knows it by.
#[derive(Clone, Debug)]
pub struct Shown {
    pub spot: Spot,
    pub items: Vec<(InlineItem, String, usize)>,
    pub index: usize,
    pub tag: u64,
    /// Bytes of it accepted word by word so far.
    pub accepted: usize,
    /// Whether alternatives have been asked for (once is enough).
    pub cycled: bool,
    /// Which way to go when they come.
    pub forward: bool,
}

impl Shown {
    /// The items of an answer that show something at `spot`, each once.
    pub fn new(spot: Spot, items: Vec<InlineItem>, text: &TextBuffer, tag: u64) -> Option<Self> {
        let mut shown: Vec<(InlineItem, String, usize)> = Vec::new();
        for item in items {
            if let Some((ghost, replaces)) = hint_for(&item, text, spot.caret)
                && !shown.iter().any(|(_, other, _)| *other == ghost)
            {
                shown.push((item, ghost, replaces));
            }
        }
        (!shown.is_empty()).then_some(Self {
            spot,
            items: shown,
            index: 0,
            tag,
            accepted: 0,
            cycled: false,
            forward: true,
        })
    }

    pub fn current(&self) -> &(InlineItem, String, usize) {
        &self.items[self.index]
    }

    /// Move to the next (or previous) alternative, round.
    pub fn cycle(&mut self, forward: bool) {
        let n = self.items.len();
        self.index = if forward {
            (self.index + 1) % n
        } else {
            (self.index + n - 1) % n
        };
        self.accepted = 0;
    }

    /// Add more alternatives (asked for when cycling), keeping the one
    /// shown.
    pub fn extend(&mut self, items: Vec<InlineItem>, text: &TextBuffer) {
        for item in items {
            if let Some((ghost, replaces)) = hint_for(&item, text, self.spot.caret)
                && !self.items.iter().any(|(_, other, _)| *other == ghost)
            {
                self.items.push((item, ghost, replaces));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bedtime_code::lsp::{Position, ProtocolRange};
    use serde_json::json;

    fn spot(revision: u64, caret: usize) -> Spot {
        Spot {
            document: Entity::from_raw_u32(1).unwrap(),
            revision,
            caret,
        }
    }

    #[test]
    fn asking_waits_for_a_pause_and_withdraws_what_typing_supersedes() {
        let start = Instant::now();
        let mut debounce = Debounce::default();
        assert_eq!(debounce.at(Some(spot(1, 4)), start), None);
        assert_eq!(debounce.due(start + Duration::from_millis(30)), None, "still typing");
        assert_eq!(debounce.wait(start + Duration::from_millis(30)), Some(Duration::from_millis(45)));
        // Another key: the wait starts over.
        debounce.at(Some(spot(2, 5)), start + Duration::from_millis(50));
        assert_eq!(debounce.due(start + Duration::from_millis(100)), None);
        let due = debounce.due(start + Duration::from_millis(126)).unwrap();
        assert_eq!(due, spot(2, 5));
        assert_eq!(debounce.due(start + Duration::from_millis(200)), None, "asked once");
        debounce.asked(10, due);
        // Typing on withdraws the question, and its late answer is dropped.
        assert_eq!(debounce.at(Some(spot(3, 6)), start + Duration::from_millis(210)), Some(10));
        assert_eq!(debounce.answered(10), None);
        let due = debounce.due(start + Duration::from_millis(300)).unwrap();
        debounce.asked(11, due);
        assert_eq!(debounce.at(Some(spot(3, 6)), start + Duration::from_millis(310)), None, "still there");
        assert_eq!(debounce.answered(11), Some(spot(3, 6)));
        // Leaving the editor withdraws too.
        let due = {
            debounce.at(Some(spot(4, 7)), start);
            debounce.due(start + Duration::from_secs(1)).unwrap()
        };
        debounce.asked(12, due);
        assert_eq!(debounce.at(None, start + Duration::from_secs(2)), Some(12));
        assert_eq!(debounce.due(start + Duration::from_secs(3)), None);
    }

    fn item(text: &str, range: Option<((u32, u32), (u32, u32))>) -> InlineItem {
        let raw = json!({"insertText": text});
        InlineItem {
            insert_text: text.into(),
            range: range.map(|((l0, c0), (l1, c1))| ProtocolRange {
                start: Position { line: l0, character: c0 },
                end: Position { line: l1, character: c1 },
            }),
            command: None,
            raw,
        }
    }

    #[test]
    fn a_hint_is_what_the_item_adds_beyond_whats_typed() {
        let text = TextBuffer::from("fn main() {\n    let x\n}\n");
        let caret = "fn main() {\n    let x".len();
        // From the line's start: what's typed is left out.
        let whole_line = item("    let x = 42;", Some(((1, 0), (1, 9))));
        assert_eq!(hint_for(&whole_line, &text, caret), Some((" = 42;".into(), 0)));
        // At the caret.
        assert_eq!(hint_for(&item(": u8", None), &text, caret), Some((": u8".into(), 0)));
        // Starting differently from what's typed: nothing.
        assert_eq!(hint_for(&item("    let y = 1;", Some(((1, 0), (1, 9)))), &text, caret), None);
        // A range elsewhere: nothing.
        assert_eq!(hint_for(&item("x", Some(((0, 0), (0, 1)))), &text, caret), None);

        // Replacing a closing bracket after the caret.
        let call = TextBuffer::from("print()\n");
        let hint = hint_for(&item("print(\"hi\")", Some(((0, 0), (0, 7)))), &call, 6);
        assert_eq!(hint, Some(("\"hi\")".into(), 1)));
        // Retyping just what's there adds nothing.
        assert_eq!(hint_for(&item("print()", Some(((0, 0), (0, 7)))), &call, 6), None);
    }

    #[test]
    fn alternatives_are_kept_once_and_cycle_round() {
        let text = TextBuffer::from("let \n");
        let at = spot(0, 4);
        let mut shown = Shown::new(at, vec![item("a", None), item("a", None), item("b", None)], &text, 1).unwrap();
        assert_eq!(shown.items.len(), 2);
        shown.cycle(true);
        assert_eq!(shown.current().1, "b");
        shown.cycle(true);
        assert_eq!(shown.current().1, "a");
        shown.cycle(false);
        assert_eq!(shown.current().1, "b");
        shown.extend(vec![item("b", None), item("c", None)], &text);
        assert_eq!(shown.items.len(), 3);
        assert!(Shown::new(at, vec![item("", None)], &text, 2).is_none());
    }

    #[test]
    fn accepted_length_counts_from_the_items_start_in_utf16() {
        let line = item("    let x = \u{1F600};", Some(((0, 0), (0, 9))));
        let ghost = " = \u{1F600};";
        assert_eq!(accepted_length(&line, ghost, 2), 11);
        // An emoji is two UTF-16 units.
        assert_eq!(accepted_length(&line, ghost, 7), 14);
    }
}
