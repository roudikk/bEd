//! Inline hints: text something else suggests at the caret (an AI's
//! completion, say), drawn as grey "ghost text" the way IntelliJ shows
//! Copilot's, and taken with Tab. The editor knows nothing of where a hint
//! comes from: a provider sets `EditorView::inline_hint` and reads back what
//! became of it (`take_inline_events`).
//!
//! A hint shows while it's for the text as it is and the caret is where it
//! starts, with nothing selected, one caret, and no completion menu or
//! snippet (those take Tab first). Its first line is drawn after the caret;
//! more lines below it, in room opened there (the text below moves down,
//! as IntelliJ's block inlays push it). What it replaces on the caret's line (a closing
//! bracket it retypes, say) is hidden, and the rest of the line follows it.
//!
//! - Tab accepts it all.
//! - Ctrl+Right (Alt+Right on macOS) accepts the next word.
//! - Esc dismisses it.
//! - Alt+] and Alt+[ ask for the next or previous alternative.
//! - Typing what it starts with keeps the rest showing.
use super::*;

/// Text to show at `at` (the caret), for the text at `revision`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineHint {
    pub revision: u64,
    /// The byte it's inserted at.
    pub at: usize,
    /// What accepting it inserts there.
    pub text: String,
    /// How many bytes after `at` (on its line) accepting replaces.
    pub replaces: usize,
    /// The provider's own name for it, given back in events.
    pub tag: u64,
}

/// What became of a hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineHintEvent {
    /// `text` was inserted: all that was left of it (`whole`), or its next
    /// word. What's left after a word stays shown.
    Accepted { tag: u64, text: String, whole: bool },
    /// Escape.
    Dismissed { tag: u64 },
    /// Alt+] (`forward`) or Alt+[.
    Cycle { tag: u64, forward: bool },
}

impl EditorView {
    /// What's happened to hints since last asked.
    pub fn take_inline_events(&mut self) -> Vec<InlineHintEvent> {
        std::mem::take(&mut self.inline_events)
    }

    /// Whether anything has (without taking it, or marking the view
    /// changed to look).
    pub fn has_inline_events(&self) -> bool {
        !self.inline_events.is_empty()
    }

    /// Whether the completion menu (or a snippet's fields) is showing: a
    /// hint waits for it.
    pub fn assisting(&self) -> bool {
        self.assistance.menu.is_some() || self.assistance.snippet.is_some()
    }

    /// The hint, if it shows for the text at `revision`.
    pub(super) fn shown_hint(&self, revision: u64) -> Option<&InlineHint> {
        self.inline_hint.as_ref().filter(|hint| {
            hint.revision == revision
                && !hint.text.is_empty()
                && self.selection.anchor == hint.at
                && self.selection.head == hint.at
                && !self.has_others()
                && self.composition.is_none()
                && !self.assisting()
                && !self.settings.read_only
        })
    }

    /// The room a multi-line hint needs below its caret's row: `(row, rows)`
    /// for `FoldMap::space`, so its lines push the text below down rather
    /// than cover it.
    pub(super) fn hint_space(
        &self,
        text: &TextBuffer,
        wrap: Option<&crate::editor::wrapping::WrapIndex>,
        revision: u64,
    ) -> Option<(usize, f32)> {
        if !self.focused {
            return None;
        }
        let hint = self.shown_hint(revision)?;
        let below = hint.text.matches('\n').count();
        if below == 0 || hint.at > text.len() {
            return None;
        }
        let source = wrap.map_or_else(|| text.line_of(hint.at), |w| w.visual_row(hint.at));
        Some((self.folding.display_map.visible_row(source), below as f32))
    }

    /// Keep the hint through what's been typed since it came: text it
    /// starts with, inserted where it is, moves it on. Anything else
    /// leaves it behind.
    pub(super) fn follow_inline_hint(&mut self, session: &dyn TextSession, snapshot: &TextSnapshot) {
        let Some(hint) = &self.inline_hint else {
            return;
        };
        if hint.revision == snapshot.revision {
            return;
        }
        self.inline_hint = typed_through(hint, session, snapshot);
    }

