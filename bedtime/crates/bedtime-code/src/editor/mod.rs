//! Viewport-only text editor for workbench documents. Canonical text and
//! history belong to the workbench document; views own selection, composition
//! and navigation. No full-file string or galley is constructed while drawing
//! or performing ordinary edits.
mod background;
mod caret;
mod carets;
pub(super) mod saving;
pub use saving::FormatAndSave;
pub(crate) use saving::formatted;
mod comments;
pub mod conflicts;
mod completion;
mod inline_hint;
mod inlays;
pub use inlays::{InlayHint, InlayHints};
pub use inline_hint::{InlineHint, InlineHintEvent, next_word};
pub mod diff;
mod changes;
mod transform;
mod rainbow;
mod facts;
mod editorconfig;
pub use editorconfig::EditorConfig;
pub use changes::{Baseline, BlameCommit, FileBlame, LineBaselines};
mod lines;
mod pairs;
pub use completion::*;
mod folding;
mod search;
mod search_ui;
pub mod status;
pub mod syntax;
mod whitespace;
mod wrapping;
pub use search::SearchQuery;
pub use whitespace::Indentation;
mod colors;
mod commands;
pub(crate) use commands::EditorCommandsAppExt;
pub use commands::{
    AddCaretAbove, AddCaretBelow, AddCaretsToLineEnds, AddNextOccurrence, CopyLineDown, CopyLineUp,
    DeleteLine, EditorAction, EditorCommand, ExpandSelection, Fold, FoldAll, IndentLines,
    InsertLineAbove, InsertLineBelow, JoinLines, JumpToBracket, MoveLineDown, MoveLineUp,
    OutdentLines, SelectAllOccurrences, SelectLine, ShrinkSelection, ToggleBlockComment,
    ColumnSelectDown, ColumnSelectLeft, ColumnSelectRight, ColumnSelectUp,
    MarkdownBold, MarkdownCode, MarkdownItalic, MarkdownLink, MarkdownStrikethrough,
    ToggleFold, ToggleLineComment, Unfold, UnfoldAll, NextChange, PreviousChange, RevertChange, FillParagraph,
    SortLines, ReverseLines, UniqueLines, ToUpperCase, ToLowerCase, ToggleCase, ToTitleCase, ToCamelCase, ToSnakeCase, ToKebabCase,
};
mod diagnostics;
mod document;
mod layout;
mod docs;
mod md_table;
mod minimap;
mod overview;
pub use diagnostics::*;
mod text {
    pub use bedtime_document::text::*;
}
pub use document::*;
pub use text::{BufferEdit, TextBuffer};
mod aside;
pub use aside::{ASIDE_SWITCH_WIDTH, AsideMode, EditorAside};
mod panel;
use bedtime_ui::{MotionPolicy, egui};
use bevy::prelude::Component;
#[cfg(feature = "persistence")]
pub use panel::{
    AutoCloseBrackets, Breadcrumbs, ChangeMarks, InlineBlame, Minimap, RainbowBrackets, RenderDocComments, InlayHintsShown, CodeLensShown, TabLimit, RightMargin, ShowWhitespace, FormatOnSave, HighlightOccurrences, InsertFinalNewline,
    LineNumbers, TrimTrailingWhitespace, WrapLines,
};
pub use panel::{
    ClickClaims, CloseComparison, CodePlugin, ComparisonRequest, EditorComparison, TransientComparison, EditorDefaults, EditorPanel, ToggleWordWrap,
    SymbolClicked, caret_position, draw_editor, editor_id, go_to_position, navigate_change, scroll_line_to_top,
    navigate_problem,
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSelection {
    anchor: usize,
    head: usize,
}
impl TextSelection {
    pub fn new(text: &TextBuffer, anchor: usize, head: usize) -> Result<Self, EditorError> {
        if !text.is_char_boundary(anchor) || !text.is_char_boundary(head) {
            return Err(EditorError(
                "Selection must use valid UTF-8 byte boundaries".into(),
            ));
        }
        Ok(Self { anchor, head })
    }
    pub fn caret(text: &TextBuffer, position: usize) -> Result<Self, EditorError> {
        Self::new(text, position, position)
    }
    pub fn anchor(self) -> usize {
        self.anchor
    }
    pub fn head(self) -> usize {
        self.head
    }
    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    fn mapped(self, change: &TextDelta) -> Self {
        Self {
            anchor: change.map_position(self.anchor),
            head: change.map_position(self.head),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scroll {
    #[default]
    Minimal,
    Center,
    /// Its line at the top (a preview's scroll followed), folds kept.
    Top,
}
#[derive(Clone, Debug)]
pub struct Navigation {
    pub revision: u64,
    pub range: Range<usize>,
    pub selection: Option<TextSelection>,
    pub reveal: Scroll,
    pub focus: bool,
}
#[derive(Clone, Debug)]
pub struct EditorSettings {
    pub line_numbers: bool,
    pub read_only: bool,
    pub animate_caret: bool,
    pub wrap: bool,
    pub smart_indent: bool,
    pub indentation: Indentation,
    /// Close brackets and quotes as they're typed.
    pub auto_close: bool,
    /// Highlight the other occurrences of the selected text.
    pub highlight_occurrences: bool,
    /// Mark lines changed since the last commit in the gutter.
    pub change_marks: bool,
    /// Who last changed the caret's line, after its text.
    pub inline_blame: bool,
    /// A guide line at this column (IntelliJ's right margin).
    pub right_margin: Option<usize>,
    /// Brackets coloured by how deeply they're nested.
    pub rainbow_brackets: bool,
    /// The whole file in a strip at the right.
    pub minimap: bool,
    /// Doc comments drawn as formatted text.
    pub render_docs: bool,
    /// The language server's inlay hints after their lines.
    pub inlay_hints: bool,
    /// Code lenses' counts (references, implementations) after their lines.
    pub code_lens: bool,
    /// Spaces and tabs drawn (dots, arrows) everywhere, not only where
    /// they're selected.
    pub show_whitespace: bool,
    /// The declarations the top of the view is inside, pinned there.
    pub sticky_scroll: bool,
    /// Each line's commit (day, author) in the gutter: Annotate with Git
    /// Blame.
    pub annotate: bool,
    /// A mark in the gutter by each wrapped line's continued rows.
    pub wrap_marks: bool,
}
impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            line_numbers: true,
            read_only: false,
            animate_caret: true,
            wrap: false,
            smart_indent: true,
            indentation: Indentation::default(),
            auto_close: true,
            highlight_occurrences: true,
            change_marks: true,
            inline_blame: true,
            right_margin: None,
            rainbow_brackets: false,
            minimap: false,
            render_docs: false,
            inlay_hints: false,
            code_lens: false,
            show_whitespace: false,
            sticky_scroll: true,
            annotate: false,
            wrap_marks: true,
        }
    }
}
struct Composition {
    revision: u64,
    selection: TextSelection,
    text: String,
}
#[derive(Component, Default)]
pub struct EditorView {
    pub settings: EditorSettings,
    folding: folding::Folding,
    diff: diff::DiffState,
    /// A language server's diagnostics, drawn only at their revision.
    diagnostics: Option<std::sync::Arc<Diagnostics>>,
    /// The report moved through the edits made since it came (as IntelliJ
    /// keeps its highlights while typing), for the text being drawn: the
    /// report it's from and the revision it's at.
    shifted: Option<(usize, u64, std::sync::Arc<Diagnostics>)>,
    /// Their marks along the scroll bar.
    overview: overview::Overview,
    /// The caret word's occurrences along it.
    occurrence_marks: overview::Occurrences,
    /// Report the word under the pointer (for hover) and Cmd/Ctrl-clicks on
    /// it (go to definition) instead of moving the caret.
    pub language_tools: bool,
    assistance: completion::Assistance,
    /// Colors in the text: underlined, with a picker on hover.
    color_picker: colors::Picker,
    /// Whether the text has a language: reserves the fold column before its
    /// first analysis arrives, so text doesn't shift.
    pub has_syntax: bool,
    /// The text's language (before any analysis): comments are its.
    pub language: Option<&'static str>,
    /// The current analysis (folds, outline) and the one colours come from,
    /// which may be older while a new one runs.
    syntax: Option<std::sync::Arc<crate::syntax::Observation>>,
    syntax_identity: Option<(u64, u64)>,
    /// Marks in the gutter's own column (sorted by line), set by the host.
    pub marks: Vec<GutterMark>,
    /// What a debugger shows (breakpoints, the line it's suspended at,
    /// values), set by the host.
    pub debug: crate::debugging::LineState,
    /// Bookmarked lines (sorted), set by the host: a ribbon by each number.
    pub bookmarks: Vec<usize>,
    /// The doc comments (whole lines), found at a revision.
    doc_blocks: Option<(u64, std::sync::Arc<Vec<Range<usize>>>)>,
    /// Doc comments shown as their source (by first line), from the gutter.
    raw_docs: std::collections::HashSet<usize>,
    /// The fold regions' first lines of the last analysis of the text as it
    /// is, with its line count: shown till the next arrives while the lines
    /// stay as they were (typing in a line), not hidden at each keystroke.
    fold_lines: Option<(usize, Vec<usize>)>,
    /// The doc comments in view this frame, for the gutter.
    docs_shown: Vec<docs::DocShown>,
    /// The rendered doc comments painted last frame, to select in.
    docs_text: Vec<docs::DocText>,
    /// Text selected in a rendered doc comment (Copy takes it).
    doc_selection: Option<docs::DocSelection>,
    /// A drag selecting in a rendered doc comment.
    doc_selecting: bool,
    /// The Accept chips painted last frame: where, the conflict's range,
    /// and what it becomes.
    conflict_chips: Vec<(egui::Rect, std::ops::Range<usize>, String)>,
    /// The inlay hints' chips painted last frame: where, their line and
    /// which chip in it (a double-click inserts what it says).
    inlay_chips: Vec<(egui::Rect, usize, usize)>,
    /// Rendered doc comments' heights, at (revision, width, font size).
    doc_heights: Option<((u64, usize, u32, u32), Vec<docs::DocHeight>)>,
    /// Whether `doc_heights` has every block measured (some are left for
    /// the next frames).
    doc_heights_complete: bool,
    /// Each doc comment's rendered height, by (its source's hash, width,
    /// room, font size): an edit measures again only the blocks it changed.
    doc_measured: std::collections::HashMap<(u64, u32, u32, u32), f32>,
    /// The minimap's code, as last painted.
    minimap: minimap::MinimapCache,
    /// The visible lines, laid out, as last drawn.
    line_cache: layout::LineCache,
    /// The box Column Select last made: its corners (line, column), at
    /// which revision, with how many carets.
    column_box: Option<((usize, usize), (usize, usize), u64, usize)>,
    /// The last coverage run's lines for this file, while they're shown.
    pub coverage: Option<std::sync::Arc<crate::coverage::FileCoverage>>,
    /// Where the line at the top of the view starts, as last drawn.
    pub top_byte: Option<usize>,
    /// The project's interfaces: types with these names are coloured as
    /// `type.interface`.
    pub interfaces: std::sync::Arc<std::collections::HashSet<String>>,
    /// Lines changed since the last commit, for the gutter.
    pub(crate) line_changes: changes::LineChanges,
    /// The caret's line and since when it's been there: its blame shows
    /// once it rests.
    blame_rest: Option<(usize, f64)>,
    /// The analysis' doc comments, brackets and conflicts, moved to the
    /// text shown.
    facts: facts::ShownFacts,
    /// Where to scroll to when next drawn (`restore_scroll`).
    pending_scroll: Option<egui::Vec2>,
    /// The document (as `syntax_identity`) whose imports were folded when
    /// it opened: once each.
    imports_folded: Option<(u64, u64)>,
    /// The imports folded from the text alone, on the first frame (before
    /// the analysis says where they are): they no longer show open first.
    imports_guess: Option<Option<std::ops::Range<usize>>>,
    syntax_highlights: Option<std::sync::Arc<crate::syntax::Observation>>,
    pub syntax_palette: syntax::SyntaxPalette,
    /// The primary selection: the one completion, search and language tools
    /// use. Other carets are in `others`.
    selection: TextSelection,
    others: carets::Others,
    /// What Copy took as whole lines (nothing selected): pasted above lines.
    line_clipboard: Option<String>,
    expansions: lines::Expansions,
    /// The bracket pair at the primary caret, for (revision, caret, has an
    /// analysis).
    brackets: Option<((u64, usize, bool), Option<(usize, usize)>)>,
    /// A box selection's starting line and column, while dragging.
    box_anchor: Option<(usize, usize)>,
    observed_revision: Option<u64>,
    /// The text at `observed_revision`: when it's replaced whole (reloaded
    /// from disk), the caret is found again by its line.
    observed_text: Option<TextBuffer>,
    navigation: Option<Navigation>,
    composition: Option<Composition>,
    caret: caret::CaretAnimation,
    last_edit: Option<f64>,
    preferred_column: Option<usize>,
    upstream: bool,
    focused: bool,
    request_focus: bool,
    scroll: egui::Vec2,
    scroll_gesture: ScrollGesture,
    drag_anchor: Option<usize>,
    pointer_presses: PointerPresses,
    wrapping: wrapping::Wrapping,
    wrap_active: bool,
    wrap_reveal: Option<(Range<usize>, Scroll)>,
    /// Where the last jump landed, and when: shown again if the imports fold
    /// just after (opening a file folds them once its analysis comes, which
    /// moved the view off what was jumped to).
    landed: Option<(Range<usize>, Scroll, f64)>,
    reveal_again: bool,
    /// The problem F2 went to: its place and message, shown at the caret
    /// while it stays there (IntelliJ's error tooltip).
    pub problem_tip: Option<(usize, String)>,
    search: search::Search,
    indent_job: Option<(
        u64,
        TextSelection,
        background::Job<(BufferEdit, TextSelection)>,
    )>,
    edit_message: Option<String>,
    /// A range another panel points at (Structure's hovered entry), shaded
    /// while it's renewed each pass: its revision, the range, the egui pass.
    pub(crate) peek: Option<(u64, Range<usize>, u64)>,
    /// Editing asked for from outside the keyboard (a context menu's Copy,
    /// Paste…, an editor action from a menu), handled on the next draw as
    /// if typed.
    queued: Vec<Queued>,
    /// Text suggested at the caret, drawn as ghost text: set by whoever
    /// suggests it (`inline_hint`).
    pub inline_hint: Option<InlineHint>,
    /// The language server's inlay hints, set by the host.
    pub inlay_hints: Option<std::sync::Arc<InlayHints>>,
    /// The language server's code lenses (as chips), set by the host.
    pub code_lens: Option<std::sync::Arc<InlayHints>>,
    /// What's become of hints, for `take_inline_events`.
    inline_events: Vec<InlineHintEvent>,
}
enum Queued {
    Event(egui::Event),
    Command(EditorCommand),
}
/// Lock each wheel input to its dominant axis. Keep that choice only for
/// egui's smoothed tail, never across a new independent input.
#[derive(Default)]
struct ScrollGesture {
    axis: Option<usize>,
}
impl ScrollGesture {
    fn multiplier(&mut self, delta: egui::Vec2) -> egui::Vec2 {
        if delta != egui::Vec2::ZERO {
            self.axis = Some(if delta.x.abs() > delta.y.abs() { 0 } else { 1 });
        }
        match self.axis {
            Some(0) => egui::vec2(1.0, 0.0),
            Some(_) => egui::vec2(0.0, 1.0),
            None => egui::Vec2::splat(1.0),
        }
    }
}

#[derive(Default)]
struct PointerPresses {
    last: Option<(egui::Pos2, f64)>,
    count: u8,
}
impl PointerPresses {
    fn press(&mut self, position: egui::Pos2, now: f64, max_delay: f64, max_distance: f32) -> u8 {
        let continues = self.last.is_some_and(|(previous, time)| {
            now - time < max_delay && previous.distance(position) < max_distance
        });
        self.count = if continues { self.count % 3 + 1 } else { 1 };
        self.last = Some((position, now));
        self.count
    }
}
/// A word or character under the pointer.
#[derive(Clone, Debug)]
pub struct SymbolHit {
    pub byte: usize,
    pub range: Range<usize>,
    pub rect: egui::Rect,
}

pub struct EditorOutput {
    /// The word under the pointer (with `language_tools`).
    /// A comparison's action clicked this frame (Stage, Discard, …).
    pub diff_request: Option<diff::DiffRequest>,
    pub diff_controls: Vec<(u64, usize, egui::Rect)>,
    pub hovered_symbol: Option<SymbolHit>,
    /// The character under the pointer (with `language_tools`).
    pub hovered_text: Option<SymbolHit>,
    /// Cmd/Ctrl-click on a word: its byte.
    pub definition_clicked: Option<usize>,
    /// Cmd/Ctrl-click on a web address in the text.
    pub link_clicked: Option<String>,
    /// Ctrl-Space.
    pub completion_requested: bool,
    /// The menu entry accepted (Enter, Tab, click).
    pub completion_accepted: Option<usize>,
    /// It was accepted with Tab: it replaces the rest of the word.
    pub completion_replaces: bool,
    pub completion_rect: Option<egui::Rect>,
    /// Escape closed the menu (or a snippet).
    pub completion_dismissed: bool,
    /// Text typed this frame.
    pub typed: Option<String>,
    pub response: egui::Response,
    pub text_rect: egui::Rect,
    pub caret_rect: egui::Rect,
    pub selection: TextSelection,
    pub revision: u64,
    pub composing: bool,
    pub scroll: egui::Vec2,
    pub rendered_lines: usize,
    pub laid_out_bytes: usize,
    /// A gutter mark clicked this frame: its index in `EditorView::marks`.
    pub mark_clicked: Option<usize>,
    /// The gutter's numbers clicked this frame: a breakpoint to toggle or edit.
    pub breakpoint_clicked: Option<crate::debugging::GutterClick>,
}

/// A mark in the gutter's own column, at a line: what can run there (a green
/// triangle) and how its tests went (a tick or a cross), as IntelliJ's.
#[derive(Clone, Debug, PartialEq)]
pub struct GutterMark {
    pub line: usize,
    pub kind: GutterMarkKind,
    pub tooltip: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GutterMarkKind {
    Run,
    Passed,
    Failed,
    /// IntelliJ's "Is implemented by": an interface, trait or open member.
    Implemented,
    /// A link out (a dependency's page): its `GutterLinks` entry's URL.
    Link,
}

/// On a document: inlay hints of bEd's own (a manifest's newer versions),
/// shown where its language server gives none.
#[derive(Component, Clone, Debug)]
pub struct LocalInlayHints(pub std::sync::Arc<InlayHints>);

/// On a document: links in its gutter, each on a line (a manifest's
/// dependencies, to their pages), set by whoever knows them. A click opens
/// the URL; the tooltip says what it is.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct GutterLinks(pub Vec<GutterLink>);

#[derive(Clone, Debug, PartialEq)]
pub struct GutterLink {
    pub line: usize,
    pub tooltip: String,
    pub url: String,
}
impl Navigation {
    /// Zero-based logical line. Reveal-only preserves the view's caret.
    pub fn scroll_to_line(
        snapshot: &TextSnapshot,
        line: usize,
        reveal: Scroll,
        focus: bool,
    ) -> Result<Self, EditorError> {
        if line >= snapshot.text.line_count() {
            return Err(EditorError("Line is outside the document".into()));
        }
        let byte = snapshot.text.line_start(line);
        Ok(Self {
            revision: snapshot.revision,
            range: byte..byte,
            selection: None,
            reveal,
            focus,
        })
    }
}
impl EditorView {
    /// The caret's ink (and its line number's): bEd's rainbow when it's on,
    /// else the editor scheme's `own` colour, else the accent.
    fn ink(&self, ui: &egui::Ui, motion: MotionPolicy, own: Option<egui::Color32>) -> egui::Color32 {
        match own {
            Some(own) if !(motion.enabled && motion.rainbow) => own,
            _ => bedtime_ui::rainbow_ink(ui, motion),
        }
    }

    pub fn scroll_to_line(
        &mut self,
        snapshot: &TextSnapshot,
        line: usize,
        reveal: Scroll,
        focus: bool,
    ) -> Result<(), EditorError> {
        self.request_navigation(
            snapshot,
            Navigation::scroll_to_line(snapshot, line, reveal, focus)?,
        )
    }
    /// A comparison is shown (folding is off meanwhile).
    fn diff_active(&self) -> bool {
        self.diff.active()
    }
    /// Whether a comparison is set.
    pub fn comparing(&self) -> bool {
        self.diff.active()
    }
    fn prepare_folds(&mut self, snapshot: &TextSnapshot, width: Option<usize>) {
        let wrap = self
            .wrapping
            .index
            .as_ref()
            .filter(|w| width.is_some() && w.snapshot.revision == snapshot.revision);
        self.folding.prepare(
            &snapshot.text,
            wrap,
            self.composition.is_none() && !self.diff_active(),
        );
    }
    /// The diagnostics for the text at `snapshot`: the report itself, or
    /// it moved through the edits since (none when those aren't known).
    fn reconcile_diagnostics(&mut self, session: &dyn TextSession, snapshot: &TextSnapshot) {
        let Some(report) = self.diagnostics.clone() else {
            self.shifted = None;
            return;
        };
        if report.revision == snapshot.revision {
            self.shifted = None;
            return;
        }
        let key = std::sync::Arc::as_ptr(&report) as usize;
        if self
            .shifted
            .as_ref()
            .is_some_and(|(from, at, _)| *from == key && *at == snapshot.revision)
        {
            return;
        }
        let changes = session.changes_since(report.revision).ok().flatten().and_then(|commits| {
            commits.into_iter().try_fold(Vec::new(), |mut all, c| {
                all.extend(c.changes?);
                Some(all)
            })
        });
        self.shifted = changes.map(|changes| {
            let len = snapshot.text.len();
            let items = report
                .items()
                .iter()
                .filter_map(|item| {
                    let mut range = item.range.clone();
                    for change in &changes {
                        range = change.map_position(range.start)..change.map_position(range.end);
                    }
                    let range = range.start.min(len)..range.end.min(len).max(range.start.min(len));
                    // A word that was underlined and is now gone.
                    (range.start < range.end || item.range.is_empty()).then(|| Diagnostic {
                        range,
                        ..item.clone()
                    })
                })
                .collect();
            (
                key,
                snapshot.revision,
                std::sync::Arc::new(Diagnostics::new(snapshot.revision, false, items)),
            )
        });
    }
    /// The diagnostics to draw at `revision`.
    /// Move the caret to the next (or previous) problem, wrapping around:
    /// errors when there are any, as IntelliJ's F2 does, else warnings. Its
    /// message, to show.
    pub fn navigate_problem(
        &mut self,
        snapshot: &TextSnapshot,
        forward: bool,
    ) -> Result<Option<String>, EditorError> {
        let Some(report) = self.drawn_diagnostics(snapshot.revision).cloned() else {
            return Ok(None);
        };
        let errors = report.items().iter().any(|d| d.severity == DiagnosticSeverity::Error);
        let wanted: Vec<_> = report
            .items()
            .iter()
            .filter(|d| {
                if errors {
                    d.severity == DiagnosticSeverity::Error
                } else {
                    d.severity == DiagnosticSeverity::Warning
                }
            })
            .filter(|d| d.range.start <= snapshot.text.len())
            .collect();
        let head = self.selection.head;
        let found = if forward {
            wanted.iter().find(|d| d.range.start > head).or(wanted.first())
        } else {
            wanted.iter().rev().find(|d| d.range.start < head).or(wanted.last())
        };
        let Some(problem) = found else {
            return Ok(None);
        };
        let byte = snapshot.text.clamp_boundary(problem.range.start);
        self.request_navigation(
            snapshot,
            Navigation {
                revision: snapshot.revision,
                range: byte..byte,
                selection: Some(TextSelection::caret(&snapshot.text, byte)?),
                reveal: Scroll::Center,
                focus: true,
            },
        )?;
        self.problem_tip = Some((byte, problem.message.to_string()));
        Ok(Some(problem.message.to_string()))
    }

    /// Where to ask for fixes from `range` (IntelliJ's Alt+Enter): a caret
    /// on a problem asks there; elsewhere on a line with problems, at the
    /// nearest of them (the worst first).
    pub fn fix_range(&self, text: &TextBuffer, revision: u64, range: Range<usize>) -> Range<usize> {
        if !range.is_empty() {
            return range;
        }
        let Some(diagnostics) = self.drawn_diagnostics(revision) else {
            return range;
        };
        let items = diagnostics.items();
        if items.iter().any(|d| d.range.start <= range.start && range.start <= d.range.end) {
            return range;
        }
        let line = text.line_of(range.start);
        items
            .iter()
            .filter(|d| text.line_of(d.range.start) == line || text.line_of(d.range.end) == line)
            .min_by_key(|d| {
                let distance = if range.start < d.range.start {
                    d.range.start - range.start
                } else {
                    range.start.saturating_sub(d.range.end)
                };
                (d.severity as u8, distance)
            })
            .map_or(range, |d| d.range.clone())
    }
    /// Where the language server says code is unused (unused imports, say),
    /// at `revision`.
    pub fn unused_ranges(&self, revision: u64) -> Vec<Range<usize>> {
        self.drawn_diagnostics(revision)
            .map(|diagnostics| {
                diagnostics
                    .items()
                    .iter()
                    .filter(|item| item.unnecessary)
                    .map(|item| item.range.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
    fn drawn_diagnostics(&self, revision: u64) -> Option<&std::sync::Arc<Diagnostics>> {
        match &self.shifted {
            Some((_, at, shifted)) if *at == revision => Some(shifted),
            _ => self.diagnostics.as_ref().filter(|d| d.revision == revision),
        }
    }
    fn reconcile_folds(
        &mut self,
        session: &dyn TextSession,
        snapshot: &TextSnapshot,
    ) -> Result<(), EditorError> {
        self.reconcile_diagnostics(session, snapshot);
        if self.folding.revision() == Some(snapshot.revision) {
            return Ok(());
        }
        if self.folding.collapsed.is_empty() {
            self.folding.reconcile(snapshot, None);
            return Ok(());
        }
        let changes = if let Some(before) = self.folding.revision() {
            session.changes_since(before)?.and_then(|commits| {
                commits.into_iter().try_fold(Vec::new(), |mut all, c| {
                    all.extend(c.changes?);
                    Some(all)
                })
            })
        } else {
            None
        };
        self.folding.reconcile(snapshot, changes.as_deref());
        Ok(())
    }

    /// Diagnostics to underline; `None` removes them. Shown only while the
    /// text is at the report's revision.
    pub fn set_diagnostics(&mut self, report: Option<std::sync::Arc<Diagnostics>>) {
        self.diagnostics = report;
    }
    /// Handle `event` (`Copy`, `Cut`, `Paste(text)`, a key) on the next draw,
    /// as if it were typed.
    pub fn queue_event(&mut self, event: egui::Event) {
        self.queued.push(Queued::Event(event));
    }
    /// Run `command` on the next draw, as if its keys were pressed.
    pub fn queue_command(&mut self, command: EditorCommand) {
        self.queued.push(Queued::Command(command));
    }
    pub fn selection(&self) -> TextSelection {
        self.selection
    }
    /// The carets there are: the primary and the others.
    pub fn caret_count(&self) -> usize {
        1 + self.others.list.len()
    }
    pub fn scroll_offset(&self) -> egui::Vec2 {
        self.scroll
    }
    /// Scroll to `offset` when next drawn, rather than to show what a
    /// navigation asks (going Back to where the view was).
    pub fn restore_scroll(&mut self, offset: egui::Vec2) {
        self.pending_scroll = Some(offset);
    }
    pub fn wrapping_ready(&self) -> bool {
        self.settings.wrap && self.wrap_active
    }
    pub fn search_query(&self) -> Option<&SearchQuery> {
        self.search.open.then_some(&self.search.query)
    }
    pub fn search_match_count(&self) -> Option<usize> {
        self.search
            .results
            .as_ref()
            .filter(|r| {
                self.search.open
                    && r.query == self.search.query
                    && Some(r.revision) == self.observed_revision
            })
            .map(|r| r.count)
    }
    /// Whether the text had the keyboard when last drawn (not the Find
    /// field, a popup, another panel): its commands run only then.
    pub fn has_keyboard(&self) -> bool {
        self.focused
    }
    pub fn is_composing(&self) -> bool {
        self.composition.is_some()
    }
    /// Take a requested navigation's selection now, as the next draw would.
    #[cfg(test)]
    pub(crate) fn settle_navigation(&mut self) {
        if let Some(selection) = self.navigation.take().and_then(|nav| nav.selection) {
            self.clear_others();
            self.selection = selection;
        }
    }
    pub fn request_navigation(
        &mut self,
        snapshot: &TextSnapshot,
        navigation: Navigation,
    ) -> Result<(), EditorError> {
        if self.is_composing() {
            return Err(EditorError("Finish composition before navigating".into()));
        }
        if navigation.revision != snapshot.revision
            || navigation.range.start > navigation.range.end
            || !snapshot.text.is_char_boundary(navigation.range.start)
            || !snapshot.text.is_char_boundary(navigation.range.end)
        {
            return Err(EditorError(
                "Navigation has a stale revision or invalid byte range".into(),
            ));
        }
        if let Some(selection) = navigation.selection {
            TextSelection::new(&snapshot.text, selection.anchor, selection.head)?;
        }
        self.navigation = Some(navigation);
        Ok(())
    }
    fn cancel_composition(&mut self, session: &mut dyn TextSession, id: egui::Id) {
        self.composition = None;
        session.set_composing(id, false);
    }
    fn replace_selection(
        &mut self,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        text: String,
        now: f64,
    ) -> Result<(), EditorError> {
        let range = self.selection.range();
        let head = range.start + text.len();
        session.set_edit_owner(id);
        session.edit(
            snapshot.revision,
            TextEdit {
                range,
                replacement: text,
            },
        )?;
        *snapshot = session.snapshot()?;
        self.selection = TextSelection::caret(&snapshot.text, head)?;
        self.upstream = false;
        self.preferred_column = None;
        self.last_edit = Some(now);
        Ok(())
    }
    fn apply_edit(
        &mut self,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        edit: TextEdit,
        selection: TextSelection,
        now: f64,
    ) -> Result<(), EditorError> {
        self.apply_buffer_edit(
            id,
            session,
            snapshot,
            BufferEdit::new(edit.range, edit.replacement),
            selection,
            now,
        )
    }
    fn apply_buffer_edit(
        &mut self,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        edit: BufferEdit,
        selection: TextSelection,
        now: f64,
    ) -> Result<(), EditorError> {
        session.set_edit_owner(id);
        session.edit_buffer(snapshot.revision, edit)?;
        *snapshot = session.snapshot()?;
        self.selection = TextSelection::new(&snapshot.text, selection.anchor, selection.head)?;
        self.upstream = false;
        self.preferred_column = None;
        self.last_edit = Some(now);
        Ok(())
    }
    fn active_wrap(
        &self,
        snapshot: &TextSnapshot,
        width: Option<usize>,
    ) -> Option<&wrapping::WrapIndex> {
        self.wrapping
            .index
            .as_ref()
            .filter(|index| width.is_some() && index.snapshot.revision == snapshot.revision)
    }
    fn prepare_wrapping(
        &mut self,
        ctx: &egui::Context,
        session: &dyn TextSession,
        snapshot: &TextSnapshot,
        width: Option<usize>,
    ) -> Result<(), EditorError> {
        let changes = if let Some(index) = &self.wrapping.index {
            if index.snapshot.revision != snapshot.revision {
                session
                    .changes_since(index.snapshot.revision)?
                    .and_then(|commits| {
                        commits
                            .into_iter()
                            .try_fold(Vec::new(), |mut changes, commit| {
                                changes.extend(commit.changes?);
                                Some(changes)
                            })
                    })
            } else {
                Some(Vec::new())
            }
        } else {
            None
        };
        self.wrapping
            .prepare(ctx, snapshot, width, changes.as_deref());
        Ok(())
    }
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        session: &mut dyn TextSession,
        motion: MotionPolicy,
    ) -> Result<EditorOutput, EditorError> {
        let mut setup_scope = bedtime_ui::perf::scope("editor: setup");
        let now = ui.input(|i| i.time);
        let mut snapshot = session.snapshot()?;
        if self
            .composition
            .as_ref()
            .is_some_and(|c| c.revision != snapshot.revision)
        {
            ui.label("The document changed during text composition.");
            if ui.button("Discard composition").clicked() {
                self.cancel_composition(session, id);
            } else {
                return Err(EditorError(
                    "Composition retained until explicitly discarded".into(),
                ));
            }
        }
        if let Some(before) = self.observed_revision {
            if before != snapshot.revision {
                self.selection = match self.observed_text.as_ref() {
                    // Replaced whole (reloaded from disk): on its line.
                    Some(old) if replaced_whole(session, before, old.len())? => {
                        selection_by_lines(old, &snapshot.text, self.selection)
                    }
                    _ => map_selection(session, before, &snapshot, self.selection)?,
                };
                session.end_undo_group();
            }
            self.sync_others(session, &snapshot)?;
        } else {
            session.end_undo_group();
        }
        self.prepare_assistance(id, session, &mut snapshot)?;
        self.follow_inline_hint(session, &snapshot);
        if self.settings.change_marks || self.settings.inline_blame {
            self.line_changes.prepare(ui.ctx(), &snapshot);
        }
        if let Some((revision, selection, job)) = &self.indent_job {
            let (revision, selection) = (*revision, *selection);
            match job.poll() {
                Ok(Some((edit, mapped))) => {
                    self.indent_job = None;
                    if revision != snapshot.revision
                        || selection != self.selection
                        || self.settings.read_only
                        || self.navigation.is_some()
                        || self.is_composing()
                    {
                        self.edit_message =
                            Some("Editor changed; indentation was not applied. Try again.".into());
                    } else {
                        session.end_undo_group();
                        let result =
                            self.apply_buffer_edit(id, session, &mut snapshot, edit, mapped, now);
                        session.end_undo_group();
                        if let Err(error) = result {
                            self.edit_message =
                                Some(format!("Indentation was not applied: {error}"));
                        }
                    }
                }
                Err(()) => {
                    self.indent_job = None;
                    self.edit_message =
                        Some("Indentation worker stopped; no changes applied".into());
                }
                _ => {}
            }
        }
        if self.indent_job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing indentation…");
                if ui.button("Cancel indentation").clicked() {
                    self.indent_job = None;
                }
            });
        }
        if let Some(message) = self.edit_message.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.weak(message);
                if ui.button("Dismiss").clicked() {
                    self.edit_message = None;
                }
            });
        }
        self.reconcile_folds(session, &snapshot)?;
        self.search_ui(ui, id, session, &mut snapshot)?;
        let navigation = self.navigation.take();
        if let Some(nav) = &navigation {
            if nav.revision != snapshot.revision {
                return Err(EditorError(
                    "Navigation became stale before presentation".into(),
                ));
            }
            if nav.reveal != Scroll::Top {
                self.folding.reveal(&snapshot.text, &nav.range);
                self.landed = Some((nav.range.clone(), nav.reveal, now));
            }
            if let Some(selection) = nav.selection {
                self.clear_others();
                self.selection = selection;
                self.upstream = false;
            }
            if nav.focus {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            self.preferred_column = None;
            session.end_undo_group();
        }
        if self.last_edit.is_some_and(|time| now - time > 0.65) {
            session.end_undo_group();
            self.last_edit = None;
        }
        let metrics = layout::Metrics::new(ui);
        let available = ui.available_size().max(egui::vec2(1.0, 1.0));
        let gutter_width = if self.settings.line_numbers {
            snapshot.text.line_count().to_string().len().max(2) as f32 * metrics.cell + 8.0
        } else {
            0.0
        };
        let fold_gutter = self.has_syntax && !self.diff_active();
        // Not in a narrow editor, where the code needs the room.
        let minimap_width = if self.settings.minimap && !self.diff_active() && available.x >= 560.0 {
            minimap::WIDTH
        } else {
            0.0
        };
        // A comparison shows old and new line numbers.
        let gutter_width = if self.diff_active() {
            gutter_width * 2.0 + metrics.cell * 2.0
        } else {
            gutter_width
        };
        // The fold column, or (numbers are drawn 7 points in from the right)
        // the same inset on the left as with one.
        // The marks' column (Run, a test's result), as IntelliJ's: after the
        // numbers, before the folds; as wide as a line is tall, at least 18.
        // Kept from the first frame for code that can have them (found a
        // moment after a file opens, they pushed the text right).
        let may_have_marks = matches!(self.language, Some("kotlin" | "java" | "rust" | "scala" | "go" | "python"));
        let marks_width = if self.marks.is_empty() && !may_have_marks || self.diff_active() {
            0.0
        } else {
            (metrics.height + 2.0).max(18.0).round()
        };
        // The change marks' lane, between the marks and the folds, kept
        // while the file has a committed text so nothing shifts as it changes.
        // Kept from the first frame (Git's text comes a moment after a file
        // opens: the lane appearing then pushed the code right).
        let change_marks_lane = if self.settings.change_marks
            && !self.diff_active()
        {
            7.0
        } else {
            0.0
        };
        // Coverage marks, just left of the change marks.
        let coverage_lane = if self.coverage.is_some() && !self.diff_active() {
            5.0
        } else {
            0.0
        };
        let change_lane = change_marks_lane + coverage_lane;
        // Annotate with Git Blame: each line's day and author, left of the
        // numbers.
        let annotation_width = if self.settings.annotate && self.line_changes.has_blame() && !self.diff_active() {
            metrics.cell * 22.0
        } else {
            0.0
        };
        let gutter_width = gutter_width
            + annotation_width
            + marks_width
            + change_lane
            + if fold_gutter {
                14.0
            } else if self.settings.line_numbers && !self.diff_active() {
                7.0
            } else {
                0.0
            };
        let hovered = ui.rect_contains_pointer(ui.available_rect_before_wrap());
        let wheel = if hovered {
            let delta = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|event| {
                        if let egui::Event::MouseWheel {
                            delta, modifiers, ..
                        } = event
                        {
                            Some(if modifiers.shift {
                                egui::vec2(delta.x + delta.y, 0.0)
                            } else {
                                *delta
                            })
                        } else {
                            None
                        }
                    })
                    .fold(egui::Vec2::ZERO, |total, delta| total + delta)
            });
            self.scroll_gesture.multiplier(delta)
        } else {
            egui::Vec2::splat(1.0)
        };
        let restore = self.pending_scroll.take();
        let again = std::mem::take(&mut self.reveal_again)
            .then(|| self.landed.clone())
            .flatten()
            .filter(|(range, _, at)| now - at < 2.0 && range.end <= snapshot.text.len())
            .map(|(range, scroll, _)| (range, scroll));
        let landing_again = again.is_some();
        let mut reveal = navigation
            .as_ref()
            .map(|nav| (nav.range.clone(), nav.reveal))
            .or(again)
            .filter(|_| restore.is_none());
        // A jump (Go to Definition, a usage, Back) lands at once, as
        // IntelliJ's do, and so does landing it again (imports folded under
        // it); following the caret glides, if things move at all.
        let glide = motion.enabled && navigation.is_none() && !landing_again;
        let mut failure = None;
        let mut number_rows = Vec::new();
        let mut historical_numbers = Vec::new();
        let mut diff_request = None;
        let mut diff_controls = Vec::new();
        let mut caret_rect = egui::Rect::NOTHING;
        let mut hovered_symbol = None;
        let mut hovered_text = None;
        let mut color_hits: Vec<colors::Hit> = Vec::new();
        let mut definition_clicked = None;
        let mut link_clicked = None;
        // Sticky scroll's pinned lines (line, screen y), and one clicked.
        let mut sticky_rows: Vec<(usize, f32)> = Vec::new();
        // Wrapped lines' continued rows (their y), for the gutter's marks.
        let mut continued_rows: Vec<f32> = Vec::new();
        let mut occurrence_shown: Option<(String, bool)> = None;
        let mut sticky_clicked = None;
        let mut rendered_lines = 0;
        let mut laid_out_bytes = 0;
        let mut mark_clicked = None;
        let mut breakpoint_clicked = None;
        let mut change_clicked = None;
        // A folded line's " …" clicked: its line, to unfold.
        let mut fold_marker_clicked: Option<usize> = None;
        let mut change_anchor = None;
        // Unnecessary (unused) code, at this revision, drawn faded; and
        // deprecated code, struck through.
        let faded: Vec<(std::ops::Range<usize>, layout::Marked)> = self
            .drawn_diagnostics(snapshot.revision)
            .map(|diagnostics| {
                diagnostics
                    .items()
                    .iter()
                    .flat_map(|item| {
                        [
                            item.unnecessary.then(|| (item.range.clone(), layout::Marked::Unused)),
                            item.deprecated.then(|| (item.range.clone(), layout::Marked::Deprecated)),
                        ]
                    })
                    .flatten()
                    .collect()
            })
            .unwrap_or_default();
        let selection_fill = self
            .syntax_palette
            .selection
            .unwrap_or(ui.visuals().selection.bg_fill);
        let caret_line = snapshot.text.line_of(self.selection.head.min(snapshot.text.len()));
        let blame = self.inline_blame(ui, caret_line, snapshot.revision, now);
        // Doc comments, brackets and conflicts: the analysis', moved through
        // the edits made since it.
        let fact_changes = self.highlight_changes(session, &snapshot).ok().flatten();
        self.facts.update(&snapshot, self.language, self.syntax_highlights.as_ref(), fact_changes.as_deref());
        let mut bracket_inks = if self.settings.rainbow_brackets && self.composition.is_none() {
            self.facts.inks.clone()
        } else {
            std::sync::Arc::default()
        };
        let mut blame_rect = None;
        let (gutter, scroll, map) = ui
            .horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let gutter = ui
                    .allocate_exact_size(
                        egui::vec2(gutter_width, available.y),
                        egui::Sense::hover(),
                    )
                    .0;
                let mut scroll = egui::ScrollArea::new([!self.settings.wrap, true]);
                if self.settings.wrap {
                    // Reset an unwrapped view's offset even while its wrap
                    // index is still being prepared.
                    scroll = scroll.horizontal_scroll_offset(0.0);
                }
                if let Some(offset) = restore {
                    scroll = scroll.scroll_offset(offset);
                }
                let scroll = scroll
                    .id_salt(id.with("scroll"))
                    .wheel_scroll_multiplier(wheel)
                    .auto_shrink([false, false])
                    .max_width((available.x - gutter_width - minimap_width).max(1.0))
                    .max_height(available.y)
                    .scroll_source(egui::scroll_area::ScrollSource {
                        drag: egui::scroll_area::DragScroll::Never,
                        ..Default::default()
                    })
                    .show_viewport(ui, |ui, viewport| {
                        drop(setup_scope.take());
                        let origin = ui.cursor().min;
                        let prepare_scope = bedtime_ui::perf::scope("editor: prepare");
                        let wrap_width = self.settings.wrap.then_some(
                            (((viewport.width() - 16.0) / metrics.cell).floor() as usize).max(8),
                        );
                        if let Err(error) =
                            self.prepare_wrapping(ui.ctx(), session, &snapshot, wrap_width)
                        {
                            failure = Some(error);
                        }
                        {
                            let wrap = self.active_wrap(&snapshot, wrap_width).cloned();
                            self.diff.prepare(ui.ctx(), &snapshot, wrap);
                        }
                        let folds_scope = bedtime_ui::perf::scope("editor: prepare folds");
                        self.prepare_folds(&snapshot, wrap_width);
                        drop(folds_scope);
                        let docs_scope = bedtime_ui::perf::scope("editor: doc comment heights");
                        self.folding.shrinks = self.doc_shrinks(ui, &snapshot, &metrics, wrap_width, viewport);
                        drop(docs_scope);
                        self.folding.animate(
                            &snapshot.text,
                            self.wrapping.index.as_ref().filter(|index| {
                                wrap_width.is_some() && index.snapshot.revision == snapshot.revision
                            }),
                            self.composition.is_none() && !self.diff_active(),
                            now,
                            motion.enabled,
                            ui.ctx(),
                        );
                        let hints_scope = bedtime_ui::perf::scope("editor: hint space");
                        self.folding.display_map.space = self.hint_space(
                            &snapshot.text,
                            self.wrapping.index.as_ref().filter(|index| {
                                wrap_width.is_some() && index.snapshot.revision == snapshot.revision
                            }),
                            snapshot.revision,
                        );
                        drop(hints_scope);
                        let geometry = layout::Geometry {
                            text: &snapshot.text,
                            metrics: &metrics,
                            wrap: self.active_wrap(&snapshot, wrap_width),
                            folds: &self.folding.display_map,
                            diff: self
                                .diff
                                .current(snapshot.revision, self.active_wrap(&snapshot, wrap_width))
                                .filter(|_| self.composition.is_none()),
                        };
                        drop(prepare_scope);
                        let input_scope = bedtime_ui::perf::scope("editor: input");
                        let size = geometry.size(viewport.size());
                        let rect = egui::Rect::from_min_size(origin, size);
                        ui.allocate_rect(rect, egui::Sense::hover());
                        let response = ui.interact(rect, id, egui::Sense::click_and_drag());
                        ui.ctx().register_text_input(id);
                        if response.hovered() {
                            ui.set_cursor_icon(egui::CursorIcon::Text);
                        }
                        // Shift+Alt-drag (or a middle-button drag) selects a box:
                        // one selection per line, between two columns.
                        let box_press = response.hovered()
                            && self.composition.is_none()
                            && ui.input(|i| {
                                i.pointer.primary_pressed() && i.modifiers.alt && i.modifiers.shift
                                    || i.pointer.button_pressed(egui::PointerButton::Middle)
                            });
                        let box_drag = self.box_anchor.is_some()
                            && (response.dragged_by(egui::PointerButton::Primary)
                                || response.dragged_by(egui::PointerButton::Middle));
                        if (box_press || box_drag)
                            && let Some(position) = ui.input(|i| i.pointer.interact_pos())
                        {
                            let geometry = layout::Geometry {
                                text: &snapshot.text,
                                metrics: &metrics,
                                wrap: self.active_wrap(&snapshot, wrap_width),
                                folds: &self.folding.display_map,
                                diff: self.diff.current(
                                    snapshot.revision,
                                    self.active_wrap(&snapshot, wrap_width),
                                ),
                            };
                            let local = position - origin.to_vec2();
                            let hit = geometry.hit(ui, local);
                            let point = (
                                snapshot.text.line_of(hit),
                                ((local.x - 8.0) / metrics.cell).round().max(0.0) as usize,
                            );
                            if box_press {
                                self.cancel_composition(session, id);
                                response.request_focus();
                                session.end_undo_group();
                                self.pointer_presses.last = None;
                                self.box_anchor = Some(point);
                            }
                            if let Some(anchor) = self.box_anchor {
                                self.select_box(&snapshot, anchor, point);
                                reveal = Some((hit..hit, Scroll::Minimal));
                            }
                        }
                        if ui.input(|i| i.pointer.any_released()) {
                            self.doc_selecting = false;
                            self.box_anchor = None;
                            self.diff.selecting = false;
                        }
                        let pressed = ui.input(|i| i.pointer.primary_pressed());
                        // A conflict's Accept chip: that side kept (one
                        // undoable edit), the press taken.
                        let chip = (response.hovered() && pressed && !box_press)
                            .then(|| ui.input(|i| i.pointer.interact_pos()))
                            .flatten()
                            .and_then(|p| self.conflict_chips.iter().find(|(rect, ..)| rect.contains(p)).cloned());
                        if let Some((_, range, replacement)) = &chip
                            && range.end <= snapshot.text.len()
                            && let Ok(caret) = TextSelection::caret(&snapshot.text, range.start)
                        {
                            self.cancel_composition(session, id);
                            response.request_focus();
                            session.end_undo_group();
                            let _ = self.apply_edit(
                                id,
                                session,
                                &mut snapshot,
                                TextEdit {
                                    range: range.clone(),
                                    replacement: replacement.clone(),
                                },
                                caret,
                                now,
                            );
                            session.end_undo_group();
                            self.conflict_chips.clear();
                        }
                        let pressed = pressed && chip.is_none();
                        // An inlay hint double-clicked: its text put in the
                        // code (a type written out), as IntelliJ's.
                        let double = ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
                        let hint = (response.hovered() && double)
                            .then(|| ui.input(|i| i.pointer.interact_pos()))
                            .flatten()
                            .and_then(|p| self.inlay_chips.iter().find(|(rect, ..)| rect.contains(p)).copied())
                            .and_then(|(_, line, index)| {
                                let hints = self.inlay_hints.clone()?;
                                if line >= snapshot.text.line_count() {
                                    return None;
                                }
                                let range = snapshot.text.line_range(line);
                                let content = snapshot.text.range_text(range.clone());
                                let (at, inserted) = hints.insert(&content, index)?.clone();
                                let first = range.start + (content.len() - content.trim_start().len());
                                let byte = (first + at).min(range.end);
                                snapshot.text.is_char_boundary(byte).then_some((byte, inserted))
                            });
                        if let Some((byte, inserted)) = hint
                            && let Ok(caret) = TextSelection::caret(&snapshot.text, byte)
                        {
                            session.end_undo_group();
                            let _ = self.apply_edit(
                                id,
                                session,
                                &mut snapshot,
                                TextEdit {
                                    range: byte..byte,
                                    replacement: inserted,
                                },
                                caret,
                                now,
                            );
                            session.end_undo_group();
                            self.inlay_chips.clear();
                        }
                        // In a rendered doc comment: select its text, the
                        // caret staying where it is.
                        let doc_press = (response.hovered() && pressed && !box_press)
                            .then(|| ui.input(|i| i.pointer.interact_pos()))
                            .flatten()
                            .and_then(|p| {
                                self.docs_text
                                    .iter()
                                    .find(|d| d.area.contains(p))
                                    .map(|d| (d.line, d.galley.clone(), p, p - d.at))
                            });
                        if let Some((line, galley, position, local)) = &doc_press {
                            self.cancel_composition(session, id);
                            response.request_focus();
                            let clicks = ui.ctx().options(|options| {
                                self.pointer_presses.press(
                                    *position,
                                    now,
                                    options.input_options.max_double_click_delay,
                                    options.input_options.max_click_dist,
                                )
                            });
                            let at = galley.cursor_from_pos(*local).index.0;
                            let range = match clicks {
                                3 => 0..galley.text().chars().count(),
                                2 => docs::word_at(galley.text(), at),
                                _ => at..at,
                            };
                            let anchor = match self.doc_selection {
                                Some(s) if s.line == *line && clicks == 1 && ui.input(|i| i.modifiers.shift) => s.anchor,
                                _ => range.start,
                            };
                            self.doc_selection = Some(docs::DocSelection { line: *line, anchor, head: range.end });
                            self.doc_selecting = true;
                            self.diff.deselect();
                        } else if response.hovered() && pressed {
                            self.doc_selection = None;
                        }
                        if response.hovered()
                            && pressed
                            && doc_press.is_none()
                            && !box_press
                            && !(self.language_tools && ui.input(|i| i.modifiers.command))
                        {
                            self.cancel_composition(session, id);
                            response.request_focus();
                            let position = ui.input(|i| i.pointer.interact_pos()).unwrap();
                            let clicks = ui.ctx().options(|options| {
                                self.pointer_presses.press(
                                    position,
                                    now,
                                    options.input_options.max_double_click_delay,
                                    options.input_options.max_click_dist,
                                )
                            });
                            let geometry = layout::Geometry {
                                text: &snapshot.text,
                                metrics: &metrics,
                                wrap: self.active_wrap(&snapshot, wrap_width),
                                folds: &self.folding.display_map,
                                diff: self
                                    .diff
                                    .current(
                                        snapshot.revision,
                                        self.active_wrap(&snapshot, wrap_width),
                                    )
                                    .filter(|_| self.composition.is_none()),
                            };
                            let local = position - origin.to_vec2();
                            let hit = geometry.hit(ui, local);
                            let upstream = geometry.visual_row(hit)
                                > (((local.y - 6.0) / metrics.height).floor().max(0.0) as usize);
                            // On a comparison's old lines: select their text
                            // (to copy), leaving the caret where it is.
                            let caret = TextSelection {
                                anchor: self.selection.head,
                                head: self.selection.head,
                            };
                            let old = geometry.diff.and_then(|projection| {
                                projection.press(
                                    ui,
                                    &metrics,
                                    local,
                                    clicks,
                                    self.diff
                                        .selection
                                        .as_ref()
                                        .filter(|_| ui.input(|i| i.modifiers.shift)),
                                    caret,
                                )
                            });
                            session.end_undo_group();
                            self.preferred_column = None;
                            if let Some(old) = old {
                                self.clear_others();
                                self.selection = caret;
                                self.diff.selection = Some(old);
                                self.diff.selecting = true;
                            } else {
                                self.diff.deselect();
                                self.upstream = upstream;
                                // Alt-click adds a caret (or removes one); other
                                // clicks leave just the primary.
                                let alt = ui.input(|i| i.modifiers.alt);
                                if alt {
                                    if let Err(error) = self.sync_others(&*session, &snapshot) {
                                        failure = Some(error);
                                    }
                                } else {
                                    self.clear_others();
                                }
                                if clicks == 3 {
                                    let range =
                                        snapshot.text.line_range(snapshot.text.line_of(hit));
                                    self.selection = TextSelection {
                                        anchor: range.start,
                                        head: range.end,
                                    };
                                } else if clicks == 2 {
                                    let range = word_range(&snapshot.text, hit);
                                    self.selection = TextSelection {
                                        anchor: range.start,
                                        head: range.end,
                                    };
                                } else if ui.input(|i| i.modifiers.shift) {
                                    self.selection.head = hit;
                                } else if alt {
                                    self.toggle_caret(snapshot.revision, hit);
                                } else {
                                    self.selection = TextSelection {
                                        anchor: hit,
                                        head: hit,
                                    };
                                }
                                self.drag_anchor = Some(self.selection.anchor);
                                self.selection =
                                    self.select_through_folds(&snapshot.text, self.selection);
                            }
                        }
                        // A right-click outside the selection moves the caret
                        // there first, so a context menu acts where you clicked.
                        if response.hovered()
                            && ui.input(|i| i.pointer.secondary_pressed())
                            && self.composition.is_none()
                            && let Some(position) = ui.input(|i| i.pointer.interact_pos())
                        {
                            let geometry = layout::Geometry {
                                text: &snapshot.text,
                                metrics: &metrics,
                                wrap: self.active_wrap(&snapshot, wrap_width),
                                folds: &self.folding.display_map,
                                diff: self
                                    .diff
                                    .current(
                                        snapshot.revision,
                                        self.active_wrap(&snapshot, wrap_width),
                                    )
                                    .filter(|_| self.composition.is_none()),
                            };
                            let hit = geometry.hit(ui, position - origin.to_vec2());
                            // On old lines with some selected: the menu is
                            // about those.
                            let on_old = self.diff.selected_text(snapshot.revision).is_some()
                                && geometry.diff.is_some_and(|projection| {
                                    let y = (position - origin.to_vec2()).y - 6.0;
                                    projection
                                        .chunk(geometry.row_at(y / metrics.height))
                                        .is_some()
                                });
                            let selected = self.selection.range();
                            if !on_old
                                && (!(selected.start..=selected.end).contains(&hit)
                                    || selected.is_empty())
                            {
                                self.diff.deselect();
                                session.end_undo_group();
                                self.preferred_column = None;
                                self.clear_others();
                                self.selection = TextSelection {
                                    anchor: hit,
                                    head: hit,
                                };
                            }
                            response.request_focus();
                        }
                        if self.doc_selecting
                            && response.dragged_by(egui::PointerButton::Primary)
                            && let Some(position) = ui.input(|i| i.pointer.interact_pos())
                            && let Some(selection) = self.doc_selection
                            && let Some(doc) = self.docs_text.iter().find(|d| d.line == selection.line)
                        {
                            let head = doc.galley.cursor_from_pos(position - doc.at).index.0;
                            self.doc_selection = Some(docs::DocSelection { head, ..selection });
                        }
                        if response.dragged_by(egui::PointerButton::Primary)
                            && !self.doc_selecting
                            && self.box_anchor.is_none()
                            && !(self.language_tools && ui.input(|i| i.modifiers.command))
                        {
                            self.pointer_presses.last = None;
                            if let Some(position) = ui.input(|i| i.pointer.interact_pos()) {
                                let geometry = layout::Geometry {
                                    text: &snapshot.text,
                                    metrics: &metrics,
                                    wrap: self.active_wrap(&snapshot, wrap_width),
                                    folds: &self.folding.display_map,
                                    diff: self
                                        .diff
                                        .current(
                                            snapshot.revision,
                                            self.active_wrap(&snapshot, wrap_width),
                                        )
                                        .filter(|_| self.composition.is_none()),
                                };
                                let local = position - origin.to_vec2();
                                let hit = geometry.hit(ui, local);
                                let upstream = geometry.visual_row(hit)
                                    > (((local.y - 6.0) / metrics.height).floor().max(0.0)
                                        as usize);
                                // A drag begun on old lines selects within them.
                                let old_head = self
                                    .diff
                                    .selection
                                    .as_ref()
                                    .filter(|_| self.diff.selecting)
                                    .map(|old| {
                                        geometry.diff.and_then(|projection| {
                                            projection.drag(ui, &metrics, old, local)
                                        })
                                    });
                                if let Some(head) = old_head {
                                    if let (Some(head), Some(old)) =
                                        (head, self.diff.selection.as_mut())
                                    {
                                        old.head = head;
                                    }
                                } else {
                                    self.upstream = upstream;
                                    self.selection = self.select_through_folds(
                                        &snapshot.text,
                                        TextSelection {
                                            anchor: self
                                                .drag_anchor
                                                .unwrap_or(self.selection.anchor),
                                            head: hit,
                                        },
                                    );
                                    reveal = Some((hit..hit, Scroll::Minimal));
                                }
                            }
                        }
                        self.diff.keep_selection(self.selection, self.has_others());
                        let focused =
                            response.has_focus() && ui.input(|i| i.focused) && ui.is_enabled();
                        if !focused && self.composition.is_some() {
                            self.cancel_composition(session, id);
                        }
                        if focused {
                            self.lock_focus(ui, id);
                            let queued = std::mem::take(&mut self.queued);
                            for queued in &queued {
                                let handled = match queued {
                                    Queued::Event(event)
                                        if self.old_lines_event(ui, event, snapshot.revision)
                                            || self.doc_text_event(ui, event) =>
                                    {
                                        Ok(false)
                                    }
                                    Queued::Event(event) => self.handle_event(
                                        ui,
                                        id,
                                        session,
                                        &mut snapshot,
                                        event,
                                        now,
                                        (viewport.height() / metrics.height).max(1.0) as usize,
                                    ),
                                    Queued::Command(command) => self.run_command(
                                        ui,
                                        id,
                                        session,
                                        &mut snapshot,
                                        *command,
                                        now,
                                    ),
                                };
                                match handled {
                                    Ok(true) => {
                                        reveal = Some((
                                            self.selection.head..self.selection.head,
                                            Scroll::Minimal,
                                        ))
                                    }
                                    Ok(false) => {}
                                    Err(error) => failure = Some(error),
                                }
                            }
                            let events = ui.input(|input| input.events.clone());
                            let mut consumed = Vec::new();
                            for (index, event) in events.iter().enumerate() {
                                if self.old_lines_event(ui, event, snapshot.revision) || self.doc_text_event(ui, event) {
                                    consumed.push(index);
                                    continue;
                                }
                                match self.handle_event(
                                    ui,
                                    id,
                                    session,
                                    &mut snapshot,
                                    event,
                                    now,
                                    (viewport.height() / metrics.height).max(1.0) as usize,
                                ) {
                                    Ok(handled) => {
                                        if handled {
                                            consumed.push(index);
                                            reveal = Some((
                                                self.selection.head..self.selection.head,
                                                Scroll::Minimal,
                                            ));
                                        }
                                    }
                                    Err(error) => {
                                        consumed.push(index);
                                        failure = Some(error);
                                        break;
                                    }
                                }
                            }
                            ui.input_mut(|input| {
                                let mut index = 0;
                                input.events.retain(|_| {
                                    let keep = !consumed.contains(&index);
                                    index += 1;
                                    keep
                                });
                            });
                            // What the events changed (carets added) counts next frame.
                            self.lock_focus(ui, id);
                        }
                        if self.focused && !focused {
                            session.end_undo_group();
                        }
                        self.focused = focused;
                        self.diff.keep_selection(self.selection, self.has_others());
                        let old_selected = self.diff.selected(snapshot.revision);
                        if let Err(error) = self.sync_others(session, &snapshot) {
                            failure = Some(error);
                        }
                        drop(input_scope);
                        let decorations_scope = bedtime_ui::perf::scope("editor: brackets, occurrences");
                        let bracket_pair = if self.composition.is_none() {
                            self.bracket_pair(&snapshot)
                        } else {
                            None
                        };
                        let pass = ui.ctx().cumulative_pass_nr();
                        let peek = self
                            .peek
                            .clone()
                            .filter(|(revision, _, at)| {
                                *revision == snapshot.revision && at + 1 >= pass
                            })
                            .map(|(_, range, _)| range);
                        let occurrence =
                            if self.composition.is_none() && self.settings.highlight_occurrences {
                                self.occurrence(&snapshot)
                            } else {
                                None
                            };
                        occurrence_shown = occurrence.clone();
                        drop(decorations_scope);
                        let _paint_scope = bedtime_ui::perf::scope("editor: paint");
                        let (display, selection) = if let Some(composition) = &self.composition {
                            let mut display = snapshot.text.clone();
                            BufferEdit::new(
                                composition.selection.range(),
                                composition.text.as_str(),
                            )
                            .apply(&mut display)
                            .expect("Validated draft range");
                            let head = composition.selection.range().start + composition.text.len();
                            (display, TextSelection { anchor: head, head })
                        } else {
                            (snapshot.text.clone(), self.selection)
                        };
                        if let Err(error) =
                            self.prepare_wrapping(ui.ctx(), session, &snapshot, wrap_width)
                        {
                            failure = Some(error);
                        }
                        self.reconcile_folds(session, &snapshot)
                            .unwrap_or_else(|error| failure = Some(error));
                        if let Some((range, _)) = &reveal {
                            self.folding.reveal(&snapshot.text, range);
                        }
                        let highlight_changes = self
                            .highlight_changes(session, &snapshot)
                            .unwrap_or_else(|error| {
                                failure = Some(error);
                                None
                            });
                        // A keystroke this frame made a new revision: the
                        // facts follow it.
                        self.facts.update(
                            &snapshot,
                            self.language,
                            self.syntax_highlights.as_ref(),
                            highlight_changes.as_deref(),
                        );
                        if self.settings.rainbow_brackets && self.composition.is_none() {
                            bracket_inks = self.facts.inks.clone();
                        }
                        let active_wrap = self.wrapping.index.as_ref().filter(|index| {
                            wrap_width.is_some() && index.snapshot.revision == snapshot.revision
                        });
                        let draft_wrap = if let (Some(index), Some(composition)) =
                            (active_wrap, &self.composition)
                        {
                            let mut draft = index.clone();
                            let change = TextDelta {
                                range: composition.selection.range(),
                                inserted_bytes: composition.text.len(),
                            };
                            draft
                                .update(
                                    TextSnapshot {
                                        revision: snapshot.revision,
                                        text: display.clone(),
                                    },
                                    &[change],
                                )
                                .then_some(draft)
                        } else {
                            None
                        };
                        let wrap = if self.composition.is_some() {
                            draft_wrap.as_ref()
                        } else {
                            active_wrap
                        };
                        self.folding.prepare(
                            &display,
                            wrap,
                            self.composition.is_none() && !self.diff_active(),
                        );
                        self.folding.animate(
                            &display,
                            wrap,
                            self.composition.is_none() && !self.diff_active(),
                            now,
                            motion.enabled,
                            ui.ctx(),
                        );
                        self.folding.display_map.space =
                            self.hint_space(&display, wrap, snapshot.revision);
                        let wrapped = wrap.is_some();
                        let geometry = layout::Geometry {
                            text: &display,
                            metrics: &metrics,
                            wrap,
                            folds: &self.folding.display_map,
                            diff: self
                                .diff
                                .current(snapshot.revision, self.active_wrap(&snapshot, wrap_width))
                                .filter(|_| self.composition.is_none()),
                        };
                        // Over a comparison's old lines (or its buttons) there's no
                        // document text to ask about.
                        let on_document = |pointer: egui::Pos2| {
                            geometry.diff.is_none_or(|projection| {
                                let y = (pointer - origin.to_vec2()).y - 6.0;
                                let row = geometry.row_at(y / metrics.height);
                                matches!(projection.row(row), diff::Row::Document(_))
                            })
                        };
                        // A web address under the pointer with Cmd/Ctrl held:
                        // underlined, and a click opens it.
                        let mut on_link = false;
                        if self.composition.is_none()
                            && response.hovered()
                            && ui.input(|i| i.modifiers.command)
                            && let Some(pointer) = ui.input(|i| i.pointer.hover_pos())
                            && on_document(pointer)
                        {
                            let local = pointer - origin.to_vec2();
                            let byte = geometry.hit(ui, local).min(display.len());
                            let line = display.line_range(display.line_of(byte));
                            let row_text = display.slice(line.clone()).to_string();
                            if let Some(found) = url_at(&row_text, byte - line.start) {
                                let range = line.start + found.start..line.start + found.end;
                                let start = geometry.caret(range.start).translate(origin.to_vec2());
                                let end = geometry.caret(range.end).translate(origin.to_vec2());
                                hovered_symbol = Some(SymbolHit {
                                    byte,
                                    range: range.clone(),
                                    rect: start.union(end),
                                });
                                ui.set_cursor_icon(egui::CursorIcon::PointingHand);
                                if response.clicked() {
                                    link_clicked = Some(row_text[found].to_owned());
                                }
                                on_link = true;
                            }
                        }
                        // Cmd/Ctrl over a reference in a rendered doc comment
                        // (`[initialEpochDay]`): to its definition, as on its
                        // source.
                        if self.language_tools
                            && !on_link
                            && self.composition.is_none()
                            && response.hovered()
                            && ui.input(|i| i.modifiers.command)
                            && let Some(pointer) = ui.input(|i| i.pointer.hover_pos())
                            && let Some(doc) = self.docs_text.iter().find(|d| d.area.contains(pointer))
                        {
                            on_link = true;
                            let link = self.doc_style(ui, &metrics).link;
                            if let Some(byte) = self.doc_reference(&display, doc, pointer - doc.at, link) {
                                ui.set_cursor_icon(egui::CursorIcon::PointingHand);
                                if response.clicked() {
                                    definition_clicked = Some(byte);
                                }
                            }
                        }
                        if self.language_tools
                            && !on_link
                            && self.composition.is_none()
                            && response.hovered()
                            && let Some(pointer) = ui.input(|i| i.pointer.hover_pos())
                            && on_document(pointer)
                        {
                            let local = pointer - origin.to_vec2();
                            let mut byte = geometry.hit(ui, local);
                            if geometry.caret(byte).left() > local.x && byte > 0 {
                                byte = display.previous_grapheme(byte);
                            }
                            if byte < display.len()
                                && byte < display.line_range(display.line_of(byte)).end
                                && local.x >= 8.0
                                && (geometry.caret(byte).top()..geometry.caret(byte).bottom())
                                    .contains(&local.y)
                            {
                                let end = display.next_grapheme(byte);
                                let start_rect = geometry.caret(byte).translate(origin.to_vec2());
                                let end_rect = geometry.caret(end).translate(origin.to_vec2());
                                hovered_text = Some(SymbolHit {
                                    byte,
                                    range: byte..end,
                                    rect: start_rect.union(end_rect),
                                });
                            }
                            let range = word_range(&display, byte);
                            if byte < display.len()
                                && class(&display, byte) == 1
                                && !range.is_empty()
                                && local.x >= 8.0
                                && (geometry.caret(byte).top()..geometry.caret(byte).bottom())
                                    .contains(&local.y)
                            {
                                let start = geometry.caret(range.start).translate(origin.to_vec2());
                                let end = geometry.caret(range.end).translate(origin.to_vec2());
                                let rect = if start.top() == end.top() {
                                    start.union(end).expand2(egui::vec2(1.0, 0.0))
                                } else {
                                    egui::Rect::from_min_size(
                                        pointer,
                                        egui::vec2(metrics.cell, metrics.height),
                                    )
                                };
                                hovered_symbol = Some(SymbolHit { byte, range, rect });
                                if ui.input(|i| i.modifiers.command) {
                                    ui.set_cursor_icon(egui::CursorIcon::PointingHand);
                                    if response.clicked() {
                                        definition_clicked = Some(byte);
                                    }
                                }
                            }
                        }
                        // The horizontal parent layout advances the cursor past
                        // the canvas. Extend from its origin after edits instead
                        // of reserving another canvas at that cursor.
                        ui.expand_to_include_rect(egui::Rect::from_min_size(
                            origin,
                            geometry.size(viewport.size()),
                        ));
                        let clip = ui.clip_rect();
                        let painter = ui.painter().with_clip_rect(clip);
                        let mut paint_part = bedtime_ui::perf::scope("paint: margin, carets, guides");
                        // The right margin's guide (not while wrapping, where
                        // lines end at the editor's width).
                        if let Some(column) = self.settings.right_margin.filter(|_| !self.settings.wrap) {
                            let x = (origin.x + 8.0 + column as f32 * metrics.cell).round() + 0.5;
                            // Plainly visible, as IntelliJ's, without
                            // competing with the code.
                            painter.vline(
                                x,
                                clip.y_range(),
                                egui::Stroke::new(
                                    1.0,
                                    self.syntax_palette
                                        .indent_guide_selected
                                        .lerp_to_gamma(self.syntax_palette.indent_guide, 0.35),
                                ),
                            );
                        }
                        let first = geometry.row_at((viewport.top() - 6.0) / metrics.height);
                        let last = (geometry.row_at((viewport.bottom() + 6.0) / metrics.height)
                            + 2)
                        .min(geometry.rows());
                        let first_cell =
                            ((viewport.left() - 8.0) / metrics.cell).floor().max(0.0) as usize;
                        let last_cell =
                            ((viewport.right() + 8.0) / metrics.cell).ceil().max(1.0) as usize + 4;
                        let mut local_caret = geometry.caret_for(selection.head, self.upstream);
                        let caret_row = geometry.visual_row_for(selection.head, self.upstream);
                        // The other carets (not while composing, which shifts
                        // the text they'd be drawn in).
                        let others: Vec<TextSelection> = if self.composition.is_none() {
                            self.others
                                .list
                                .iter()
                                .map(|other| other.selection)
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let mut selected_ranges: Vec<Range<usize>> = others
                            .iter()
                            .map(|other| other.range())
                            .chain([selection.range()])
                            .collect();
                        selected_ranges.sort_by_key(|range| (range.start, range.end));
                        let mut other_carets: Vec<(usize, usize)> = others
                            .iter()
                            .map(|other| (geometry.visual_row_for(other.head, false), other.head))
                            .collect();
                        other_carets.sort_unstable();
                        let mut other_caret_rects = Vec::new();
                        // Indent guides: one each indent level left of a line's
                        // text (a blank line takes its neighbours'), the
                        // caret's block's drawn brighter, as IntelliJ's.
                        let guide_unit = match self.settings.indentation {
                            Indentation::TwoSpaces => 2,
                            Indentation::EightSpaces => 8,
                            Indentation::Tabs | Indentation::FourSpaces => 4,
                        };
                        let guide_text = &snapshot.text;
                        let guide_block = (self.composition.is_none() && geometry.diff.is_none())
                            .then(|| self.enclosing_block(&snapshot, self.selection.head))
                            .flatten()
                            .map(|(open, close)| {
                                let open_line = guide_text.line_of(open);
                                (
                                    open_line,
                                    guide_text.line_of(close),
                                    line_indent(guide_text, open_line).unwrap_or(0),
                                )
                            });
                        let bracket_rows: Vec<(usize, usize)> = bracket_pair
                            .into_iter()
                            .flat_map(|(a, b)| [a, b])
                            .map(|byte| (geometry.visual_row_for(byte, false), byte))
                            .collect();
                        paint_part.next("paint: rows");
                        // The lines a rendered doc comment is drawn over: their
                        // source isn't drawn under it (it showed through the
                        // comment's background, with the panels see-through).
                        let under_docs: Vec<(usize, usize)> = if self.settings.render_docs
                            && geometry.diff.is_none()
                            && self.composition.is_none()
                        {
                            // From this revision's blocks (found now if need
                            // be): the heights may be of the text before a
                            // keystroke this frame took, and without them the
                            // source showed under every comment for a frame.
                            refresh_doc_blocks(&mut self.doc_blocks, &self.facts, self.language, &snapshot);
                            self.doc_blocks
                                .as_ref()
                                .filter(|(revision, _)| *revision == snapshot.revision)
                                .map(|(_, blocks)| {
                                    blocks
                                        .iter()
                                        .map(|block| (display.line_of(block.start), display.line_of(block.end)))
                                        .filter(|(line, _)| {
                                            !self.raw_docs.contains(line)
                                                && !self.folding.collapsed_at(&display, *line)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        self.line_cache.begin(layout::LineContext {
                            text: display.clone(),
                            observation: self.syntax_highlights.clone(),
                            changes: highlight_changes.clone(),
                            palette: self.syntax_palette.clone(),
                            marked: faded.clone(),
                            brackets: bracket_inks.clone(),
                            interfaces: self.interfaces.clone(),
                            font: metrics.font.clone(),
                            color: ui.visuals().text_color(),
                            wrapped: geometry.wrap.is_some(),
                            pixels_per_point: ui.ctx().pixels_per_point(),
                            atlas: layout::atlas_probe(ui, &metrics.font),
                        });
                        for row in first..last {
                            if let Some(projection) = geometry.diff {
                                let y = origin.y + 6.0 + geometry.row_y(row) * metrics.height;
                                match projection.row(row) {
                                    diff::Row::Control(chunk) => {
                                        let rect = egui::Rect::from_min_size(
                                            egui::pos2(origin.x + 8.0, y),
                                            egui::vec2(viewport.width().max(160.0), metrics.height),
                                        );
                                        let mut controls = ui.new_child(
                                            egui::UiBuilder::new()
                                                .id_salt((id, "diff", chunk))
                                                .max_rect(rect)
                                                .layout(egui::Layout::left_to_right(
                                                    egui::Align::Center,
                                                )),
                                        );
                                        controls.spacing_mut().interact_size.y = metrics.height;
                                        for action in &self.diff.actions {
                                            let response = controls.add_enabled(
                                                action.enabled,
                                                egui::Button::new(&action.label).small(),
                                            );
                                            // A button, not text: the editor's
                                            // I-beam showed over it.
                                            let response = if action.enabled {
                                                response.on_hover_cursor(egui::CursorIcon::PointingHand)
                                            } else {
                                                response
                                            };
                                            diff_controls.push((action.id, chunk, response.rect));
                                            if response.clicked() {
                                                diff_request = Some(diff::DiffRequest {
                                                    action: action.id,
                                                    comparison: projection.comparison,
                                                    revision: projection.revision,
                                                    range: projection.ranges[chunk].clone(),
                                                });
                                            }
                                        }
                                        continue;
                                    }
                                    diff::Row::Historical(old_row) => {
                                        let segment = projection.historical_segment(old_row);
                                        let line = projection.historical_line(
                                            ui,
                                            &metrics,
                                            &segment,
                                            first_cell..last_cell,
                                        );
                                        painter.rect_filled(
                                            egui::Rect::from_min_max(
                                                egui::pos2(clip.left(), y),
                                                egui::pos2(clip.right(), y + metrics.height),
                                            ),
                                            0.0,
                                            self.syntax_palette.diff_deleted.unwrap_or_else(|| {
                                                ui.visuals().error_fg_color.gamma_multiply(0.12)
                                            }),
                                        );
                                        if let Some((chunk, selected)) = &old_selected
                                            && projection.chunk(row) == Some(*chunk)
                                            && !selected.is_empty()
                                            && selected.start <= segment.bytes.end
                                            && selected.end >= segment.bytes.start
                                        {
                                            let left =
                                                line.x_at(selected.start.max(segment.bytes.start));
                                            let right = if selected.end > segment.bytes.end {
                                                viewport.right().max(line.right())
                                            } else {
                                                line.x_at(selected.end)
                                            };
                                            painter.rect_filled(
                                                egui::Rect::from_min_max(
                                                    egui::pos2(origin.x + 8.0 + left, y),
                                                    egui::pos2(
                                                        origin.x + 8.0 + right,
                                                        y + metrics.height,
                                                    ),
                                                ),
                                                0.0,
                                                selection_fill,
                                            );
                                        }
                                        painter.galley(
                                            egui::pos2(origin.x + 8.0 + line.left(), y),
                                            line.galley.clone(),
                                            ui.visuals().text_color(),
                                        );
                                        if segment.part == 0 {
                                            historical_numbers.push((segment.line, y));
                                        }
                                        rendered_lines += 1;
                                        laid_out_bytes += line.source_bytes;
                                        continue;
                                    }
                                    diff::Row::Document(_) => {}
                                }
                            }
                            let segment = geometry.segment(row);
                            let line = self.line_cache.line(&geometry, row, first_cell..last_cell, || {
                                let _scope = bedtime_ui::perf::scope("editor: lines laid out");
                                let mut line = geometry.line(ui, row, first_cell..last_cell);
                                if let (Some(observation), Some(changes)) =
                                    (&self.syntax_highlights, &highlight_changes)
                                {
                                    line.apply_syntax(
                                        ui,
                                        &metrics,
                                        observation,
                                        changes,
                                        &self.syntax_palette,
                                        &faded,
                                        &bracket_inks,
                                        &self.interfaces,
                                    );
                                }
                                line
                            });
                            laid_out_bytes += line.source_bytes;
                            rendered_lines += 1;
                            let y = origin.y + 6.0 + geometry.row_y(row) * metrics.height;
                            if segment.part > 0 && self.settings.wrap_marks {
                                continued_rows.push(y);
                            }
                            if segment.part == 0 {
                                number_rows.push((
                                    segment.line,
                                    y,
                                    geometry.row_height(row) * metrics.height,
                                ));
                            }
                            if let Some(projection) = geometry.diff {
                                if projection.old_line(segment.line).is_none() {
                                    painter.rect_filled(
                                        egui::Rect::from_min_max(
                                            egui::pos2(clip.left(), y),
                                            egui::pos2(clip.right(), y + metrics.height),
                                        ),
                                        0.0,
                                        self.syntax_palette.diff_inserted.unwrap_or_else(|| {
                                            egui::Color32::from_rgb(70, 180, 90).gamma_multiply(0.12)
                                        }),
                                    );
                                }
                            }
                            let row_height = geometry.row_height(row) * metrics.height;
                            // The caret's line, highlighted behind its text.
                            if segment.line == caret_line && geometry.diff.is_none() {
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(clip.left(), y),
                                        egui::pos2(clip.right(), y + row_height),
                                    ),
                                    0.0,
                                    self.syntax_palette.current_line,
                                );
                            }
                            crate::debugging::line_background(
                                ui,
                                &painter,
                                egui::Rect::from_min_max(
                                    egui::pos2(clip.left(), y),
                                    egui::pos2(clip.right(), y + row_height),
                                ),
                                segment.line,
                                &self.debug,
                            );
                            if let Some(peek) = &peek
                                && segment.bytes.start < peek.end
                                && segment.bytes.end >= peek.start
                            {
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(clip.left(), y),
                                        egui::pos2(clip.right(), y + row_height),
                                    ),
                                    0.0,
                                    ui.visuals().selection.bg_fill.gamma_multiply(0.22),
                                );
                            }
                            let painter =
                                painter.with_clip_rect(clip.intersect(egui::Rect::from_min_max(
                                    egui::pos2(clip.left(), y),
                                    egui::pos2(clip.right(), y + row_height),
                                )));
                            if geometry.diff.is_none() && segment.part == 0 {
                                let indent = line_indent(guide_text, segment.line)
                                    .unwrap_or_else(|| blank_line_indent(guide_text, segment.line));
                                let mut level = 0;
                                while level < indent {
                                    let selected = guide_block.is_some_and(|(open, close, column)| {
                                        column == level && segment.line > open && segment.line < close
                                    });
                                    let color = if selected {
                                        self.syntax_palette.indent_guide_selected
                                    } else {
                                        self.syntax_palette.indent_guide
                                    };
                                    let x = (origin.x + 8.0 + level as f32 * metrics.cell).round() + 0.5;
                                    painter.vline(
                                        x,
                                        egui::Rangef::new(y, y + row_height),
                                        egui::Stroke::new(1.0, color),
                                    );
                                    level += guide_unit;
                                }
                            }
                            let body = segment.bytes.clone();
                            let row_end = if wrapped {
                                body.end
                            } else {
                                display.line_start(segment.line + 1)
                            };
                            if let Some((needle, whole_word)) = &occurrence
                                && body.len() <= MAX_OCCURRENCE_LINE
                            {
                                let row_text = display.slice(body.clone()).to_string();
                                for (offset, _) in row_text.match_indices(needle.as_str()) {
                                    let after = offset + needle.len();
                                    let word = |c: Option<char>| {
                                        c.is_some_and(|c| c.is_alphanumeric() || c == '_')
                                    };
                                    if *whole_word
                                        && (word(row_text[..offset].chars().next_back())
                                            || word(row_text[after..].chars().next()))
                                    {
                                        continue;
                                    }
                                    painter.rect_filled(
                                        egui::Rect::from_min_max(
                                            egui::pos2(
                                                origin.x + 8.0 + line.x_at(body.start + offset),
                                                y,
                                            ),
                                            egui::pos2(
                                                origin.x + 8.0 + line.x_at(body.start + after),
                                                y + metrics.height,
                                            ),
                                        ),
                                        2.0,
                                        self.syntax_palette.occurrence.unwrap_or_else(|| {
                                            ui.visuals().selection.bg_fill.gamma_multiply(0.35)
                                        }),
                                    );
                                }
                            }
                            // Selections are in order and apart: those on this row.
                            let from = selected_ranges.partition_point(|r| r.end <= body.start);
                            for selected in selected_ranges[from..]
                                .iter()
                                .take_while(|r| r.start < row_end)
                                .filter(|r| !r.is_empty())
                            {
                                let left = if selected.start <= body.start {
                                    segment.indent as f32 * metrics.cell
                                } else {
                                    line.x_at(selected.start)
                                };
                                let right = if selected.end > body.end
                                    && geometry
                                        .fold_end_below(row)
                                        .is_some_and(|end| selected.end <= end)
                                {
                                    // Ending in what a fold hides: through its " …".
                                    geometry.fold_marker_right(row)
                                } else if selected.end > body.end {
                                    viewport.right().max(line.right())
                                } else {
                                    line.x_at(selected.end)
                                };
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(origin.x + 8.0 + left, y),
                                        egui::pos2(origin.x + 8.0 + right, y + metrics.height),
                                    ),
                                    0.0,
                                    selection_fill,
                                );
                            }
                            // Whitespace: dots for spaces, arrows for tabs, where
                            // selected (as VS Code), or everywhere when asked.
                            // Only where shown: a row with no selection in
                            // it isn't read (a copy of its text, each frame).
                            let whitespace_shown = self.settings.show_whitespace
                                || selected_ranges
                                    .iter()
                                    .any(|r| !r.is_empty() && r.start < body.end && body.start < r.end);
                            if body.len() <= 4096 && whitespace_shown {
                                let ink = self.syntax_palette.indent_guide_selected;
                                let row_text = display.slice(body.clone()).to_string();
                                for (offset, c) in row_text.char_indices() {
                                    if c != ' ' && c != '\t' {
                                        continue;
                                    }
                                    let at = body.start + offset;
                                    let shown = self.settings.show_whitespace
                                        || selected_ranges
                                            .iter()
                                            .any(|r| r.start <= at && at < r.end);
                                    if !shown {
                                        continue;
                                    }
                                    let left = origin.x + 8.0 + line.x_at(at);
                                    let right = origin.x + 8.0 + line.x_at(at + c.len_utf8());
                                    let middle = y + metrics.height / 2.0;
                                    if c == ' ' {
                                        painter.circle_filled(
                                            egui::pos2((left + right) / 2.0, middle),
                                            1.2,
                                            ink,
                                        );
                                    } else {
                                        let stroke = egui::Stroke::new(1.0, ink);
                                        let (from, to) = (left + 2.0, right - 2.0);
                                        painter.line_segment([egui::pos2(from, middle), egui::pos2(to, middle)], stroke);
                                        painter.line_segment([egui::pos2(to - 3.0, middle - 3.0), egui::pos2(to, middle)], stroke);
                                        painter.line_segment([egui::pos2(to - 3.0, middle + 3.0), egui::pos2(to, middle)], stroke);
                                    }
                                }
                            }
                            if self.search.open
                                && self.composition.is_none()
                                && let Some(results) = &self.search.results
                                && results.revision == snapshot.revision
                                && results.query == self.search.query
                            {
                                for range in
                                    search::visible_matches(&display, results, line.start..line.end)
                                {
                                    painter.rect_filled(
                                        egui::Rect::from_min_max(
                                            egui::pos2(
                                                origin.x
                                                    + 8.0
                                                    + line.x_at(range.start.max(body.start)),
                                                y,
                                            ),
                                            egui::pos2(
                                                origin.x + 8.0 + line.x_at(range.end.min(body.end)),
                                                y + metrics.height,
                                            ),
                                        ),
                                        0.0,
                                        self.syntax_palette.search_match.unwrap_or_else(|| {
                                            ui.visuals().warn_fg_color.gamma_multiply(0.25)
                                        }),
                                    );
                                }
                            }
                            // After the folded line's last part, where what it
                            // hides would follow (and where a caret there is).
                            if segment.bytes.end == display.line_range(segment.line).end
                                && self.folding.collapsed_at(&display, segment.line)
                            {
                                let folded_ink = self
                                    .syntax_palette
                                    .folded
                                    .unwrap_or(ui.visuals().weak_text_color());
                                let at = egui::pos2(
                                    origin.x + 8.0 + layout::FOLD_MARKER_GAP + line.right(),
                                    y,
                                );
                                // IntelliJ's folded text sits on a box: behind
                                // the marker's glyphs (not its leading space).
                                let glyphs = layout::FOLD_MARKER.trim_start().chars().count() as f32;
                                let right = at.x
                                    + layout::FOLD_MARKER.chars().count() as f32 * metrics.cell;
                                let marker = egui::Rect::from_min_max(
                                    egui::pos2(right - glyphs * metrics.cell - 2.0, y + 1.0),
                                    egui::pos2(right + 2.0, y + metrics.height - 1.0),
                                );
                                if let Some(fill) = self.syntax_palette.folded_background {
                                    painter.rect_filled(marker, 3.0, fill);
                                }
                                // Clicked, it unfolds (IntelliJ's); a hand
                                // over it says so.
                                let (hovered, clicked) = ui.input(|i| {
                                    let over = |p: Option<egui::Pos2>| {
                                        p.is_some_and(|p| marker.contains(p) && painter.clip_rect().contains(p))
                                    };
                                    (over(i.pointer.hover_pos()), i.pointer.primary_clicked() && over(i.pointer.interact_pos()))
                                });
                                if hovered {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if clicked {
                                    fold_marker_clicked = Some(segment.line);
                                }
                                painter.text(
                                    at,
                                    egui::Align2::LEFT_TOP,
                                    layout::FOLD_MARKER,
                                    metrics.font.clone(),
                                    folded_ink,
                                );
                            }
                            // Who last changed the caret's line, after its text.
                            if let Some((text, _, _)) = &blame
                                && segment.line == caret_line
                                && segment.bytes.end == display.line_range(segment.line).end
                            {
                                let folded = if self.folding.collapsed_at(&display, segment.line) {
                                    layout::FOLD_MARKER_GAP
                                        + layout::FOLD_MARKER.chars().count() as f32 * metrics.cell
                                } else {
                                    0.0
                                };
                                let at = egui::pos2(
                                    origin.x + 8.0 + line.right() + folded + 4.0 * metrics.cell,
                                    y,
                                );
                                let ink = self
                                    .syntax_palette
                                    .line_number
                                    .unwrap_or(ui.visuals().weak_text_color())
                                    .gamma_multiply(0.85);
                                let shown = painter.text(
                                    at,
                                    egui::Align2::LEFT_TOP,
                                    text,
                                    metrics.font.clone(),
                                    ink,
                                );
                                blame_rect = Some(shown);
                            }
                            if ui.input(|i| i.modifiers.command)
                                && let Some(hit) = &hovered_symbol
                                && hit.range.start < line.end
                                && hit.range.end > line.start
                            {
                                painter.line_segment(
                                    [
                                        egui::pos2(
                                            origin.x
                                                + 8.0
                                                + line.x_at(hit.range.start.max(line.start)),
                                            y + metrics.height - 1.0,
                                        ),
                                        egui::pos2(
                                            origin.x + 8.0 + line.x_at(hit.range.end.min(line.end)),
                                            y + metrics.height - 1.0,
                                        ),
                                    ],
                                    egui::Stroke::new(1.0, ui.visuals().hyperlink_color),
                                );
                            }
                            if !under_docs.iter().any(|&(first, last)| first <= segment.line && segment.line <= last) {
                                painter.galley(
                                    egui::pos2(origin.x + 8.0 + line.left(), y),
                                    line.galley.clone(),
                                    ui.visuals().text_color(),
                                );
                            }
                            if !self.debug.inline.is_empty()
                                && segment.bytes.end == display.line_range(segment.line).end
                            {
                                crate::debugging::inline_values(
                                    ui,
                                    &painter,
                                    egui::pos2(origin.x + 8.0 + line.right(), y),
                                    segment.line,
                                    &self.debug,
                                    &metrics.font,
                                );
                            }
                            if self.composition.is_none()
                                && let Some(report) = self.drawn_diagnostics(snapshot.revision)
                            {
                                // Their messages show in the language hover
                                // (`lsp::assist`), not a tooltip of their own.
                                // Errors and warnings as IntelliJ draws them: a
                                // wave, errors last so one at the same place
                                // as a warning isn't hidden under it.
                                let mut marks: Vec<_> =
                                    report.intersecting(line.start..line.end).take(256).collect();
                                marks.sort_by_key(|d| match d.severity {
                                    DiagnosticSeverity::Error => 2,
                                    DiagnosticSeverity::Warning => 1,
                                    _ => 0,
                                });
                                for diagnostic in marks {
                                    let left = line.x_at(diagnostic.range.start.max(line.start));
                                    let right = line
                                        .x_at(diagnostic.range.end.min(line.end))
                                        .max(left + metrics.cell);
                                    let palette = &self.syntax_palette;
                                    let color = match diagnostic.severity {
                                        DiagnosticSeverity::Error => {
                                            palette.error.unwrap_or(ui.visuals().error_fg_color)
                                        }
                                        DiagnosticSeverity::Warning => {
                                            palette.warning.unwrap_or(ui.visuals().warn_fg_color)
                                        }
                                        DiagnosticSeverity::Information => {
                                            palette.info.unwrap_or(ui.visuals().weak_text_color())
                                        }
                                        DiagnosticSeverity::Hint => palette
                                            .weak_warning
                                            .unwrap_or(ui.visuals().weak_text_color()),
                                    }
                                    .gamma_multiply(if report.verified { 1.0 } else { 0.6 });
                                    let baseline = y + metrics.height - 1.5;
                                    let (left, right) = (origin.x + 8.0 + left, origin.x + 8.0 + right);
                                    match diagnostic.severity {
                                        DiagnosticSeverity::Error | DiagnosticSeverity::Warning => {
                                            painter.add(egui::Shape::line(
                                                wave(left, right, baseline),
                                                egui::Stroke::new(1.0, color),
                                            ));
                                        }
                                        _ => {
                                            painter.line_segment(
                                                [egui::pos2(left, baseline + 0.5), egui::pos2(right, baseline + 0.5)],
                                                egui::Stroke::new(1.0, color),
                                            );
                                        }
                                    }
                                }
                            }
                            // Colors written in the line: underlined in their color.
                            if self.composition.is_none() {
                                let line_start = display.line_start(segment.line);
                                let line_end =
                                    display.line_start(segment.line + 1).min(display.len());
                                let scan = if line_end - line_start > colors::LONGEST_LINE {
                                    display.clamp_boundary(
                                        line.start.saturating_sub(96).max(line_start),
                                    )
                                        ..display.clamp_boundary((line.end + 96).min(line_end))
                                } else {
                                    line_start..line_end
                                };
                                for mut literal in colors::find(&display.range_text(scan.clone())) {
                                    literal.range = scan.start + literal.range.start
                                        ..scan.start + literal.range.end;
                                    if literal.range.end <= line.start
                                        || literal.range.start >= line.end
                                    {
                                        continue;
                                    }
                                    let left = line.x_at(literal.range.start.max(line.start));
                                    let right = line.x_at(literal.range.end.min(line.end));
                                    let underline = y + metrics.height - 1.0;
                                    painter.line_segment(
                                        [
                                            egui::pos2(origin.x + 8.0 + left, underline),
                                            egui::pos2(origin.x + 8.0 + right, underline),
                                        ],
                                        egui::Stroke::new(
                                            2.0,
                                            colors::to_color32(literal.color).to_opaque(),
                                        ),
                                    );
                                    let rect = egui::Rect::from_min_max(
                                        egui::pos2(origin.x + 8.0 + left, y),
                                        egui::pos2(origin.x + 8.0 + right, y + metrics.height),
                                    )
                                    .intersect(painter.clip_rect());
                                    if rect.is_positive() {
                                        color_hits.push(colors::Hit {
                                            range: literal.range.clone(),
                                            literal,
                                            rect,
                                        });
                                    }
                                }
                            }
                            // The bracket pair at the caret, as IntelliJ shows it:
                            // the glyphs in the matched-brace colour, bold (drawn
                            // twice, a hair apart), no box.
                            for &(_, byte) in bracket_rows.iter().filter(|&&(r, _)| r == row) {
                                let Some(bracket) = guide_text.byte(byte).map(char::from) else {
                                    continue;
                                };
                                let at = egui::pos2(origin.x + 8.0 + line.x_at(byte), y);
                                for nudge in [0.0, 0.6] {
                                    painter.text(
                                        at + egui::vec2(nudge, 0.0),
                                        egui::Align2::LEFT_TOP,
                                        bracket,
                                        metrics.font.clone(),
                                        self.syntax_palette.matched_brace,
                                    );
                                }
                            }
                            let from = other_carets.partition_point(|&(r, _)| r < row);
                            for &(_, head) in
                                other_carets[from..].iter().take_while(|&&(r, _)| r == row)
                            {
                                other_caret_rects.push(egui::Rect::from_min_size(
                                    egui::pos2(
                                        8.0 + line.x_at(head),
                                        6.0 + geometry.row_y(row) * metrics.height,
                                    ),
                                    egui::vec2(0.0, metrics.height),
                                ));
                            }
                            if caret_row == row {
                                local_caret = egui::Rect::from_min_size(
                                    egui::pos2(
                                        8.0 + line.x_at(selection.head),
                                        6.0 + geometry.row_y(row) * metrics.height,
                                    ),
                                    egui::vec2(0.0, metrics.height),
                                );
                            }
                            if let Some(composition) = &self.composition {
                                let range = composition.selection.range().start..selection.head;
                                if range.start <= body.end && range.end >= body.start {
                                    painter.line_segment(
                                        [
                                            egui::pos2(
                                                origin.x
                                                    + 8.0
                                                    + line.x_at(range.start.max(body.start)),
                                                y + metrics.height - 1.0,
                                            ),
                                            egui::pos2(
                                                origin.x + 8.0 + line.x_at(range.end.min(body.end)),
                                                y + metrics.height - 1.0,
                                            ),
                                        ],
                                        egui::Stroke::new(1.0, ui.visuals().text_color()),
                                    );
                                }
                            }
                        }
                        paint_part.next("paint: doc comments");
                        // Doc comments, rendered over their lines.
                        self.docs_shown.clear();
                        self.docs_text.clear();
                        if self.settings.render_docs
                            && geometry.diff.is_none()
                            && self.composition.is_none()
                        {
                            // From the text: current at every keystroke.
                            refresh_doc_blocks(&mut self.doc_blocks, &self.facts, self.language, &snapshot);
                            let blocks = self
                                .doc_blocks
                                .as_ref()
                                .filter(|(at, _)| *at == snapshot.revision)
                                .map(|(_, blocks)| blocks.clone())
                                .unwrap_or_default();
                            let style = self.doc_style(ui, &metrics);
                            let mut fades: Vec<egui::Mesh> = Vec::new();
                            for block in blocks.iter() {
                                let line = display.line_of(block.start);
                                let first_row = geometry.visual_row_for(block.start, false);
                                let last_row = geometry.visual_row_for(block.end, false);
                                if last_row + 1 < first || first_row > last {
                                    continue;
                                }
                                let folded = self.folding.collapsed_at(&snapshot.text, line);
                                // Only the gutter's pencil shows the source.
                                let rendered = !folded && !self.raw_docs.contains(&line);
                                self.docs_shown.push(docs::DocShown { line, rendered });
                                if !rendered {
                                    continue;
                                }
                                let top = origin.y + 6.0 + geometry.row_y(first_row) * metrics.height;
                                // To the row after it: its rendering's height,
                                // the source's rows below that hidden.
                                let bottom = origin.y + 6.0 + geometry.row_y(last_row + 1) * metrics.height;
                                let source_rows = self
                                    .doc_heights
                                    .as_ref()
                                    .and_then(|(_, heights)| heights.iter().find(|h| h.line == line))
                                    .map_or(last_row + 1 - first_row, |h| h.end - h.first);
                                let indent = display
                                    .range_text(block.start..block.end.min(display.line_range(line).end))
                                    .chars()
                                    .take_while(|c| *c == ' ' || *c == '\t')
                                    .count();
                                let left = origin.x + 8.0 + indent as f32 * metrics.cell;
                                let area = egui::Rect::from_min_max(
                                    egui::pos2(left - 2.0, top),
                                    egui::pos2(clip.right(), bottom),
                                );
                                painter.rect_filled(area, 0.0, ui.visuals().panel_fill);
                                painter.vline(
                                    left + 1.0,
                                    (top + 3.0)..=(bottom - 3.0),
                                    egui::Stroke::new(2.0, style.text.gamma_multiply(0.45)),
                                );
                                // The view's width, not its right edge: scrolled
                                // sideways, a comment moves with the code, as it
                                // is, rather than wrapping again.
                                let width = docs::text_width(viewport.width(), indent, metrics.cell);
                                let markdown = docs::strip(&display.range_text(block.clone()));
                                // As large as fits in its source's lines (a
                                // narrow editor wraps it more).
                                let room = source_rows as f32 * metrics.height - if source_rows == 1 { 2.0 } else { 8.0 };
                                let mut galley = docs::galley(ui, &markdown, &style, width, room);
                                let height = galley.size().y;
                                if height > room {
                                    // Still more than fits: it fades out at the bottom.
                                    let fade = egui::Rect::from_min_max(
                                        egui::pos2(area.left(), bottom - metrics.height),
                                        area.max,
                                    );
                                    let mut mesh = egui::Mesh::default();
                                    let clear = ui.visuals().panel_fill.gamma_multiply(0.0);
                                    mesh.colored_vertex(fade.left_top(), clear);
                                    mesh.colored_vertex(fade.right_top(), clear);
                                    mesh.colored_vertex(fade.right_bottom(), ui.visuals().panel_fill);
                                    mesh.colored_vertex(fade.left_bottom(), ui.visuals().panel_fill);
                                    mesh.add_triangle(0, 1, 2);
                                    mesh.add_triangle(0, 2, 3);
                                    fades.push(mesh);
                                }
                                // From its first line down (a long comment's
                                // rendering is far shorter than its source).
                                let at = egui::pos2(left + 14.0, top + if source_rows == 1 { 1.0 } else { 4.0 });
                                if let Some(selection) = self.doc_selection.filter(|s| s.line == line && s.anchor != s.head) {
                                    let range = selection.range();
                                    egui::text_selection::visuals::paint_text_selection(
                                        &mut galley,
                                        ui.visuals(),
                                        &egui::text_selection::CCursorRange::two(
                                            egui::text::CCursor::new(range.start),
                                            egui::text::CCursor::new(range.end),
                                        ),
                                        None,
                                    );
                                }
                                self.docs_text.push(docs::DocText {
                                    line,
                                    area: area.intersect(clip),
                                    at,
                                    galley: galley.clone(),
                                });
                                painter
                                    .with_clip_rect(area.intersect(clip))
                                    .galley(at, galley, style.text);
                                for mesh in fades.drain(..) {
                                    painter.with_clip_rect(area.intersect(clip)).add(mesh);
                                }
                            }
                        }
                        paint_part.next("paint: inlay hints, lenses");
                        // Inlay hints: chips after their lines' text.
                        let hints = self.inlay_hints.clone().filter(|_| self.settings.inlay_hints);
                        let lenses = self.code_lens.clone().filter(|_| self.settings.code_lens);
                        if (hints.is_some() || lenses.is_some())
                            && geometry.diff.is_none()
                            && geometry.rows() > 0
                        {
                            let font = egui::FontId::new(metrics.font.size * 0.86, metrics.font.family.clone());
                            let ink = ui.visuals().weak_text_color();
                            let lens_ink = self.syntax_palette.format("function", ink).0.gamma_multiply(0.8);
                            let fill = ui.visuals().text_color().gamma_multiply(0.07);
                            self.inlay_chips.clear();
                            for row in first..=last.min(geometry.rows() - 1) {
                                let segment = geometry.segment(row);
                                let range = display.line_range(segment.line);
                                if segment.bytes.end != range.end {
                                    continue;
                                }
                                let line_text = display.range_text(range.clone());
                                // The hints in chips, then the lenses' counts
                                // as plain coloured text.
                                let chips: Vec<(&String, bool)> = hints
                                    .as_ref()
                                    .and_then(|hints| hints.chips(&line_text))
                                    .into_iter()
                                    .flatten()
                                    .map(|chip| (chip, false))
                                    .chain(
                                        lenses
                                            .as_ref()
                                            .and_then(|lenses| lenses.chips(&line_text))
                                            .into_iter()
                                            .flatten()
                                            .map(|chip| (chip, true)),
                                    )
                                    .collect();
                                if chips.is_empty() {
                                    continue;
                                }
                                let column = geometry.column_for(range.end, true);
                                // A folded line ends in its " …": the hints
                                // after that, not over it (as blame does).
                                let folded = if self.folding.collapsed_at(&display, segment.line) {
                                    layout::FOLD_MARKER_GAP
                                        + layout::FOLD_MARKER.chars().count() as f32 * metrics.cell
                                } else {
                                    0.0
                                };
                                let mut x = origin.x + 8.0 + folded + (column as f32 + 2.0) * metrics.cell;
                                let y = origin.y + 6.0 + geometry.row_y(row) * metrics.height;
                                for (index, (chip, lens)) in chips.into_iter().enumerate() {
                                    let color = if lens { lens_ink } else { ink };
                                    let galley = painter.layout_no_wrap(chip.clone(), font.clone(), color);
                                    let size = galley.size();
                                    let at = egui::pos2(x + 5.0, y + (metrics.height - size.y) / 2.0);
                                    if !lens {
                                        let back = egui::Rect::from_min_size(at, size).expand2(egui::vec2(5.0, 1.0));
                                        painter.rect_filled(back, 4.0, fill);
                                        self.inlay_chips.push((back, segment.line, index));
                                    }
                                    painter.galley(at, galley, color);
                                    x += size.x + 16.0;
                                }
                            }
                        }
                        paint_part.next("paint: conflicts");
                        // Git's conflicts: each side tinted, and on the
                        // <<<<<<< line, Accept Current / Incoming / Both.
                        self.conflict_chips.clear();
                        if geometry.diff.is_none() && geometry.rows() > 0 && snapshot.text.len() < 8 << 20 {
                            let found = if self.facts.revision == snapshot.revision {
                                self.facts.conflicts.clone()
                            } else {
                                Default::default()
                            };
                            if !found.is_empty() {
                                let text = snapshot.text.to_string();
                                let font = egui::FontId::new(metrics.font.size * 0.86, metrics.font.family.clone());
                                let ours = egui::Color32::from_rgb(0x5F, 0xB3, 0x6A);
                                let theirs = egui::Color32::from_rgb(0x56, 0x9C, 0xD6);
                                let pointer = ui.input(|i| i.pointer.hover_pos());
                                for row in first..=last.min(geometry.rows() - 1) {
                                    let segment = geometry.segment(row);
                                    let line_start = snapshot.text.line_start(segment.line);
                                    let y = origin.y + 6.0 + geometry.row_y(row) * metrics.height;
                                    let band = egui::Rect::from_min_size(
                                        egui::pos2(origin.x, y),
                                        egui::vec2(viewport.width().max(1.0) + 4000.0, metrics.height),
                                    );
                                    for conflict in found.iter() {
                                        if !conflict.range.contains(&line_start) {
                                            continue;
                                        }
                                        let tint = if conflict.current.contains(&line_start) {
                                            Some(ours)
                                        } else if conflict.incoming.contains(&line_start) {
                                            Some(theirs)
                                        } else {
                                            None
                                        };
                                        painter.rect_filled(
                                            band,
                                            0.0,
                                            tint.map_or(ui.visuals().weak_text_color().gamma_multiply(0.06), |c| c.gamma_multiply(0.14)),
                                        );
                                        // The chips, after the <<<<<<< line.
                                        if line_start != conflict.range.start || segment.bytes.start != line_start {
                                            continue;
                                        }
                                        let line_range = snapshot.text.line_range(segment.line);
                                        let column = geometry.column_for(line_range.end, true);
                                        let mut x = origin.x + 8.0 + (column as f32 + 2.0) * metrics.cell;
                                        for (label, take, ink) in [
                                            ("Accept Current", conflicts::Take::Current, ours),
                                            ("Accept Incoming", conflicts::Take::Incoming, theirs),
                                            ("Accept Both", conflicts::Take::Both, ui.visuals().text_color()),
                                        ] {
                                            let galley = painter.layout_no_wrap(label.to_owned(), font.clone(), ink);
                                            let size = galley.size();
                                            let at = egui::pos2(x + 6.0, y + (metrics.height - size.y) / 2.0);
                                            let chip = egui::Rect::from_min_size(at, size).expand2(egui::vec2(6.0, 2.0));
                                            let hovered = pointer.is_some_and(|p| chip.contains(p));
                                            painter.rect_filled(chip, 5.0, ink.gamma_multiply(if hovered { 0.30 } else { 0.16 }));
                                            painter.galley(at, galley, ink);
                                            self.conflict_chips.push((
                                                chip,
                                                conflict.range.clone(),
                                                conflicts::resolve(&text, conflict, take),
                                            ));
                                            if hovered {
                                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                            }
                                            x += size.x + 18.0;
                                        }
                                    }
                                }
                            }
                        }
                                                if geometry.diff.is_none() && geometry.rows() > 0 {
                            let row = geometry
                                .row_at(viewport.top() / metrics.height)
                                .min(geometry.rows() - 1);
                            self.top_byte = Some(display.line_start(geometry.segment(row).line));
                        }
                        paint_part.next("paint: sticky scroll");
                        // Sticky scroll: the declarations the view's top is
                        // inside (a class, its function), pinned over it, as
                        // IntelliJ, VS Code and Zed pin them.
                        if self.settings.sticky_scroll
                            && geometry.diff.is_none()
                            && self.composition.is_none()
                            // The latest outline, even a keystroke behind the
                            // text: dropping it while typing made the headers
                            // flicker off and on.
                            && let Some(observation) =
                                self.syntax.as_ref().or(self.syntax_highlights.as_ref())
                        {
                            const MOST: usize = 4;
                            let headers_at = |slots: usize| -> Vec<usize> {
                                let top = viewport.top() + slots as f32 * metrics.height;
                                let row = geometry.row_at(top / metrics.height).min(geometry.rows().saturating_sub(1));
                                let line = geometry.segment(row).line;
                                let at = display.line_start(line);
                                let mut lines: Vec<usize> = observation
                                    .outline
                                    .iter()
                                    .filter(|node| node.range.start < at && node.range.end > at)
                                    // The line with its name: past its doc comment and
                                    // attributes.
                                    .map(|node| display.line_of(node.name_range.start.max(node.range.start).min(display.len())))
                                    .filter(|header| *header < line)
                                    .collect();
                                lines.sort_unstable();
                                lines.dedup();
                                if lines.len() > MOST {
                                    lines.drain(..lines.len() - MOST);
                                }
                                lines
                            };
                            let mut headers = headers_at(0);
                            for _ in 0..3 {
                                let again = headers_at(headers.len());
                                if again == headers {
                                    break;
                                }
                                headers = again;
                            }
                            if viewport.top() > 1.0 && !headers.is_empty() {
                                let top = origin.y + viewport.top();
                                let strip = egui::Rect::from_min_max(
                                    egui::pos2(clip.left(), top),
                                    egui::pos2(clip.right(), top + headers.len() as f32 * metrics.height + 2.0),
                                );
                                let fill = ui.visuals().panel_fill;
                                painter.rect_filled(strip, 0.0, fill);
                                painter.hline(
                                    strip.x_range(),
                                    strip.bottom(),
                                    egui::Stroke::new(1.0, self.syntax_palette.indent_guide_selected),
                                );
                                for (slot, header) in headers.iter().enumerate() {
                                    let y = top + slot as f32 * metrics.height;
                                    let row = geometry.visual_row_for(display.line_start(*header), false);
                                    let mut line = geometry.line(ui, row, first_cell..last_cell);
                                    if let (Some(observation), Some(changes)) =
                                        (&self.syntax_highlights, &highlight_changes)
                                    {
                                        line.apply_syntax(
                                            ui,
                                            &metrics,
                                            observation,
                                            changes,
                                            &self.syntax_palette,
                                            &[],
                                            &[],
                                            &self.interfaces,
                                        );
                                    }
                                    painter.galley(
                                        egui::pos2(origin.x + 8.0 + line.left(), y),
                                        line.galley.clone(),
                                        ui.visuals().text_color(),
                                    );
                                    let row_rect = egui::Rect::from_min_max(
                                        egui::pos2(clip.left(), y),
                                        egui::pos2(clip.right(), y + metrics.height),
                                    );
                                    let pinned = ui.interact(
                                        row_rect,
                                        id.with(("sticky", slot)),
                                        egui::Sense::click(),
                                    );
                                    if pinned.hovered() {
                                        painter.rect_filled(row_rect, 0.0, self.syntax_palette.current_line);
                                    }
                                    if pinned
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        sticky_clicked = Some(*header);
                                    }
                                    sticky_rows.push((*header, y));
                                }
                            }
                        }
                        caret_rect = local_caret.translate(origin.to_vec2());
                        paint_part.next("paint: accessibility, reveal, caret");
                        // Screen readers and scripts see the visible rows.
                        response.widget_info(|| {
                            let visible: Vec<String> = (first..last)
                                .map(|row| {
                                    // An unwrapped row is its whole line, which
                                    // may be megabytes: its start is enough.
                                    let bytes = geometry.segment(row).bytes;
                                    let end = display.clamp_boundary(
                                        bytes.end.min(bytes.start + MAX_DESCRIBED_ROW),
                                    );
                                    let text = display.range_text(bytes.start..end);
                                    text.trim_end_matches(['\n', '\r']).to_owned()
                                })
                                .collect();
                            egui::WidgetInfo::text_edit(ui.is_enabled(), "", visible.join("\n"), "")
                        });
                        if wrapped != self.wrap_active && reveal.is_none() {
                            reveal = self
                                .wrap_reveal
                                .take()
                                .or(Some((selection.head..selection.head, Scroll::Minimal)));
                        }
                        if wrap_width.is_some() && !wrapped {
                            self.wrap_reveal = reveal.clone().or_else(|| self.wrap_reveal.take());
                        }
                        // Geometry borrows wrap metadata, so update the flag only
                        // after all mappings below have been read.
                        if let Some((range, alignment)) = &reveal {
                            let target = if self.composition.is_some() {
                                local_caret
                            } else {
                                geometry.caret(range.start).union(geometry.caret(range.end))
                            };
                            let animation = if glide {
                                ui.style().scroll_animation
                            } else {
                                egui::style::ScrollAnimation::none()
                            };
                            let mut target = target.translate(origin.to_vec2()).expand(2.0);
                            // Sideways only if it's out of sight from the
                            // line's start: centring is up and down.
                            if target.right() - origin.x <= viewport.width() {
                                target.min.x = origin.x;
                            }
                            ui.scroll_to_rect_animation(
                                target,
                                match alignment {
                                    Scroll::Center => Some(egui::Align::Center),
                                    Scroll::Top => Some(egui::Align::Min),
                                    Scroll::Minimal => None,
                                },
                                animation,
                            );
                        }
                        self.wrap_active = wrapped;
                        if focused && !self.settings.read_only {
                            let transform = ui
                                .ctx()
                                .layer_transform_to_global(ui.layer_id())
                                .unwrap_or_default();
                            ui.output_mut(|output| {
                                output.ime = Some(egui::output::IMEOutput {
                                    purpose: egui::IMEPurpose::Normal,
                                    rect: transform * clip,
                                    cursor_rect: transform * caret_rect,
                                    should_interrupt_composition: false,
                                })
                            });
                        }
                        if focused
                            && !self.settings.read_only
                            && ui.input(|i| i.focused)
                            && self.caret.blink_on(ui.input(|i| i.time))
                        {
                            let painter =
                                ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
                            let ink = self.ink(ui, motion, self.syntax_palette.caret);
                            for rect in &other_caret_rects {
                                painter.rect_filled(
                                    egui::Rect::from_center_size(
                                        rect.center() + origin.to_vec2(),
                                        egui::vec2(2.0, rect.height()),
                                    ),
                                    0.0,
                                    ink,
                                );
                            }
                        }
                        // Ghost text at the caret, under it.
                        self.follow_inline_hint(session, &snapshot);
                        self.paint_inline_hint(
                            ui,
                            clip,
                            origin,
                            local_caret,
                            &display,
                            &metrics,
                            snapshot.revision,
                            focused,
                        );
                        self.caret.paint(
                            ui,
                            clip,
                            origin,
                            focused,
                            selection.head,
                            local_caret,
                            motion.enabled && self.settings.animate_caret,
                            self.ink(ui, motion, self.syntax_palette.caret),
                            !self.settings.read_only,
                        );
                        response
                    });
                let map = (minimap_width > 0.0).then(|| {
                    ui.allocate_exact_size(
                        egui::vec2(minimap_width, available.y),
                        egui::Sense::hover(),
                    )
                    .0
                });
                (gutter, scroll, map)
            })
            .inner;
        let _after_scope = bedtime_ui::perf::scope("editor: gutter, minimap, popups");
        if let Some(line) = fold_marker_clicked {
            if let Err(error) = self.toggle_fold(&snapshot, line) {
                failure = Some(error);
            }
            ui.ctx().request_repaint();
        }
        if self.request_focus {
            // Request only after the canvas has registered its current rect.
            // Removing the find bar changes the scroll layout in this pass.
            scroll.inner.request_focus();
            self.request_focus = false;
        }
        self.scroll = scroll.state.offset;
        self.observed_revision = Some(snapshot.revision);
        self.observed_text = Some(snapshot.text.clone());
        // Out while the minimap's geometry borrows the view.
        let mut minimap_cache = std::mem::take(&mut self.minimap);
        if let Some(map) = map {
            let wrap = self.active_wrap(&snapshot, self.settings.wrap.then_some(1));
            let geometry = layout::Geometry {
                text: &snapshot.text,
                metrics: &metrics,
                wrap,
                folds: &self.folding.display_map,
                diff: None,
            };
            // Rows as drawn: folded code folded, wrapped lines wrapped.
            let rows = geometry.rows();
            let row_at = |y: f32| geometry.row_at(y / metrics.height).min(rows.saturating_sub(1));
            let top = row_at(scroll.state.offset.y);
            let bottom = row_at(scroll.state.offset.y + scroll.inner_rect.height()).max(top);
            let row_bytes = |row: usize| geometry.segment(row).bytes;
            let observation = self.syntax_highlights.clone();
            let clicked = minimap::paint(
                ui,
                id.with("minimap"),
                map,
                &snapshot.text,
                rows,
                &row_bytes,
                observation.as_ref(),
                &self.syntax_palette,
                (top, bottom),
                ui.visuals().panel_fill,
                &mut minimap_cache,
            );
            if let Some(row) = clicked.filter(|_| rows > 0) {
                // The row that goes at the top: a visible one, so nothing
                // folded opens.
                let half = bottom.saturating_sub(top) / 2;
                let line = geometry.segment(row.saturating_sub(half).min(rows - 1)).line;
                let at = snapshot.text.line_start(line);
                self.navigation = Some(Navigation {
                    revision: snapshot.revision,
                    range: at..at,
                    selection: None,
                    reveal: Scroll::Top,
                    focus: false,
                });
                ui.ctx().request_repaint();
            }
        }
        self.minimap = minimap_cache;
        if let Some((needle, whole_word)) = &occurrence_shown {
            let mut marks = std::mem::take(&mut self.occurrence_marks);
            let wrap = self.active_wrap(&snapshot, self.settings.wrap.then_some(1));
            let geometry = layout::Geometry {
                text: &snapshot.text,
                metrics: &metrics,
                wrap,
                folds: &self.folding.display_map,
                diff: self.diff.current(snapshot.revision, wrap),
            };
            let color = self.syntax_palette.matched_brace.gamma_multiply(0.85);
            marks.paint(
                ui,
                scroll.inner_rect,
                snapshot.revision,
                needle,
                *whole_word,
                &geometry,
                scroll.content_size.y,
                color,
            );
            self.occurrence_marks = marks;
        }
        if self.composition.is_none()
            && let Some(report) = self.drawn_diagnostics(snapshot.revision).cloned()
        {
            let mut overview = std::mem::take(&mut self.overview);
            let wrap = self.active_wrap(&snapshot, self.settings.wrap.then_some(1));
            let geometry = layout::Geometry {
                text: &snapshot.text,
                metrics: &metrics,
                wrap,
                folds: &self.folding.display_map,
                diff: self.diff.current(snapshot.revision, wrap),
            };
            overview.paint(
                ui,
                scroll.inner_rect,
                &report,
                &geometry,
                &self.folding.collapsed,
                scroll.content_size.y,
                &self.syntax_palette,
            );
            self.overview = overview;
        }
        if self.settings.line_numbers {
            if let Some(projection) = self.diff.current(
                snapshot.revision,
                self.active_wrap(&snapshot, self.settings.wrap.then_some(1)),
            ) {
                let painter = ui
                    .painter()
                    .with_clip_rect(gutter.intersect(ui.clip_rect()));
                let x = gutter.left() + gutter.width() / 2.0 - 6.0;
                for (row, y) in historical_numbers {
                    painter.text(
                        egui::pos2(x, y),
                        egui::Align2::RIGHT_TOP,
                        (row + 1).to_string(),
                        metrics.font.clone(),
                        ui.visuals().error_fg_color,
                    );
                }
                for &(row, y, _) in &number_rows {
                    if let Some(old) = projection.old_line(row) {
                        painter.text(
                            egui::pos2(x, y),
                            egui::Align2::RIGHT_TOP,
                            (old + 1).to_string(),
                            metrics.font.clone(),
                            ui.visuals().weak_text_color(),
                        );
                    }
                }
            }
        }
        if self.settings.line_numbers || fold_gutter {
            let line_count = snapshot.text.line_count();
            if let Some(observation) = self.syntax.as_ref().filter(|o| o.key.revision == snapshot.revision) {
                self.fold_lines = Some((line_count, observation.folds.iter().map(|f| f.start_line).collect()));
            }
            let fold_lines: Vec<usize> = self
                .fold_lines
                .as_ref()
                .filter(|(lines, _)| *lines == line_count)
                .map(|(_, starts)| starts.clone())
                .unwrap_or_default();
            let painter = ui
                .painter()
                .with_clip_rect(gutter.intersect(ui.clip_rect()));
            for (row, y, height) in number_rows {
                let painter = painter.with_clip_rect(gutter.intersect(egui::Rect::from_min_max(
                    egui::pos2(gutter.left(), y),
                    egui::pos2(gutter.right(), y + height),
                )));
                // A doc comment's switch between rendered and source, in
                // place of its fold's triangle: a pencil to edit it, a book
                // to read it.
                if let Some(doc) = self.docs_shown.iter().find(|d| d.line == row).copied() {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(gutter.right() - if fold_gutter { 15.0 } else { 14.0 }, y),
                        egui::vec2(14.0, metrics.height),
                    );
                    let toggle = ui.interact(
                        rect.intersect(painter.clip_rect()),
                        id.with(("doc", row)),
                        egui::Sense::click(),
                    );
                    toggle.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            if doc.rendered { "Edit doc comment" } else { "Render doc comment" },
                        )
                    });
                    let ink = if toggle.hovered() {
                        ui.visuals().strong_text_color()
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    docs::paint_icon(&painter, rect.center(), doc.rendered, ink);
                    if toggle.clicked() {
                        if doc.rendered {
                            self.raw_docs.insert(row);
                        } else {
                            self.raw_docs.remove(&row);
                            // Rendered at once, even with the caret in it.
                            let end = self
                                .doc_blocks
                                .as_ref()
                                .and_then(|(_, blocks)| {
                                    blocks.iter().find(|b| snapshot.text.line_of(b.start) == row).map(|b| b.end)
                                });
                            if let Some(end) = end {
                                let next = snapshot.text.line_start((snapshot.text.line_of(end) + 1).min(snapshot.text.line_count() - 1));
                                if let Ok(caret) = TextSelection::caret(&snapshot.text, next) {
                                    self.clear_others();
                                    self.selection = caret;
                                }
                            }
                        }
                        ui.memory_mut(|memory| memory.request_focus(id));
                        ui.ctx().request_repaint();
                    }
                } else if fold_gutter
                    && (self.folding.collapsed_at(&snapshot.text, row) || fold_lines.binary_search(&row).is_ok())
                {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(gutter.right() - 14.0, y),
                        egui::vec2(14.0, metrics.height),
                    );
                    bedtime_ui::paint_chevron(
                        &painter,
                        rect.center(),
                        self.folding.openness(&snapshot.text, row, now),
                        ui.visuals().weak_text_color(),
                    );
                    let toggle = ui.interact(
                        rect.intersect(painter.clip_rect()),
                        id.with(("fold", row)),
                        egui::Sense::click(),
                    );
                    let collapsed = self.folding.collapsed_at(&snapshot.text, row);
                    toggle.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            format!(
                                "{} line {}",
                                if collapsed { "Unfold" } else { "Fold" },
                                row + 1
                            ),
                        )
                    });
                    if toggle.clicked() {
                        if let Err(error) = self.toggle_fold(&snapshot, row) {
                            failure = Some(error);
                        }
                        // The arrow isn't somewhere to type: the text keeps focus.
                        ui.memory_mut(|memory| memory.request_focus(id));
                        ui.ctx().request_repaint();
                    }
                }
                // The marks' lane: right of the numbers, left of the folds.
                let after_lane = if fold_gutter {
                    14.0
                } else if self.settings.line_numbers {
                    7.0
                } else {
                    0.0
                };
                if coverage_lane > 0.0
                    && let Some(line) = self.coverage.as_ref().and_then(|c| c.lines.get(&row).copied())
                {
                    let mark = egui::Rect::from_min_max(
                        egui::pos2(gutter.right() - after_lane - change_lane + 1.0, y),
                        egui::pos2(gutter.right() - after_lane - change_marks_lane - 1.0, y + height),
                    );
                    painter.rect_filled(mark, 1.0, crate::coverage::mark_color(line));
                }
                if change_marks_lane > 0.0 {
                    let lane = egui::Rect::from_min_max(
                        egui::pos2(gutter.right() - after_lane - change_marks_lane, y),
                        egui::pos2(gutter.right() - after_lane, y + height),
                    );
                    if let Some(clicked) = self.paint_change_mark(ui, &painter, id, lane, row) {
                        change_clicked = Some(clicked);
                    }
                    if self.line_changes.open.is_some_and(|(line, _)| line == row) {
                        change_anchor = Some(egui::pos2(lane.right(), y + height));
                    }
                }
                let after_lane = after_lane + change_lane;
                let lane = egui::Rect::from_min_max(
                    egui::pos2(gutter.right() - after_lane - marks_width, y),
                    egui::pos2(gutter.right() - after_lane, y + metrics.height),
                );
                if marks_width > 0.0
                    && let Ok(index) = self.marks.binary_search_by_key(&row, |mark| mark.line)
                {
                    let mark = &self.marks[index];
                    let response = ui.interact(
                        lane.intersect(painter.clip_rect()),
                        id.with(("mark", row)),
                        egui::Sense::click(),
                    );
                    // Centred in its lane, on the line (the number's text is
                    // as tall as the line: `Metrics::height`).
                    paint_mark(&painter, lane.center(), metrics.height, mark.kind, response.hovered());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &mark.tooltip)
                    });
                    if response.on_hover_text(&mark.tooltip).clicked() {
                        mark_clicked = Some(index);
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                }
                if annotation_width > 0.0
                    && let Some(blame) = self.line_changes.blame(row, snapshot.revision)
                {
                    let text = blame.annotation();
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(gutter.left() + 8.0, y),
                        egui::vec2(annotation_width - 12.0, metrics.height),
                    );
                    let ink = if blame.hash().is_some() {
                        ui.visuals().weak_text_color()
                    } else {
                        self.syntax_palette.modified_lines
                    };
                    painter.with_clip_rect(rect.intersect(painter.clip_rect())).text(
                        rect.left_top(),
                        egui::Align2::LEFT_TOP,
                        &text,
                        metrics.font.clone(),
                        ink,
                    );
                    let response = ui
                        .interact(rect, id.with(("annotation", row)), egui::Sense::click())
                        .on_hover_text(format!("{}\n\nClick to copy the commit's hash", blame.detail()));
                    if response.clicked()
                        && let Some(hash) = blame.hash()
                    {
                        ui.ctx().copy_text(hash.to_owned());
                    }
                }
                // A bookmark: a ribbon at the gutter's left edge.
                if self.bookmarks.binary_search(&row).is_ok() {
                    let top = y + 2.0;
                    let bottom = y + metrics.height - 2.0;
                    let left = gutter.left() + 1.0;
                    let right = left + 6.0;
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            egui::pos2(left, top),
                            egui::pos2(right, top),
                            egui::pos2(right, bottom),
                            egui::pos2((left + right) / 2.0, bottom - 3.0),
                            egui::pos2(left, bottom),
                        ],
                        egui::Color32::from_rgb(0xE5, 0xA5, 0x4B),
                        egui::Stroke::NONE,
                    ));
                }
                // Breakpoints, over the numbers.
                let number_middle = y + ui.fonts_mut(|fonts| fonts.row_height(&metrics.font)) / 2.0;
                let (clicked, hides_number) = crate::debugging::gutter_row(
                    ui,
                    &painter,
                    id,
                    row,
                    egui::Rect::from_min_max(
                        egui::pos2(gutter.left(), y),
                        egui::pos2(
                            if marks_width > 0.0 {
                                lane.left()
                            } else {
                                gutter.right() - change_lane - if fold_gutter { 14.0 } else { 0.0 }
                            },
                            y + height,
                        ),
                    ),
                    number_middle,
                    &self.debug,
                );
                breakpoint_clicked = breakpoint_clicked.or(clicked);
                // A rendered doc comment's lines are hidden
                // or under its rendering: no numbers (Android Studio's).
                let in_doc = self.settings.render_docs
                    && self.doc_heights.as_ref().is_some_and(|(_, heights)| {
                        heights.iter().any(|h| row >= h.line && row <= h.last_line && !self.raw_docs.contains(&h.line))
                    });
                if self.settings.line_numbers && !hides_number && !in_doc {
                    painter.text(
                        egui::pos2(
                            gutter.right()
                                - 3.0
                                - marks_width
                                - change_lane
                                - if fold_gutter { 14.0 } else { 7.0 },
                            y,
                        ),
                        egui::Align2::RIGHT_TOP,
                        (row + 1).to_string(),
                        metrics.font.clone(),
                        if row
                            == self
                                .folding
                                .visible_line(&snapshot.text, self.selection.head)
                        {
                            self.ink(ui, motion, self.syntax_palette.line_number_current)
                        } else {
                            self.syntax_palette
                                .line_number
                                .unwrap_or(ui.visuals().weak_text_color())
                        },
                    );
                }
            }
        }
        // A wrapped line's continued rows: a faint ↪ where a number would be.
        if !continued_rows.is_empty() && self.settings.line_numbers {
            let painter = ui.painter().with_clip_rect(gutter.intersect(ui.clip_rect()));
            let ink = self
                .syntax_palette
                .line_number
                .unwrap_or(ui.visuals().weak_text_color())
                .gamma_multiply(0.45);
            for y in &continued_rows {
                painter.text(
                    egui::pos2(gutter.right() - 3.0 - if self.has_syntax { 14.0 } else { 7.0 }, *y),
                    egui::Align2::RIGHT_TOP,
                    "↪",
                    metrics.font.clone(),
                    ink,
                );
            }
        }
        // The pinned lines' numbers, over the gutter's.
        if !sticky_rows.is_empty() && self.settings.line_numbers {
            let painter = ui.painter().with_clip_rect(gutter.intersect(ui.clip_rect()));
            let bottom = sticky_rows.last().map_or(0.0, |(_, y)| y + metrics.height + 2.0);
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(gutter.left(), sticky_rows[0].1),
                    egui::pos2(gutter.right(), bottom),
                ),
                0.0,
                ui.visuals().panel_fill,
            );
            for (line, y) in &sticky_rows {
                painter.text(
                    egui::pos2(gutter.right() - 3.0 - if self.has_syntax { 14.0 } else { 7.0 }, *y),
                    egui::Align2::RIGHT_TOP,
                    (line + 1).to_string(),
                    metrics.font.clone(),
                    self.syntax_palette
                        .line_number
                        .unwrap_or(ui.visuals().weak_text_color()),
                );
            }
        }
        if let Some(line) = sticky_clicked {
            self.scroll_to_line(&snapshot, line, Scroll::Minimal, true)?;
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if let (Some(rect), Some((text, detail, hash))) = (blame_rect, &blame) {
            let rect = rect.intersect(scroll.inner_rect);
            if rect.is_positive() {
                let response = ui.interact(rect, id.with("inline-blame"), egui::Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text)
                });
                let hint = if hash.is_some() {
                    format!("{detail}\n\nClick to copy the commit's hash")
                } else {
                    detail.clone()
                };
                let response = response.on_hover_text(hint);
                if let Some(hash) = hash
                    && response.clicked()
                {
                    ui.ctx().copy_text(hash.clone());
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
            }
        }
        if let Some(line) = change_clicked {
            self.line_changes.open = match self.line_changes.open {
                Some((open, _)) if open == line => None,
                _ => Some((line, snapshot.revision)),
            };
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        self.change_popup(
            ui,
            id,
            session,
            &mut snapshot,
            change_anchor,
            change_clicked.is_some(),
            now,
        )?;
        if self.color_picker(ui, id, session, &mut snapshot, &color_hits, now)? {
            // The picker is what's hovered, not a symbol to ask the server about.
            hovered_symbol = None;
            hovered_text = None;
        }
        self.completion_popup(
            ui,
            id,
            caret_rect,
            scroll.inner.has_focus(),
        );
        Ok(EditorOutput {
            diff_request,
            diff_controls,
            hovered_symbol,
            hovered_text,
            definition_clicked,
            link_clicked,
            completion_requested: self.assistance.requested,
            completion_accepted: self.assistance.accepted,
            completion_replaces: self.assistance.replaces,
            completion_rect: self.assistance.popup_rect,
            completion_dismissed: self.assistance.dismissed,
            typed: self.assistance.typed.take(),
            response: scroll.inner,
            text_rect: scroll.inner_rect,
            caret_rect,
            selection: self.selection,
            revision: snapshot.revision,
            composing: self.is_composing(),
            scroll: self.scroll,
            rendered_lines,
            laid_out_bytes,
            mark_clicked,
            breakpoint_clicked,
        })
    }

    /// Open, draw and close the color picker; a new color replaces the text,
    /// written as it was. Returns whether the pointer is on a color or the
    /// picker.
    fn color_picker(
        &mut self,
        ui: &egui::Ui,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        hits: &[colors::Hit],
        now: f64,
    ) -> Result<bool, EditorError> {
        let (pointer, down) = ui.input(|i| (i.pointer.hover_pos(), i.pointer.primary_down()));
        // An edit from elsewhere (typing, another view) ends it.
        let keep = self.color_picker.open.as_ref().is_some_and(|open| {
            open.revision == snapshot.revision
                && (open.dragging || pointer.is_some_and(|p| self.color_picker.holds(p)))
        });
        if !keep
            && let Some(open) = self.color_picker.open.take()
            && open.edited
        {
            session.end_undo_group();
        }
        if self.color_picker.open.is_none()
            && !self.settings.read_only
            && self.composition.is_none()
            && !down
            && let Some(hit) = self.color_picker.rest(ui.ctx(), hits, pointer, now)
        {
            self.color_picker.open = Some(colors::Open {
                range: hit.range.clone(),
                revision: snapshot.revision,
                form: hit.literal.form.clone(),
                color: colors::to_hsva(hit.literal.color),
                anchor: hit.rect,
                popup: None,
                dragging: false,
                edited: false,
            });
        }
        let on_color = pointer.is_some_and(|p| {
            hits.iter().any(|hit| hit.rect.contains(p)) || self.color_picker.holds(p)
        });
        let Some(open) = self.color_picker.open.as_mut() else {
            return Ok(on_color);
        };
        let alpha = if open.form.has_alpha() {
            egui::color_picker::Alpha::OnlyBlend
        } else {
            egui::color_picker::Alpha::Opaque
        };
        let mut color = open.color;
        let mut changed = false;
        // The editor's style: its panel's zoom, as the completions are.
        let style = ui.style().clone();
        let shown = egui::Area::new(id.with("color-picker"))
            .order(egui::Order::Foreground)
            .fixed_pos(open.anchor.left_bottom() + egui::vec2(0.0, 2.0))
            .constrain_to(ui.ctx().content_rect().shrink(8.0))
            .show(ui.ctx(), |ui| {
                ui.set_style(style);
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // A square big enough to pick from, not much past the numbers.
                    ui.spacing_mut().slider_width =
                        ui.text_style_height(&egui::TextStyle::Body) * 8.0;
                    changed = egui::color_picker::color_picker_hsva_2d(ui, &mut color, alpha);
                });
            });
        open.popup = Some(shown.response.rect);
        open.dragging = down && (open.dragging || shown.response.contains_pointer());
        if !changed {
            return Ok(true);
        }
        open.color = color;
        let replacement = colors::write(colors::from_hsva(color), &open.form);
        let range = open.range.clone();
        if snapshot.text.range_text(range.clone()) == replacement {
            return Ok(true);
        }
        if !open.edited {
            session.end_undo_group();
            open.edited = true;
        }
        let end = range.start + replacement.len();
        // The selection keeps its place around the color.
        let map = |byte: usize| {
            if byte >= range.end {
                byte - range.len() + replacement.len()
            } else {
                byte.min(range.start + replacement.len())
            }
        };
        let selection = self.selection;
        let mapped = TextSelection {
            anchor: map(selection.anchor),
            head: map(selection.head),
        };
        self.apply_edit(
            id,
            session,
            snapshot,
            TextEdit {
                range: range.clone(),
                replacement,
            },
            mapped,
            now,
        )?;
        if let Some(open) = self.color_picker.open.as_mut() {
            open.range = range.start..end;
            open.revision = snapshot.revision;
        }
        // This view's own edit: the next frame mustn't take it for another's
        // (which would end the undo group, splitting the drag into steps).
        self.observed_revision = Some(snapshot.revision);
        self.observed_text = Some(snapshot.text.clone());
        Ok(true)
    }

    /// Keys the editor keeps while focused, instead of egui moving focus.
    fn lock_focus(&self, ui: &egui::Ui, id: egui::Id) {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: self.language_tools
                        || self.has_others()
                        || self.search.open
                        || self.is_composing()
                        || self.assistance.menu.is_some()
                        || self.assistance.snippet.is_some()
                        || self.inline_hint.is_some(),
                },
            )
        });
    }
    fn handle_event(
        &mut self,
        ui: &egui::Ui,
        id: egui::Id,
        session: &mut dyn TextSession,
        snapshot: &mut TextSnapshot,
        event: &egui::Event,
        now: f64,
        page: usize,
    ) -> Result<bool, EditorError> {
        if self.assistance_event(id, session, snapshot, event)? {
            return Ok(true);
        }
        if self.inline_hint_event(id, session, snapshot, event, now)? {
            return Ok(true);
        }
        self.reconcile_folds(session, snapshot)?;
        let width = self
            .wrapping
            .index
            .as_ref()
            .filter(|_| self.settings.wrap)
            .map(|w| w.width);
        self.prepare_folds(snapshot, width);
        self.sync_others(session, snapshot)?;
        match event {
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if !self.settings.read_only => {
                if text.is_empty() {
                    self.cancel_composition(session, id);
                } else {
                    let selection = self
                        .composition
                        .as_ref()
                        .map_or(self.selection, |c| c.selection);
                    self.composition = Some(Composition {
                        revision: snapshot.revision,
                        selection,
                        text: text.clone(),
                    });
                    session.set_composing(id, true);
                }
                return Ok(true);
            }
            egui::Event::Ime(egui::ImeEvent::Commit(text)) if !self.settings.read_only => {
                if let Some(composition) = self.composition.take() {
                    self.selection = composition.selection;
                } else if text.is_empty() {
                    return Ok(true);
                }
                session.set_composing(id, false);
                session.end_undo_group();
                if self.has_others() {
                    self.edit_carets(id, session, snapshot, now, |_, selection| {
                        let head = selection.range().start + text.len();
                        Some((
                            BufferEdit::new(selection.range(), text.as_str()),
                            TextSelection { anchor: head, head },
                        ))
                    })?;
                } else {
                    self.replace_selection(id, session, snapshot, text.clone(), now)?;
                }
                session.end_undo_group();
                return Ok(true);
            }
            egui::Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                ..
            } if self.is_composing() => {
                self.cancel_composition(session, id);
                ui.memory_mut(|memory| memory.interrupt_ime());
                return Ok(true);
            }
            _ => {}
        }
        if self.is_composing() {
            return Ok(matches!(
                event,
                egui::Event::Key { .. }
                    | egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::Cut
            ));
        }
        if let Some(handled) = self.line_clipboard_event(ui, id, session, snapshot, event, now)? {
            return Ok(handled);
        }
        if let Some(handled) = self.pair_event(id, session, snapshot, event, now)? {
            return Ok(handled);
        }
        if self.has_others()
            && let Some(handled) = self.multi_caret_event(ui, id, session, snapshot, event, now)?
        {
            return Ok(handled);
        }
        match event {
            egui::Event::Text(text) if matches!(text.as_str(), "\n" | "\r" | "\t") => Ok(true),
            egui::Event::Text(text) | egui::Event::Paste(text) => {
                if !self.settings.read_only {
                    let paste = matches!(event, egui::Event::Paste(_));
                    if paste {
                        session.end_undo_group();
                    }
                    if !paste
                        && self.settings.smart_indent
                        && self.selection.range().is_empty()
                        && matches!(text.as_str(), "}" | "]" | ")")
                        && self.selection.head
                            > snapshot
                                .text
                                .line_start(snapshot.text.line_of(self.selection.head))
                        && whitespace::leading_end(
                            &snapshot.text,
                            snapshot.text.line_of(self.selection.head),
                            self.selection.head,
                        ) == self.selection.head
                    {
                        let target = whitespace::backspace(
                            &snapshot.text,
                            self.selection.head,
                            self.settings.indentation,
                        );
                        let head = target + text.len();
                        session.end_undo_group();
                        self.apply_edit(
                            id,
                            session,
                            snapshot,
                            TextEdit {
                                range: target..self.selection.head,
                                replacement: text.clone(),
                            },
                            TextSelection { anchor: head, head },
                            now,
                        )?;
                        session.end_undo_group();
                    } else {
                        self.replace_selection(id, session, snapshot, text.clone(), now)?;
                    }
                    if paste {
                        session.end_undo_group();
                    }
                }
                Ok(true)
            }
            egui::Event::Copy | egui::Event::Cut => {
                if !self.selection.range().is_empty() {
                    ui.ctx()
                        .copy_text(snapshot.text.slice(self.selection.range()).to_string());
                    if matches!(event, egui::Event::Cut) && !self.settings.read_only {
                        session.end_undo_group();
                        self.replace_selection(id, session, snapshot, String::new(), now)?;
                        session.end_undo_group();
                    }
                }
                Ok(true)
            }
            egui::Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } => {
                let primary = modifiers.command;
                let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
                let word = modifiers.alt || (!mac && modifiers.ctrl);
                if primary && !modifiers.alt {
                    match key {
                        egui::Key::A => {
                            self.clear_others();
                            self.selection = TextSelection {
                                anchor: 0,
                                head: snapshot.text.len(),
                            };
                            session.end_undo_group();
                            return Ok(true);
                        }
                        // The UI runtime adds a Copy, Cut or Paste event
                        // for these chords; the key itself does nothing.
                        egui::Key::C | egui::Key::X | egui::Key::V => return Ok(true),
                        egui::Key::Z | egui::Key::Y => {
                            if !self.settings.read_only {
                                session.end_undo_group();
                                let before = snapshot.revision;
                                session.history(if modifiers.shift || *key == egui::Key::Y {
                                    HistoryAction::Redo
                                } else {
                                    HistoryAction::Undo
                                })?;
                                *snapshot = session.snapshot()?;
                                self.selection =
                                    map_selection(session, before, snapshot, self.selection)?;
                                self.preferred_column = None;
                            }
                            return Ok(true);
                        }
                        _ => {}
                    }
                }
                let head = self.selection.head;
                // The line the caret is drawn on (a fold's first, beside it).
                let row = self.folding.visible_line(&snapshot.text, head);
                let body = snapshot.text.line_range(row);
                let selection = self.selection.range();
                if self.move_carets(ui, snapshot, *key, *modifiers, page) {
                    session.end_undo_group();
                    return Ok(true);
                }
                match key {
                    egui::Key::Backspace | egui::Key::Delete => {
                        if !self.settings.read_only {
                            if selection.is_empty() {
                                let target = if *key == egui::Key::Backspace {
                                    if mac && primary {
                                        body.start
                                    } else if word {
                                        word_boundary(&snapshot.text, head, false)
                                    } else {
                                        if self.settings.smart_indent {
                                            whitespace::backspace(
                                                &snapshot.text,
                                                head,
                                                self.settings.indentation,
                                            )
                                        } else {
                                            snapshot.text.previous_grapheme(head)
                                        }
                                    }
                                } else if mac && primary {
                                    body.end
                                } else if word {
                                    word_boundary(&snapshot.text, head, true)
                                } else {
                                    snapshot.text.next_grapheme(head)
                                };
                                self.selection.anchor = target;
                            }
                            self.replace_selection(id, session, snapshot, String::new(), now)?;
                        }
                        Ok(true)
                    }
                    egui::Key::Enter | egui::Key::Tab if !primary && !modifiers.alt => {
                        // A Markdown table: lined up, and on to the next cell.
                        if *key == egui::Key::Tab
                            && !self.settings.read_only
                            && self.language == Some("markdown")
                            && self.selection.range().is_empty()
                        {
                            let whole = snapshot.text.to_string();
                            if let Some((range, replacement, at)) =
                                md_table::tab(&whole, self.selection.head, modifiers.shift)
                            {
                                let caret = range.start + at;
                                session.end_undo_group();
                                self.apply_edit(
                                    id,
                                    session,
                                    snapshot,
                                    TextEdit { range, replacement },
                                    TextSelection { anchor: caret, head: caret },
                                    now,
                                )?;
                                session.end_undo_group();
                                return Ok(true);
                            }
                        }
                        if !self.settings.read_only {
                            if *key == egui::Key::Enter {
                                let (edit, head) = whitespace::newline(
                                    &snapshot.text,
                                    self.selection,
                                    self.settings.indentation,
                                    self.settings.smart_indent,
                                );
                                session.end_undo_group();
                                self.apply_buffer_edit(
                                    id,
                                    session,
                                    snapshot,
                                    edit,
                                    TextSelection { anchor: head, head },
                                    now,
                                )?;
                                session.end_undo_group();
                            } else if modifiers.shift || !self.selection.range().is_empty() {
                                let range = self.selection.range();
                                let first =
                                    snapshot.text.line_start(snapshot.text.line_of(range.start));
                                let last = snapshot
                                    .text
                                    .line_start(snapshot.text.line_of(range.end) + 1);
                                if last - first > 256 * 1024 {
                                    let source = snapshot.clone();
                                    let selection = self.selection;
                                    let style = self.settings.indentation;
                                    let outdent = modifiers.shift;
                                    self.indent_job = Some((
                                        source.revision,
                                        selection,
                                        background::Job::start(ui.ctx(), move |cancel| {
                                            whitespace::indent_cancellable(
                                                &source.text,
                                                selection,
                                                style,
                                                outdent,
                                                cancel,
                                            )
                                        }),
                                    ));
                                } else {
                                    let (edit, selection) = whitespace::indent(
                                        &snapshot.text,
                                        self.selection,
                                        self.settings.indentation,
                                        modifiers.shift,
                                    );
                                    session.end_undo_group();
                                    self.apply_buffer_edit(
                                        id, session, snapshot, edit, selection, now,
                                    )?;
                                    session.end_undo_group();
                                }
                            } else {
                                let text = if self.settings.indentation == Indentation::Tabs {
                                    "\t".into()
                                } else {
                                    " ".repeat(
                                        self.settings.indentation.width()
                                            - snapshot.text.column(head)
                                                % self.settings.indentation.width(),
                                    )
                                };
                                self.replace_selection(id, session, snapshot, text, now)?;
                            }
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            _ => Ok(false),
        }
    }
}
/// Occurrences aren't looked for in longer lines (minified code).
const MAX_OCCURRENCE_LINE: usize = 4096;
/// The bytes of a visible row given to screen readers and scripts.
const MAX_DESCRIBED_ROW: usize = 4096;

impl EditorView {
    /// What to highlight elsewhere: for a bare caret, the name it's on
    /// (IntelliJ's identifier under the caret: not a keyword, string or
    /// comment), as a whole word; a selected word (whole words), or another
    /// short selection within a line (exactly).
    fn occurrence(&self, snapshot: &TextSnapshot) -> Option<(String, bool)> {
        let text = &snapshot.text;
        let range = self.selection.range();
        if range.is_empty() && !self.has_others() {
            let head = range.start.min(text.len());
            let at = if class(text, head) == 1 {
                head
            } else if head > 0 && class(text, text.previous_grapheme(head)) == 1 {
                text.previous_grapheme(head)
            } else {
                return None;
            };
            let word = word_at(text, at);
            if word.is_empty() || word.len() > 128 {
                return None;
            }
            let name = text.slice(word.clone()).to_string();
            if name.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            let plain = self.syntax_highlights.as_ref().is_none_or(|observation| {
                observation.highlights_in(word.clone()).iter().all(|h| {
                    !["keyword", "string", "comment", "number", "boolean", "constant.builtin"]
                        .iter()
                        .any(|kind| h.capture.starts_with(kind))
                })
            });
            return plain.then_some((name, true));
        }
        if range.is_empty()
            || range.len() > 128
            || text.line_of(range.start) != text.line_of(range.end)
        {
            return None;
        }
        let selected = text.slice(range.clone()).to_string();
        if selected.trim().is_empty() {
            return None;
        }
        let word = class(text, range.start) == 1 && word_at(text, range.start) == range;
        Some((selected, word))
    }
}

/// The columns of `line`'s indentation; `None` for a blank line.
fn line_indent(text: &TextBuffer, line: usize) -> Option<usize> {
    if line >= text.line_count() {
        return None;
    }
    let range = text.line_range(line);
    let mut byte = range.start;
    while byte < range.end {
        match text.byte(byte) {
            Some(b' ' | b'\t') => byte += 1,
            Some(b'\r') => return None,
            Some(_) => return Some(text.column(byte)),
            None => return None,
        }
    }
    None
}

/// A blank line's guides: as deep as the lines around it both are (a
/// blank line inside a block keeps the block's guide going).
fn blank_line_indent(text: &TextBuffer, line: usize) -> usize {
    let near = |lines: &mut dyn Iterator<Item = usize>| {
        lines.take(64).find_map(|other| line_indent(text, other)).unwrap_or(0)
    };
    let before = near(&mut (0..line).rev());
    let after = near(&mut (line + 1..text.line_count()));
    before.min(after)
}

/// Whether the text was replaced whole since `before` (it was `old_len`
/// long then): no record of the edits, or one edit over all of it.
fn replaced_whole(session: &dyn TextSession, before: u64, old_len: usize) -> Result<bool, EditorError> {
    Ok(match session.changes_since(before)? {
        None => true,
        Some(commits) => commits.iter().any(|commit| {
            commit.changes.as_ref().is_none_or(|changes| {
                old_len > 0 && changes.iter().any(|c| c.range.start == 0 && c.range.end >= old_len)
            })
        }),
    })
}

/// How far from its old line a caret's line is looked for in replaced text.
const CARET_LINES: usize = 500;

/// `selection` (of `old`) in `new`, which replaced it whole: each end on the
/// line with the same text as its line had, nearest where it was, at the
/// same column; else on the same line number.
fn selection_by_lines(old: &TextBuffer, new: &TextBuffer, selection: TextSelection) -> TextSelection {
    let find = |byte: usize| {
        let byte = byte.min(old.len());
        let line = old.line_of(byte);
        let into = byte - old.line_start(line);
        let text = old.range_text(old.line_range(line));
        let last = new.line_count().saturating_sub(1);
        let found = (0..=CARET_LINES)
            .find_map(|distance| {
                [line.checked_sub(distance), Some(line + distance)]
                    .into_iter()
                    .flatten()
                    .filter(|&candidate| candidate <= last)
                    .find(|&candidate| new.range_text(new.line_range(candidate)) == text)
            })
            .unwrap_or(line.min(last));
        let range = new.line_range(found);
        new.clamp_boundary((range.start + into).min(range.end))
    };
    TextSelection {
        anchor: find(selection.anchor),
        head: find(selection.head),
    }
}

#[cfg(test)]
mod reload_caret_tests {
    use super::*;

    /// A file reloaded with a line added above keeps the caret on its line
    /// and column; a line that's gone leaves it on the same line number.
    #[test]
    fn the_caret_stays_on_its_line_when_the_text_is_replaced() {
        let old = TextBuffer::from("package sample

fun first() {}
");
        let new = TextBuffer::from("// added outside
package sample

fun first() {}
");
        let at = |text: &TextBuffer, line: usize, column: usize| text.line_start(line) + column;
        let end_of_package = at(&old, 0, "package sample".len());
        let caret = selection_by_lines(&old, &new, TextSelection { anchor: end_of_package, head: end_of_package });
        assert_eq!(caret.head, at(&new, 1, "package sample".len()));
        let inside_fun = at(&old, 2, 4);
        let selection = selection_by_lines(&old, &new, TextSelection { anchor: end_of_package, head: inside_fun });
        assert_eq!((selection.anchor, selection.head), (at(&new, 1, 14), at(&new, 3, 4)));
        let renamed = TextBuffer::from("package other

fun first() {}
");
        let caret = selection_by_lines(&old, &renamed, TextSelection { anchor: 3, head: 3 });
        assert_eq!(caret.head, 3, "same line number and column");
    }
}

fn map_selection(
    session: &dyn TextSession,
    before: u64,
    after: &TextSnapshot,
    selection: TextSelection,
) -> Result<TextSelection, EditorError> {
    Ok(map_selections(session, before, after, &[selection])?[0])
}
fn map_selections(
    session: &dyn TextSession,
    before: u64,
    after: &TextSnapshot,
    selections: &[TextSelection],
) -> Result<Vec<TextSelection>, EditorError> {
    if before == after.revision {
        return Ok(selections.to_vec());
    }
    if let Some(commits) = session.changes_since(before)?
        && commits.iter().all(|commit| commit.changes.is_some())
    {
        let changes: Vec<_> = commits
            .iter()
            .flat_map(|commit| commit.changes.as_ref().unwrap())
            .collect();
        return Ok(selections
            .iter()
            .map(|&selection| {
                changes
                    .iter()
                    .fold(selection, |selection, change| selection.mapped(change))
            })
            .collect());
    }
    // A replacement or journal gap invalidates position knowledge. Clamp to
    // valid positions rather than diffing a potentially enormous document on UI.
    Ok(selections
        .iter()
        .map(|selection| TextSelection {
            anchor: after.text.clamp_boundary(selection.anchor),
            head: after.text.clamp_boundary(selection.head),
        })
        .collect())
}
fn character_class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if ch.is_alphanumeric() || ch == '_' {
        1
    } else if unicode_width::UnicodeWidthChar::width(ch) == Some(0) {
        3
    } else {
        2
    }
}
fn class(text: &TextBuffer, byte: usize) -> u8 {
    if byte >= text.len() {
        return 0;
    }
    let (chunk, start) = text.chunk_at(byte);
    character_class(chunk[byte - start..].chars().next().unwrap())
}
/// Scan leaf slices rather than performing a tree lookup for every character.
/// The web address in `line` around byte `at`: `http(s)://` to the first
/// space, quote or bracket, without trailing punctuation.
pub(crate) fn url_at(line: &str, at: usize) -> Option<Range<usize>> {
    let mut search = 0;
    while let Some(found) = line[search..].find("http") {
        let start = search + found;
        let rest = &line[start..];
        if rest.starts_with("https://") || rest.starts_with("http://") {
            // Up to a space, a quote or a bracket it didn't open.
            let mut depth = 0i32;
            let len = rest
                .char_indices()
                .find(|&(_, c)| match c {
                    '(' | '[' => {
                        depth += 1;
                        false
                    }
                    ')' | ']' if depth > 0 => {
                        depth -= 1;
                        false
                    }
                    c => c.is_whitespace() || "\"'<>`)]}".contains(c),
                })
                .map_or(rest.len(), |(at, _)| at);
            let url = rest[..len].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            let end = start + url.len();
            if (start..end).contains(&at) && url.len() > "https://".len() {
                return Some(start..end);
            }
            search = end.max(start + 4);
        } else {
            search = start + 4;
        }
    }
    None
}

/// Zero-width marks inherit their surrounding run, preserving grapheme words.
fn run_boundary(text: &TextBuffer, from: usize, category: u8, forward: bool) -> usize {
    let mut byte = from;
    if forward {
        while byte < text.len() {
            let (chunk, start) = text.chunk_at(byte);
            for (offset, ch) in chunk[byte - start..].char_indices() {
                let current = character_class(ch);
                if current != category && current != 3 {
                    return byte + offset;
                }
            }
            byte = start + chunk.len();
        }
    } else {
        while byte > 0 {
            let (chunk, start) = text.chunk_at(byte - 1);
            for (offset, ch) in chunk[..byte - start].char_indices().rev() {
                let current = character_class(ch);
                if current != category && current != 3 {
                    return start + offset + ch.len_utf8();
                }
            }
            byte = start;
        }
    }
    byte
}
fn word_boundary(text: &TextBuffer, from: usize, forward: bool) -> usize {
    if forward {
        let category = class(text, from);
        let edge = run_boundary(text, from, category, true);
        if category != 0 && class(text, edge) == 0 {
            run_boundary(text, edge, 0, true)
        } else {
            edge
        }
    } else {
        // Only indentation before the caret: to the end of the line above
        // (the indentation and the line break), not into its last word, as
        // IntelliJ does.
        let row = text.line_of(from);
        if row > 0 && text.leading_whitespace_end(row, from) >= from {
            return text.line_range(row - 1).end;
        }
        let edge = run_boundary(text, from, 0, false);
        if edge == 0 {
            0
        } else {
            run_boundary(text, edge, class(text, text.previous_grapheme(edge)), false)
        }
    }
}
/// The word (or run of other characters) at `byte`.
pub fn word_at(text: &TextBuffer, byte: usize) -> Range<usize> {
    word_range(text, byte)
}
impl EditorView {
    /// How rendered doc comments look.
    fn doc_style(&self, ui: &egui::Ui, metrics: &layout::Metrics) -> docs::Style {
        let normal = ui.visuals().text_color();
        docs::Style {
            font: egui::FontId::proportional(metrics.font.size * 0.95),
            mono: egui::FontId::monospace(metrics.font.size * 0.88),
            text: self.syntax_palette.format("comment.documentation", normal).0,
            code: normal,
            code_background: self.syntax_palette.current_line,
            link: self.syntax_palette.format("function", normal).0,
            tag: self.syntax_palette.format("keyword", normal).0,
        }
    }

    /// The rows each rendered doc comment hides below its rendering, which
    /// is shorter than its source: measured again when the text, the
    /// width or the font changes.
    fn doc_shrinks(
        &mut self,
        ui: &egui::Ui,
        snapshot: &TextSnapshot,
        metrics: &layout::Metrics,
        wrap_width: Option<usize>,
        viewport: egui::Rect,
    ) -> Vec<(f32, usize)> {
        // As wide as the view, wherever it's scrolled sideways: a comment
        // keeps its lines (and height) while the code scrolls under it.
        let right = viewport.width();
        if !self.settings.render_docs || self.composition.is_some() || self.diff_active() {
            return Vec::new();
        }
        // The blocks of this revision, before they're measured: text changed
        // outside (a formatter, detekt's autocorrect) arrives before a frame,
        // and with last revision's blocks every doc comment was shown at its
        // source's height for that frame, then rendered again: a flicker.
        refresh_doc_blocks(&mut self.doc_blocks, &self.facts, self.language, snapshot);
        let Some((revision, blocks)) = self.doc_blocks.as_ref() else {
            return Vec::new();
        };
        if *revision != snapshot.revision {
            return Vec::new();
        }
        let key = (snapshot.revision, std::sync::Arc::as_ptr(blocks) as usize, right.round() as u32, metrics.font.size.to_bits());
        if self.doc_heights.as_ref().is_none_or(|(at, _)| *at != key) || !self.doc_heights_complete {
            let text = &snapshot.text;
            let wrap = self
                .wrapping
                .index
                .as_ref()
                .filter(|index| wrap_width.is_some() && index.snapshot.revision == snapshot.revision);
            let row = |line: usize| {
                if line >= text.line_count() {
                    wrap.map_or(text.line_count(), |w| w.rows())
                } else {
                    wrap.map_or(line, |w| w.visual_row(text.line_start(line)))
                }
            };
            let style = self.doc_style(ui, metrics);
            let measured = &mut self.doc_measured;
            // Forget blocks long gone, now and then.
            if measured.len() > blocks.len() * 4 + 64 {
                measured.clear();
            }
            // The blocks above the view and in it are measured now (they
            // place what's shown); those below as time allows, a few ms a
            // frame, at their source's height till then. Opening a file
            // with many doc comments measured them all in its first frame.
            let shown_rows = ((viewport.bottom() + viewport.height()) / metrics.height) as usize + 1;
            let until = std::time::Instant::now() + std::time::Duration::from_millis(3);
            let mut complete = true;
            let heights = blocks
                .iter()
                .map(|block| {
                    let line = text.line_of(block.start);
                    let first = row(line);
                    let end = row(text.line_of(block.end) + 1);
                    let source = text.range_text(block.clone());
                    let indent = source.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                    let room = (end - first) as f32 * metrics.height - if end - first == 1 { 2.0 } else { 8.0 };
                    let width = docs::text_width(right, indent, metrics.cell);
                    let hash = {
                        use std::hash::{Hash, Hasher};
                        let mut hasher = std::hash::DefaultHasher::new();
                        source.hash(&mut hasher);
                        (&style.font, &style.mono).hash(&mut hasher);
                        hasher.finish()
                    };
                    let at = (hash, width.to_bits(), room.to_bits(), metrics.font.size.to_bits());
                    let height = match measured.get(&at) {
                        Some(height) => Some(*height),
                        None if first <= shown_rows || std::time::Instant::now() < until => {
                            let height = docs::galley(ui, &docs::strip(&source), &style, width, room).size().y;
                            measured.insert(at, height);
                            Some(height)
                        }
                        None => {
                            complete = false;
                            None
                        }
                    };
                    let shown = height.map_or((end - first) as f32, |height| {
                        ((height + 8.0) / metrics.height).clamp(1.0, (end - first) as f32)
                    });
                    docs::DocHeight { line, last_line: text.line_of(block.end), first, end, shown }
                })
                .collect();
            self.doc_heights = Some((key, heights));
            self.doc_heights_complete = complete;
            if !complete {
                ui.ctx().request_repaint();
            }
        }
        let heights = &self.doc_heights.as_ref().unwrap().1;
        heights
            .iter()
            .filter(|h| !self.raw_docs.contains(&h.line) && !self.folding.collapsed_at(&snapshot.text, h.line))
            .map(|h| (h.first as f32 + h.shown, h.end))
            .collect()
    }

    /// The source byte of the reference drawn at `local` in `doc`'s
    /// rendering: a word in the links' colour, found in the comment's
    /// source as `[word]` (KDoc's, rustdoc's), else as the word itself.
    fn doc_reference(&self, text: &TextBuffer, doc: &docs::DocText, local: egui::Vec2, link: egui::Color32) -> Option<usize> {
        let galley = &doc.galley;
        let rendered = galley.text();
        let at = galley.cursor_from_pos(local).index.0;
        let chars = docs::word_at(rendered, at);
        if chars.is_empty() {
            return None;
        }
        let byte_of = |char: usize| rendered.char_indices().nth(char).map_or(rendered.len(), |(i, _)| i);
        let (start, end) = (byte_of(chars.start), byte_of(chars.end));
        let linked = galley
            .job
            .sections
            .iter()
            .any(|section| section.byte_range.start.0 <= start && start < section.byte_range.end.0 && section.format.color == link);
        if !linked {
            return None;
        }
        let word = &rendered[start..end];
        let (_, blocks) = self.doc_blocks.as_ref()?;
        let block = blocks.iter().find(|block| text.line_of(block.start) == doc.line)?;
        let source = text.range_text(block.clone());
        let found = source
            .match_indices(word)
            .find(|(i, _)| {
                let before = source[..*i].chars().next_back();
                let after = source[i + word.len()..].chars().next();
                let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                boundary(before) && boundary(after) && (before == Some('[') || before == Some('.'))
            })
            .or_else(|| {
                source.match_indices(word).find(|(i, _)| {
                    let before = source[..*i].chars().next_back();
                    let after = source[i + word.len()..].chars().next();
                    let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                    boundary(before) && boundary(after)
                })
            })?;
        Some(block.start + found.0)
    }

    /// Copy with text selected in a rendered doc comment takes it.
    fn doc_text_event(&self, ui: &egui::Ui, event: &egui::Event) -> bool {
        let Some(selection) = self.doc_selection.filter(|s| s.anchor != s.head) else {
            return false;
        };
        let Some(doc) = self.docs_text.iter().find(|d| d.line == selection.line) else {
            return false;
        };
        match event {
            egui::Event::Copy => ui.ctx().copy_text(docs::chars(doc.galley.text(), selection.range())),
            egui::Event::Cut => {}
            _ => return false,
        }
        true
    }
}

fn word_range(text: &TextBuffer, from: usize) -> Range<usize> {
    let category = class(text, from);
    run_boundary(text, from, category, false)..run_boundary(text, from, category, true)
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod everyday_tests;

#[cfg(test)]
mod syntax_tests;

#[cfg(test)]
mod carets_tests;

#[cfg(test)]
mod lines_tests;

#[cfg(test)]
mod comments_tests;

#[cfg(test)]
mod pairs_tests;

#[cfg(test)]
mod polish_tests;

#[cfg(test)]
mod keys_tests;

/// A gutter mark: Run's green triangle, a passed test's tick, a failed
/// one's cross, centred on `center` and sized to a line `line` tall (16 at
/// the default font).
fn paint_mark(painter: &egui::Painter, center: egui::Pos2, line: f32, kind: GutterMarkKind, hovered: bool) {
    let green = egui::Color32::from_rgb(0x5F, 0xB8, 0x65);
    let red = egui::Color32::from_rgb(0xE0, 0x55, 0x55);
    let ink = match kind {
        GutterMarkKind::Run | GutterMarkKind::Passed => green,
        GutterMarkKind::Failed => red,
        GutterMarkKind::Implemented => egui::Color32::from_rgb(0x4D, 0xB6, 0xAC),
        GutterMarkKind::Link => egui::Color32::from_rgb(0xE0, 0x8E, 0x45),
    };
    let s = (line / 16.0).clamp(0.75, 3.0);
    if hovered {
        painter.circle_filled(center, 8.0 * s, ink.gamma_multiply(0.25));
    }
    match kind {
        GutterMarkKind::Run => {
            // Its box centred, not its points: as wide (8.5) as it's tall (10).
            let points = vec![
                center + egui::vec2(-4.25, -5.0) * s,
                center + egui::vec2(4.25, 0.0) * s,
                center + egui::vec2(-4.25, 5.0) * s,
            ];
            painter.add(egui::Shape::convex_polygon(points, ink, egui::Stroke::NONE));
        }
        GutterMarkKind::Passed => {
            painter.circle_stroke(center, 5.5 * s, egui::Stroke::new(1.4 * s, ink));
            painter.line(
                vec![
                    center + egui::vec2(-3.0, 0.0) * s,
                    center + egui::vec2(-0.8, 2.4) * s,
                    center + egui::vec2(3.2, -2.6) * s,
                ],
                egui::Stroke::new(1.6 * s, ink),
            );
        }
        GutterMarkKind::Implemented => {
            // A ring with an arrow down, as IntelliJ's: implemented below.
            painter.circle_stroke(center, 5.5 * s, egui::Stroke::new(1.3 * s, ink));
            let stroke = egui::Stroke::new(1.5 * s, ink);
            painter.line_segment(
                [center + egui::vec2(0.0, -3.0) * s, center + egui::vec2(0.0, 2.8) * s],
                stroke,
            );
            painter.line(
                vec![
                    center + egui::vec2(-2.4, 0.6) * s,
                    center + egui::vec2(0.0, 3.0) * s,
                    center + egui::vec2(2.4, 0.6) * s,
                ],
                stroke,
            );
        }
        GutterMarkKind::Link => {
            // A box with an arrow out of its corner: "opens elsewhere".
            let stroke = egui::Stroke::new(1.3 * s, ink);
            let (l, t, r, b) = (-4.5 * s, -3.0 * s, 3.0 * s, 4.5 * s);
            painter.line(
                vec![
                    center + egui::vec2(-1.0 * s, t),
                    center + egui::vec2(l, t),
                    center + egui::vec2(l, b),
                    center + egui::vec2(r, b),
                    center + egui::vec2(r, 1.0 * s),
                ],
                stroke,
            );
            painter.line_segment([center + egui::vec2(-0.5, 0.5) * s, center + egui::vec2(4.5, -4.5) * s], stroke);
            painter.line(
                vec![
                    center + egui::vec2(1.0, -4.5) * s,
                    center + egui::vec2(4.5, -4.5) * s,
                    center + egui::vec2(4.5, -1.0) * s,
                ],
                stroke,
            );
        }
        GutterMarkKind::Failed => {
            painter.circle_stroke(center, 5.5 * s, egui::Stroke::new(1.4 * s, ink));
            let stroke = egui::Stroke::new(1.6 * s, ink);
            let d = 2.5 * s;
            painter.line_segment([center + egui::vec2(-d, -d), center + egui::vec2(d, d)], stroke);
            painter.line_segment([center + egui::vec2(d, -d), center + egui::vec2(-d, d)], stroke);
        }
    }
}

/// A squiggle from `left` to `right` about `baseline`: IntelliJ's wave, two
/// pixels high, a step every two.
fn wave(left: f32, right: f32, baseline: f32) -> Vec<egui::Pos2> {
    let mut points = Vec::with_capacity(((right - left) / 2.0) as usize + 2);
    let mut x = left;
    let mut up = false;
    while x < right {
        points.push(egui::pos2(x, if up { baseline - 1.0 } else { baseline + 1.0 }));
        up = !up;
        x += 2.0;
    }
    points.push(egui::pos2(right, if up { baseline - 1.0 } else { baseline + 1.0 }));
    points
}

/// The doc comments' blocks of `snapshot`'s revision in `blocks`: the
/// analysis' (`facts`), else found in the text.
fn refresh_doc_blocks(
    blocks: &mut Option<(u64, std::sync::Arc<Vec<Range<usize>>>)>,
    facts: &facts::ShownFacts,
    language: Option<&'static str>,
    snapshot: &TextSnapshot,
) {
    if facts.revision == snapshot.revision && facts.is_set() {
        if blocks
            .as_ref()
            .is_none_or(|(at, found)| *at != snapshot.revision || !std::sync::Arc::ptr_eq(found, &facts.doc_blocks))
        {
            *blocks = Some((snapshot.revision, facts.doc_blocks.clone()));
        }
    } else if blocks.as_ref().is_none_or(|(at, _)| *at != snapshot.revision)
        && language.is_some_and(crate::syntax::facts::has_doc_comments)
    {
        let _scope = bedtime_ui::perf::scope("editor: doc blocks scanned");
        *blocks = Some((
            snapshot.revision,
            std::sync::Arc::new(docs::blocks_in(&snapshot.text.to_string())),
        ));
    }
}
