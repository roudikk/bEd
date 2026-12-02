//! Code editing for workbench apps: the editor (`editor`), tree-sitter
//! analysis (`syntax`), the Structure panel (`structure`) and the TODOs panel
//! (`todos`), installed by `CodePlugin`.
pub mod debugging;
pub mod editor;
pub mod everywhere;
mod goto;
pub mod bookmarks;
pub mod problems;
mod postfix;
pub mod scratches;
pub mod coverage;
pub mod imports;
pub mod interfaces;
mod snippets;
pub mod local_history;
mod templates;
pub mod hierarchy;
pub mod history;
pub mod keymap;
pub mod lint;
pub mod lsp;
pub mod runnables;
pub mod structure;
pub mod syntax;
pub mod todos;

#[cfg(feature = "persistence")]
pub use editor::{
    AutoCloseBrackets, FormatOnSave, HighlightOccurrences, InsertFinalNewline, LineNumbers,
    TrimTrailingWhitespace, WrapLines,
};
pub use editor::{
    ASIDE_SWITCH_WIDTH, AsideMode, Baseline, BlameCommit, EditorAside, FileBlame, LineBaselines,
    ClickClaims, CloseComparison, GutterLink, GutterLinks, LocalInlayHints, CodePlugin, ComparisonRequest, EditorComparison, TransientComparison, EditorDefaults, EditorPanel, ToggleWordWrap,
    SymbolClicked, draw_editor, navigate_change, scroll_line_to_top,
};
pub use goto::{GoToLine, RecentFiles, Switcher};
pub use structure::{GoToSymbol, StructurePanel};
pub use todos::TodoPanel;
pub use problems::ProblemsPanel;