    /// Tab, Ctrl+Right, Esc and Alt+]/[ on a hint that shows.
    pub(super) fn inline_hint_event(
        &mut self,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        event: &egui::Event,
        now: f64,
    ) -> Result<bool, EditorError> {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return Ok(false);
        };
        // Typed through earlier this frame?
        self.follow_inline_hint(session, snapshot);
        let Some(hint) = self.shown_hint(snapshot.revision).cloned() else {
            return Ok(false);
        };
        let plain = !modifiers.alt && !modifiers.shift && !modifiers.command && !modifiers.ctrl;
        let word_key = if cfg!(target_os = "macos") {
            modifiers.alt && !modifiers.command
        } else {
            modifiers.command && !modifiers.alt
        } && !modifiers.shift;
        let cycle_key = modifiers.alt && !modifiers.command && !modifiers.ctrl;
        match key {
            egui::Key::Tab if plain => {
                self.accept_rest(id, session, snapshot, &hint, now)?;
                Ok(true)
            }
            egui::Key::ArrowRight if word_key => {
                let word = next_word(&hint.text);
                if word >= hint.text.len() {
                    self.accept_rest(id, session, snapshot, &hint, now)?;
                    return Ok(true);
                }
                let text = hint.text[..word].to_owned();
                session.end_undo_group();
                let head = hint.at + word;
                self.apply_edit(
                    id,
                    session,
                    snapshot,
                    TextEdit {
                        range: hint.at..hint.at,
                        replacement: text.clone(),
                    },
                    TextSelection { anchor: head, head },
                    now,
                )?;
                session.end_undo_group();
                self.inline_hint = Some(InlineHint {
                    revision: snapshot.revision,
                    at: head,
                    text: hint.text[word..].to_owned(),
                    ..hint
                });
                self.inline_events.push(InlineHintEvent::Accepted {
                    tag: hint.tag,
                    text,
                    whole: false,
                });
                Ok(true)
            }
            egui::Key::Escape if plain => {
                self.inline_hint = None;
                self.inline_events
                    .push(InlineHintEvent::Dismissed { tag: hint.tag });
                Ok(true)
            }
            egui::Key::CloseBracket | egui::Key::OpenBracket if cycle_key => {
                self.inline_events.push(InlineHintEvent::Cycle {
                    tag: hint.tag,
                    forward: *key == egui::Key::CloseBracket,
                });
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Insert all of `hint` that's left, over what it replaces, as one
    /// undo step.
    fn accept_rest(
        &mut self,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        hint: &InlineHint,
        now: f64,
    ) -> Result<(), EditorError> {
        let end = snapshot
            .text
            .clamp_boundary((hint.at + hint.replaces).min(snapshot.text.len()));
        let head = hint.at + hint.text.len();
        session.end_undo_group();
        self.apply_edit(
            id,
            session,
            snapshot,
            TextEdit {
                range: hint.at..end,
                replacement: hint.text.clone(),
            },
            TextSelection { anchor: head, head },
            now,
        )?;
        session.end_undo_group();
        self.inline_hint = None;
        self.inline_events.push(InlineHintEvent::Accepted {
            tag: hint.tag,
            text: hint.text.clone(),
            whole: true,
        });
        Ok(())
    }

    /// Draw the hint that shows, if any: `caret` is the caret's rect in
    /// the text's own coordinates, `origin` where those start on screen.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_inline_hint(
        &self,
        ui: &egui::Ui,
        clip: egui::Rect,
        origin: egui::Pos2,
        caret: egui::Rect,
        display: &TextBuffer,
        metrics: &layout::Metrics,
        revision: u64,
        focused: bool,
    ) {
        if !focused {
            return;
        }
        let Some(hint) = self.shown_hint(revision) else {
            return;
        };
        let painter = ui.painter().with_clip_rect(clip);
        let lines: Vec<String> = hint
            .text
            .split('\n')
            .map(|line| line.trim_end_matches('\r').replace('\t', "    "))
            .collect();
        let line = display.line_of(hint.at.min(display.len()));
        let line_end = display.line_range(line).end;
        let replaced_end = display.clamp_boundary((hint.at + hint.replaces).min(line_end));
        let tail = display
            .range_text(replaced_end..line_end)
            .replace('\t', "    ");
        let rest_of_line = display.range_text(hint.at.min(line_end)..line_end);
        let cells = |text: &str| unicode_width::UnicodeWidthStr::width(text) as f32;
        let ghost = ui.visuals().weak_text_color();
        let background = ui.visuals().panel_fill.to_opaque();
        let top = origin + caret.min.to_vec2();
        let left = origin.x + 8.0;
        // What's after the caret on its line moves aside: cover it.
        if !rest_of_line.is_empty() {
            let width = cells(&rest_of_line.replace('\t', "    ")) * metrics.cell + metrics.cell;
            let cover = egui::Rect::from_min_size(top, egui::vec2(width, metrics.height));
            painter.rect_filled(cover, 0.0, background);
            painter.rect_filled(cover, 0.0, self.syntax_palette.current_line);
        }
        // The lines below go in the room `hint_space` opened under the caret's
        // row, as plain grey text (the text that was there moved down).
        for (index, text) in lines.iter().enumerate() {
            let at = if index == 0 {
                top
            } else {
                egui::pos2(left, top.y + index as f32 * metrics.height)
            };
            painter.text(at, egui::Align2::LEFT_TOP, text, metrics.font.clone(), ghost);
        }
        // The rest of the line, after where the hint ends.
        if !tail.is_empty() {
            let last = lines.last().map_or("", String::as_str);
            let x = if lines.len() == 1 {
                top.x + cells(last) * metrics.cell
            } else {
                left + cells(last) * metrics.cell
            };
            let y = top.y + (lines.len() - 1) as f32 * metrics.height;
            painter.text(
                egui::pos2(x, y),
                egui::Align2::LEFT_TOP,
                tail,
                metrics.font.clone(),
                ui.visuals().text_color(),
            );
        }
    }
}

/// `hint` moved through the edits since its revision, if they only typed
/// what it starts with, where it is.
fn typed_through(
    hint: &InlineHint,
    session: &dyn TextSession,
    snapshot: &TextSnapshot,
) -> Option<InlineHint> {
    if hint.revision > snapshot.revision {
        return None;
    }
    let changes: Vec<TextDelta> = session
        .changes_since(hint.revision)
        .ok()??
        .into_iter()
        .map(|commit| commit.changes)
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    let mut typed = 0;
    for change in &changes {
        if !change.range.is_empty() || change.range.start != hint.at + typed {
            return None;
        }
        typed += change.inserted_bytes;
    }
    if typed == 0 || typed > hint.text.len() || !hint.text.is_char_boundary(typed) {
        return None;
    }
    let end = hint.at + typed;
    if end > snapshot.text.len() || snapshot.text.range_text(hint.at..end) != hint.text[..typed] {
        return None;
    }
    (typed < hint.text.len()).then(|| InlineHint {
        revision: snapshot.revision,
        at: end,
        text: hint.text[typed..].to_owned(),
        ..hint.clone()
    })
}

/// How much of `text` Ctrl+Right takes: spaces, then a word (or a run of
/// other characters), as the caret moves by words. A line break is a word
/// of its own, with the indentation after it.
pub fn next_word(text: &str) -> usize {
    let mut chars = text.char_indices().peekable();
    if let Some(&(_, first)) = chars.peek()
        && first == '\n'
    {
        chars.next();
        let indent = text[1..]
            .char_indices()
            .find(|(_, c)| *c != ' ' && *c != '\t')
            .map_or(text.len() - 1, |(i, _)| i);
        return 1 + indent;
    }
    // Leading spaces go with the word after them.
    while let Some(&(_, c)) = chars.peek() {
        if c == ' ' || c == '\t' {
            chars.next();
        } else {
            break;
        }
    }
    let Some(&(start, c)) = chars.peek() else {
        return text.len();
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let kind = word(c);
    let end = text[start..]
        .char_indices()
        .find(|(_, c)| word(*c) != kind || c.is_whitespace())
        .map_or(text.len(), |(i, _)| start + i);
    end.max(start + c.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{focus, frame, key};
    use super::*;

    fn editor(text: &str, caret: usize) -> (egui::Context, EditorView, MemoryTextSession, egui::Id) {
        let ctx = egui::Context::default();
        let mut view = EditorView::default();
        let mut document = MemoryTextSession::new(text);
        let id = egui::Id::new("hinted");
        focus(&ctx, &mut view, &mut document, id);
        view.selection = TextSelection::caret(document.text(), caret).unwrap();
        (ctx, view, document, id)
    }

    fn hint(view: &mut EditorView, document: &MemoryTextSession, at: usize, text: &str, replaces: usize) {
        view.inline_hint = Some(InlineHint {
            revision: document.snapshot().unwrap().revision,
            at,
            text: text.into(),
            replaces,
            tag: 7,
        });
    }

    fn typed(text: &str) -> egui::Event {
        egui::Event::Text(text.into())
    }

    #[test]
    fn a_multi_line_hint_pushes_the_lines_below_down() {
        let (ctx, mut view, mut document, id) = editor("fn a() {
}
fn b() {}
", 8);
        hint(&mut view, &document, 8, "
    one();
    two();", 0);
        frame(&ctx, &mut view, &mut document, id, vec![]);
        let map = &view.folding.display_map;
        // Two rows of room under the caret's row: the rows below start
        // two lower, and the caret's row keeps its height.
        assert_eq!(map.space, Some((0, 2.0)));
        assert_eq!(map.row_y(1), 3.0);
        assert_eq!(map.row_height(0), 1.0);
        assert_eq!(map.row_at(1.5), 0);
        assert_eq!(map.row_at(3.5), 1);
        // Gone with the hint.
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        frame(&ctx, &mut view, &mut document, id, vec![]);
        assert_eq!(view.folding.display_map.space, None);
    }

    #[test]
    fn tab_accepts_the_whole_hint_over_what_it_replaces() {
        let (ctx, mut view, mut document, id) = editor("call()\n", 5);
        hint(&mut view, &document, 5, "a, b)", 1);
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
        assert_eq!(document.text(), "call(a, b)\n");
        assert_eq!(view.selection().head(), 10);
        assert_eq!(view.inline_hint, None);
        assert_eq!(
            view.take_inline_events(),
            [InlineHintEvent::Accepted { tag: 7, text: "a, b)".into(), whole: true }]
        );
        // One undo step takes it all back.
        document.history(HistoryAction::Undo).unwrap();
        assert_eq!(document.text(), "call()\n");
    }

    #[test]
    fn ctrl_right_accepts_a_word_and_keeps_the_rest() {
        let (ctx, mut view, mut document, id) = editor("let \n", 4);
        hint(&mut view, &document, 4, "total = a + b;", 0);
        let word = if cfg!(target_os = "macos") {
            egui::Modifiers::ALT
        } else {
            egui::Modifiers::COMMAND
        };
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::ArrowRight, word)]);
        assert_eq!(document.text(), "let total\n");
        let rest = view.inline_hint.clone().unwrap();
        assert_eq!((rest.at, rest.text.as_str()), (9, " = a + b;"));
        assert_eq!(
            view.take_inline_events(),
            [InlineHintEvent::Accepted { tag: 7, text: "total".into(), whole: false }]
        );
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::ArrowRight, word)]);
        assert_eq!(document.text(), "let total =\n");
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
        assert_eq!(document.text(), "let total = a + b;\n");
    }

    #[test]
    fn typing_what_it_starts_with_keeps_it_and_anything_else_drops_it() {
        let (ctx, mut view, mut document, id) = editor("x\n", 1);
        view.settings.auto_close = false;
        hint(&mut view, &document, 1, "yz", 0);
        frame(&ctx, &mut view, &mut document, id, vec![typed("y")]);
        assert_eq!(document.text(), "xy\n");
        frame(&ctx, &mut view, &mut document, id, vec![]);
        let kept = view.inline_hint.clone().unwrap();
        assert_eq!((kept.at, kept.text.as_str()), (2, "z"));
        assert!(view.shown_hint(document.snapshot().unwrap().revision).is_some());
        frame(&ctx, &mut view, &mut document, id, vec![typed("q")]);
        frame(&ctx, &mut view, &mut document, id, vec![]);
        assert_eq!(view.inline_hint, None, "typed something else");
    }

    #[test]
    fn escape_dismisses_and_alt_brackets_cycle() {
        let (ctx, mut view, mut document, id) = editor("x\n", 1);
        hint(&mut view, &document, 1, "yz", 0);
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::CloseBracket, egui::Modifiers::ALT)]);
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::OpenBracket, egui::Modifiers::ALT)]);
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert_eq!(
            view.take_inline_events(),
            [
                InlineHintEvent::Cycle { tag: 7, forward: true },
                InlineHintEvent::Cycle { tag: 7, forward: false },
                InlineHintEvent::Dismissed { tag: 7 },
            ]
        );
        assert_eq!(view.inline_hint, None);
        assert_eq!(document.text(), "x\n", "nothing typed");
    }

    #[test]
    fn a_hint_waits_for_the_completion_menu_and_needs_the_caret() {
        let (ctx, mut view, mut document, id) = editor("x\n", 1);
        hint(&mut view, &document, 1, "yz", 0);
        view.set_completions(vec![CompletionChoice {
            kind: "fn".into(),
            label: "xyz".into(),
            detail: "".into(),
            description: "".into(),
        }]);
        assert!(view.assisting());
        assert!(view.shown_hint(0).is_none());
        view.clear_completions();
        assert!(view.shown_hint(0).is_some());
        view.selection = TextSelection::caret(document.text(), 0).unwrap();
        assert!(view.shown_hint(0).is_none(), "the caret moved away");
        // Tab then indents as usual.
        frame(&ctx, &mut view, &mut document, id, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
        assert_ne!(document.text(), "xyz\n");
    }

    #[test]
    fn words_are_taken_with_the_spaces_before_them() {
        assert_eq!(next_word("total = 1"), 5);
        assert_eq!(next_word(" = 1"), 2);
        assert_eq!(next_word(" 1;"), 2);
        assert_eq!(next_word(";"), 1);
        assert_eq!(next_word("\n    return x"), 5);
        assert_eq!(next_word("   "), 3);
        assert_eq!(next_word("(a, b)"), 1);
    }
}
