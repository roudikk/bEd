//! The editor as a workbench panel: a viewer of text documents. Its text and
//! history are the panel's document (`DocumentReference`); the panel keeps
//! only the view (selection, scroll, composition).
use super::*;
use bedtime_document::{TextOpenState, TextPosition};
use bedtime_ui::UiContext;
use bedtime_workbench::PanelsAppExt as _;
#[cfg(feature = "persistence")]
use bedtime_workbench::persistence::ReflectPersist;
use bedtime_workbench::{
    BedtimeWorldExt, DocumentDraft, DocumentError, DocumentHandle, DocumentId, DocumentReference,
    DocumentStatus, DocumentUndoGroup, EditOptions, Notification, Panel, PanelPresentation, Reveal,
    ViewersAppExt,
};
use bevy::prelude::*;

/// Registers the editor as the default viewer for text files, analyses the
/// documents editors show, and keeps Structure following the focused editor.
pub struct CodePlugin;

#[cfg(feature = "persistence")]
bedtime_workbench::settings! {
    "Editor" {
        /// Wrap long lines at the editor's width (View ▸ Word Wrap changes one editor).
        pub WrapLines: bool {
            default: false,
            key: "editor.wrap",
            label: "Wrap lines",
            apply: |world, wrap| world.resource_mut::<EditorDefaults>().wrap = *wrap,
        }
        pub LineNumbers: bool {
            default: true,
            key: "editor.line_numbers",
            label: "Line numbers",
            apply: |world, shown| world.resource_mut::<EditorDefaults>().line_numbers = *shown,
        }
        pub HighlightOccurrences: bool {
            default: true,
            key: "editor.highlight_occurrences",
            label: "Highlight matches",
            description: "Highlight the other occurrences of the name at the caret, or of the selected text",
            apply: |world, on| world.resource_mut::<EditorDefaults>().highlight_occurrences = *on,
        }
        pub WildcardImports: bool {
            default: false,
            key: "editor.wildcard_imports",
            label: "Wildcard imports",
            description: "Optimize Imports may fold a package's imports into one `.*` import, as the language server does (IntelliJ's style). Off, Kotlin's and Java's imports stay one a line",
            apply: |world, on| world.resource_mut::<EditorDefaults>().wildcard_imports = *on,
        }
        pub FormatOnSave: bool {
            default: false,
            key: "editor.format_on_save",
            label: "Format on save",
            description: "With the language server, when saving (not when autosaving)",
            apply: |world, on| world.resource_mut::<EditorDefaults>().format_on_save = *on,
        }
        pub TrimTrailingWhitespace: bool {
            default: false,
            key: "editor.trim_trailing_whitespace",
            label: "Trim line ends",
            description: "Remove whitespace at the ends of lines when saving",
            apply: |world, on| world.resource_mut::<EditorDefaults>().trim_trailing_whitespace = *on,
        }
        pub InsertFinalNewline: bool {
            default: false,
            key: "editor.insert_final_newline",
            label: "Final newline",
            description: "End files with a newline when saving",
            apply: |world, on| world.resource_mut::<EditorDefaults>().insert_final_newline = *on,
        }
        pub Breadcrumbs: bool {
            default: true,
            key: "editor.breadcrumbs",
            label: "Breadcrumbs",
            description: "Where the caret is in the file's structure, above the text",
            apply: |world, shown| world.resource_mut::<EditorDefaults>().breadcrumbs = *shown,
        }
        pub ChangeMarks: bool {
            default: true,
            key: "editor.change_marks",
            label: "Change marks",
            description: "Mark lines changed since the last commit in the gutter",
            apply: |world, on| world.resource_mut::<EditorDefaults>().change_marks = *on,
        }
        pub InlineBlame: bool {
            default: true,
            key: "editor.inline_blame",
            label: "Inline blame",
            description: "Who last changed the caret's line, faint after its text",
            apply: |world, on| world.resource_mut::<EditorDefaults>().inline_blame = *on,
        }
        pub RightMargin: f32 {
            default: 120.0,
            key: "editor.right_margin",
            label: "Right margin",
            description: "A guide line at this column; 0 for none",
            ui: slider(0.0..=200.0).decimals(0),
            apply: |world, column| world.resource_mut::<EditorDefaults>().right_margin = bedtime_workbench::settings::limit(*column, 0.0..=200.0, 120.0).round() as usize,
        }
        pub TabLimit: f32 {
            default: 0.0,
            key: "editor.tab_limit",
            label: "Tab limit",
            description: "Editors in an area before opening another closes the leftmost unmodified, unpinned one; 0 for no limit",
            ui: slider(0.0..=40.0).decimals(0),
            apply: |world, limit| world.resource_mut::<EditorDefaults>().tab_limit = bedtime_workbench::settings::limit(*limit, 0.0..=40.0, 0.0).round() as usize,
        }
        pub RenderDocComments: bool {
            default: true,
            key: "editor.render_doc_comments",
            label: "Rendered doc comments",
            description: "Doc comments drawn as formatted text, as IntelliJ's Reader Mode; the gutter's pencil (or the caret going in) shows the source",
            apply: |world, on| world.resource_mut::<EditorDefaults>().render_docs = *on,
        }
        pub InlayHintsShown: bool {
            default: true,
            key: "editor.inlay_hints",
            label: "Inlay hints",
            description: "The language server's inferred types and parameter names, faint after their lines",
            apply: |world, on| world.resource_mut::<EditorDefaults>().inlay_hints = *on,
        }
        pub CodeLensShown: bool {
            default: false,
            key: "editor.code_lens",
            label: "Code lens",
            description: "Usage and implementation counts from the language server, after their declarations",
            apply: |world, on| world.resource_mut::<EditorDefaults>().code_lens = *on,
        }
        pub Minimap: bool {
            default: true,
            key: "editor.minimap",
            label: "Minimap",
            description: "The whole file in a strip at the right (VS Code's): click or drag to go there",
            apply: |world, on| world.resource_mut::<EditorDefaults>().minimap = *on,
        }
        pub RainbowBrackets: bool {
            default: false,
            key: "editor.rainbow_brackets",
            label: "Rainbow brackets",
            description: "Colour each pair of brackets by how deeply it's nested",
            apply: |world, on| world.resource_mut::<EditorDefaults>().rainbow_brackets = *on,
        }
        pub ShowWhitespace: bool {
            default: false,
            key: "editor.show_whitespace",
            label: "Show whitespace",
            description: "Dots for spaces and arrows for tabs everywhere (they always show where selected)",
            apply: |world, on| world.resource_mut::<EditorDefaults>().show_whitespace = *on,
        }
        pub WheelZoom: bool {
            default: true,
            key: "editor.wheel_zoom",
            label: "Ctrl+wheel zooms",
            description: "Ctrl (Cmd) with the mouse wheel over an editor zooms it",
            apply: |world, on| world.resource_mut::<EditorDefaults>().wheel_zoom = *on,
        }
        pub StickyScroll: bool {
            default: true,
            key: "editor.sticky_scroll",
            label: "Sticky scroll",
            description: "The class and function the view's top is inside, pinned there",
            apply: |world, on| world.resource_mut::<EditorDefaults>().sticky_scroll = *on,
        }
        pub WrapMarks: bool {
            default: true,
            key: "editor.wrap_marks",
            label: "Wrapped-line marks",
            description: "A mark in the gutter by a wrapped line's continued rows",
            apply: |world, on| world.resource_mut::<EditorDefaults>().wrap_marks = *on,
        }
        pub AutoCloseBrackets: bool {
            default: true,
            key: "editor.auto_close_brackets",
            label: "Close brackets",
            description: "Type a bracket's or quote's other half with it",
            apply: |world, close| world.resource_mut::<EditorDefaults>().auto_close = *close,
        }
    }
}

/// How editors start out (`WrapLines`, `LineNumbers`, with persistence).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct EditorDefaults {
    /// Wrap long lines at the editor's width.
    pub wrap: bool,
    pub line_numbers: bool,
    /// Close brackets and quotes as they're typed.
    pub auto_close: bool,
    pub highlight_occurrences: bool,
    /// Saves (asked for, not autosaves) format the text first.
    pub format_on_save: bool,
    /// Optimize Imports may fold imports into `.*` (the server's own).
    pub wildcard_imports: bool,
    pub trim_trailing_whitespace: bool,
    pub insert_final_newline: bool,
    /// A strip above the text naming the entries around the caret.
    pub breadcrumbs: bool,
    /// Lines changed since the last commit, marked in the gutter.
    pub change_marks: bool,
    /// Who last changed the caret's line, after its text.
    pub inline_blame: bool,
    /// The right margin's column; 0 for none.
    pub right_margin: usize,
    pub rainbow_brackets: bool,
    pub minimap: bool,
    pub render_docs: bool,
    pub inlay_hints: bool,
    pub code_lens: bool,
    /// Editors an area keeps open; 0 for any number.
    pub tab_limit: usize,
    pub show_whitespace: bool,
    /// Ctrl (Cmd) and the wheel zoom an editor.
    pub wheel_zoom: bool,
    pub sticky_scroll: bool,
    pub wrap_marks: bool,
}

impl Default for EditorDefaults {
    fn default() -> Self {
        Self {
            wrap: false,
            line_numbers: true,
            auto_close: true,
            highlight_occurrences: true,
            format_on_save: false,
            wildcard_imports: false,
            trim_trailing_whitespace: false,
            insert_final_newline: false,
            breadcrumbs: true,
            change_marks: true,
            inline_blame: true,
            right_margin: 120,
            rainbow_brackets: false,
            minimap: true,
            render_docs: true,
            inlay_hints: true,
            code_lens: false,
            tab_limit: 0,
            show_whitespace: false,
            wheel_zoom: true,
            sticky_scroll: true,
            wrap_marks: true,
        }
    }
}

/// Each line's commit in the focused editor's gutter, or not (IntelliJ's
/// Annotate with Git Blame).
pub struct ToggleAnnotate;
impl bedtime_workbench::Action for ToggleAnnotate {
    const KEY: &'static str = "editor.annotate";
    const LABEL: &'static str = "Annotate with Git Blame";
}

fn toggle_annotate(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    let mut editor = world
        .get_mut::<EditorPanel>(panel)
        .ok_or("No editor is focused")?;
    editor.annotate = !editor.annotate;
    Ok(())
}

/// Lock the focused editor against edits, or unlock it (IntelliJ's lock
/// in the status bar).
pub struct ToggleReadOnly;
impl bedtime_workbench::Action for ToggleReadOnly {
    const KEY: &'static str = "editor.toggle_read_only";
    const LABEL: &'static str = "Toggle Read-Only";
}

fn toggle_read_only(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    let mut editor = world
        .get_mut::<EditorPanel>(panel)
        .ok_or("No editor is focused")?;
    editor.locked = !editor.locked;
    Ok(())
}

/// Change the focused file's line endings: CRLF to LF, or LF to CRLF.
/// IntelliJ's Resolve Simple Conflicts, in the focused editor: conflicts
/// whose sides are alike (or differ only in whitespace), or where only one
/// side changed from the base, take that side.
pub struct ResolveSimpleConflicts;
impl bedtime_workbench::Action for ResolveSimpleConflicts {
    const KEY: &'static str = "editor.resolve_simple_conflicts";
    const LABEL: &'static str = "Resolve Simple Conflicts";
}

fn resolve_simple_conflicts(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let panel = invocation
        .entity
        .filter(|panel| world.get::<EditorPanel>(*panel).is_some())
        .ok_or("No editor is focused")?;
    let document = world
        .get::<DocumentReference>(panel)
        .map(DocumentReference::document)
        .ok_or("No editor is focused")?;
    let workbench = world.bedtime();
    let handle = workbench.cast_document::<TextBuffer>(document).map_err(|e| e.to_string())?;
    let text = workbench.read_document(handle).map_err(|e| e.to_string())?.to_string();
    let revision = workbench.inspect_document(document).map_err(|e| e.to_string())?.revision;
    let (resolved, done, left) = super::conflicts::resolve_simple(&text);
    if done == 0 {
        return Err(match left {
            0 => "There are no conflicts in this file".into(),
            n => format!("None of its {n} conflict(s) is simple: each needs a choice"),
        });
    }
    world
        .bedtime_mut()
        .edit_document(
            handle,
            revision,
            BufferEdit::new(0..text.len(), resolved),
            EditOptions::new("Resolve Simple Conflicts"),
        )
        .map_err(|e| e.to_string())?;
    world.bedtime_mut().notify(bedtime_workbench::Notification::info(format!(
        "Resolved {done} simple conflict(s); {left} left"
    )));
    Ok(())
}

pub struct ConvertLineEndings;
impl bedtime_workbench::Action for ConvertLineEndings {
    const KEY: &'static str = "editor.convert_line_endings";
    const LABEL: &'static str = "Convert Line Endings";
}

fn convert_line_endings(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let panel = invocation
        .entity
        .filter(|panel| world.get::<EditorPanel>(*panel).is_some())
        .ok_or("No editor is focused")?;
    let document = world
        .get::<DocumentReference>(panel)
        .map(DocumentReference::document)
        .ok_or("No editor is focused")?;
    let workbench = world.bedtime();
    let handle = workbench
        .cast_document::<TextBuffer>(document)
        .map_err(|e| e.to_string())?;
    let text = workbench.read_document(handle).map_err(|e| e.to_string())?.clone();
    let revision = workbench
        .inspect_document(document)
        .map_err(|e| e.to_string())?
        .revision;
    let whole = text.to_string();
    let converted = if super::status::uses_crlf(&text) {
        whole.replace("\r\n", "\n")
    } else {
        whole.replace("\r\n", "\n").replace('\n', "\r\n")
    };
    world
        .bedtime_mut()
        .edit_document(
            handle,
            revision,
            BufferEdit::new(0..text.len(), converted),
            EditOptions::new("Convert Line Endings"),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The focused editor's text against the clipboard's, its differences
/// shown inline as a Git diff's are (again to stop).
pub struct CompareWithClipboard;
impl bedtime_workbench::Action for CompareWithClipboard {
    const KEY: &'static str = "editor.compare_with_clipboard";
    const LABEL: &'static str = "Compare with Clipboard";
}

/// On an editor comparing with the clipboard (`CompareWithClipboard`).
#[derive(Component)]
struct ComparingClipboard;

/// On an editor showing a comparison of its own (with the clipboard, another
/// file, a branch), rather than a Git diff panel's: Close Comparison ends it.
#[derive(Component)]
pub struct TransientComparison;

/// Close the focused editor's comparison (`TransientComparison`).
pub struct CloseComparison;
impl bedtime_workbench::Action for CloseComparison {
    const KEY: &'static str = "editor.close_comparison";
    const LABEL: &'static str = "Close Comparison";
}

/// The file picked with Select for Compare, to compare the next with.
#[derive(Resource, Default)]
struct CompareSelection(Option<std::path::PathBuf>);

/// `text` in the line endings of `like`'s file, so endings alone don't differ.
fn in_endings_of(text: &str, crlf: bool) -> String {
    let text = text.replace("\r\n", "\n");
    if crlf { text.replace('\n', "\r\n") } else { text }
}

/// Open `path` and compare it with `with`'s text, inline (VS Code's Compare
/// with Selected).
fn compare_files(world: &mut World, path: &std::path::Path, with: &std::path::Path) -> Result<(), String> {
    let theirs = std::fs::read(with).map_err(|error| format!("{}: {error}", with.display()))?;
    let ours = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let crlf = ours.windows(2).any(|pair| pair == b"\r\n");
    let text = in_endings_of(&String::from_utf8_lossy(&theirs), crlf);
    let panel = world.bedtime_mut().open_path(
        path,
        bedtime_workbench::PathOptions {
            place: Some(bedtime_workbench::Placement::Largest),
            ..Default::default()
        },
    )?;
    world.flush();
    if world.get::<EditorComparison>(panel).is_some() && world.get::<TransientComparison>(panel).is_none() {
        return Err("Its editor is already showing a comparison".into());
    }
    let identity = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("file", with, &text).hash(&mut hasher);
        hasher.finish()
    };
    world.entity_mut(panel).remove::<ComparingClipboard>().insert((
        TransientComparison,
        EditorComparison {
            comparison: super::diff::Comparison::new(identity, TextBuffer::from(text.as_str())),
            actions: Vec::new(),
        },
    ));
    Ok(())
}

fn compare_with_clipboard(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let panel = invocation
        .entity
        .filter(|&p| world.get::<EditorPanel>(p).is_some())
        .ok_or("No editor is focused")?;
    if world.get::<ComparingClipboard>(panel).is_some() {
        world
            .entity_mut(panel)
            .remove::<(ComparingClipboard, TransientComparison, EditorComparison)>();
        return Ok(());
    }
    if world.get::<EditorComparison>(panel).is_some() {
        return Err("This editor is already showing a comparison".into());
    }
    let mut clipboard = world
        .get_resource::<bedtime_clipboard::Clipboard>()
        .cloned()
        .ok_or("There's no clipboard")?;
    let text = clipboard
        .read_text_if_present()
        .map_err(|error| format!("The clipboard couldn't be read: {error}"))?
        .ok_or("The clipboard holds no text")?;
    // In the document's line endings: a clipboard's LF against a CRLF file
    // would differ on every line.
    let crlf = world
        .get::<DocumentReference>(panel)
        .map(DocumentReference::document)
        .and_then(|document| world.bedtime().cast_document::<TextBuffer>(document).ok())
        .and_then(|handle| world.bedtime().read_document(handle).ok().map(super::status::uses_crlf))
        .unwrap_or(false);
    let text = text.replace("\r\n", "\n");
    let text = if crlf { text.replace('\n', "\r\n") } else { text };
    let identity = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("clipboard", &text).hash(&mut hasher);
        hasher.finish()
    };
    world.entity_mut(panel).insert((
        ComparingClipboard,
        TransientComparison,
        EditorComparison {
            comparison: super::diff::Comparison::new(identity, TextBuffer::from(text.as_str())),
            actions: Vec::new(),
        },
    ));
    Ok(())
}

/// Wrap long lines in the focused editor, or stop.
pub struct ToggleWordWrap;
impl bedtime_workbench::Action for ToggleWordWrap {
    const KEY: &'static str = "editor.toggle_word_wrap";
    const LABEL: &'static str = "Word Wrap";
}

fn toggle_word_wrap(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    let defaults = world
        .get_resource::<EditorDefaults>()
        .copied()
        .unwrap_or_default();
    let mut editor = world
        .get_mut::<EditorPanel>(panel)
        .ok_or("No editor is focused")?;
    let wrapping = editor.wrap.unwrap_or(defaults.wrap);
    editor.wrap = Some(!wrapping);
    Ok(())
}

impl Plugin for CodePlugin {
    fn build(&self, app: &mut App) {
        use bedtime_workbench::{
            ActionAppExt, MenusAppExt, StandardMenu,
            StandardMenu::{Edit, View},
        };
        #[cfg(feature = "persistence")]
        {
            use bedtime_workbench::settings::SettingsAppExt;
            app.init_resource::<EditorDefaults>()
                .register_setting::<WrapLines>()
                .register_setting::<LineNumbers>()
                .register_setting::<AutoCloseBrackets>()
                .register_setting::<Breadcrumbs>()
                .register_setting::<ChangeMarks>()
                .register_setting::<InlineBlame>()
                .register_setting::<RightMargin>()
                .register_setting::<RainbowBrackets>()
                .register_setting::<Minimap>()
                .register_setting::<RenderDocComments>()
                .register_setting::<InlayHintsShown>()
                .register_setting::<CodeLensShown>()
                .register_setting::<TabLimit>()
                .register_setting::<ShowWhitespace>()
                .register_setting::<WheelZoom>()
                .register_setting::<StickyScroll>()
                .register_setting::<WrapMarks>()
                .register_setting::<HighlightOccurrences>()
                .register_setting::<FormatOnSave>()
                .register_setting::<TrimTrailingWhitespace>()
                .register_setting::<InsertFinalNewline>();
        }
        app.add_action_handler::<ToggleAnnotate>(
            bedtime_workbench::Handler::new(toggle_annotate).available_when(|world, panel| {
                panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some())
            }),
        )
        .add_menu_item::<ToggleAnnotate>(StandardMenu::View, "editor");
        app.add_action_handler::<ToggleReadOnly>(
            bedtime_workbench::Handler::new(toggle_read_only).available_when(|world, panel| {
                panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some())
            }),
        )
        .add_menu_item::<ToggleReadOnly>(StandardMenu::Edit, "code");
        app.add_action_handler::<ConvertLineEndings>(
            bedtime_workbench::Handler::new(convert_line_endings).available_when(|world, panel| {
                panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some())
            }),
        )
        .add_menu_item::<ConvertLineEndings>(StandardMenu::Edit, "code")
        .add_action_handler::<ResolveSimpleConflicts>(
            bedtime_workbench::Handler::new(resolve_simple_conflicts).available_when(|world, panel| {
                panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some())
            }),
        );
        app.init_resource::<EditorDefaults>()
            .add_action_handler::<ToggleWordWrap>(
                bedtime_workbench::Handler::new(toggle_word_wrap).available_when(|world, panel| {
                    panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some())
                }),
            )
            .add_action_handler::<CompareWithClipboard>(
                bedtime_workbench::Handler::new(compare_with_clipboard).available_when(|world, panel| {
                    panel.is_some_and(|p| world.get::<EditorPanel>(p).is_some())
                }),
            )
            .add_action_handler::<CloseComparison>(
                bedtime_workbench::Handler::new(|world, invocation| {
                    let panel = invocation
                        .entity
                        .filter(|&p| world.get::<TransientComparison>(p).is_some())
                        .ok_or("The editor isn't comparing")?;
                    world
                        .entity_mut(panel)
                        .remove::<(ComparingClipboard, TransientComparison, EditorComparison)>();
                    Ok(())
                })
                .available_when(|world, panel| {
                    panel.is_some_and(|p| world.get::<TransientComparison>(p).is_some())
                }),
            )
            .init_resource::<CompareSelection>();
        {
            use bedtime_workbench::{PathAction, PathActionsAppExt as _};
            app.add_path_action(PathAction {
                label: |_, path| path.is_file().then(|| "Select for Compare".to_owned()),
                run: |world, path| world.resource_mut::<CompareSelection>().0 = Some(path.to_owned()),
            })
            .add_path_action(PathAction {
                label: |world, path| {
                    let selected = world.resource::<CompareSelection>().0.as_ref()?;
                    (path.is_file() && selected != path).then(|| {
                        let name = selected.file_name().unwrap_or_default().to_string_lossy();
                        format!("Compare with '{name}'")
                    })
                },
                run: |world, path| {
                    let Some(with) = world.resource::<CompareSelection>().0.clone() else {
                        return;
                    };
                    if let Err(error) = compare_files(world, path, &with) {
                        world
                            .bedtime_mut()
                            .notify(bedtime_workbench::Notification::warning(error));
                    }
                },
            });
        }
        crate::syntax::register_language_formats(app);
        saving::install(app);
        {
            use bedtime_workbench::status::StatusAppExt;
            app.add_panel_status::<EditorPanel>(super::status::item);
        }
        // The editor's actions, handled by editor panels.
        app.add_editor_command::<SelectLine>()
            .add_editor_command::<AddCaretAbove>()
            .add_editor_command::<ColumnSelectUp>()
            .add_editor_command::<super::MarkdownBold>()
            .add_editor_command::<super::MarkdownItalic>()
            .add_editor_command::<super::MarkdownCode>()
            .add_editor_command::<super::MarkdownStrikethrough>()
            .add_editor_command::<super::MarkdownLink>()
            .add_editor_command::<ColumnSelectDown>()
            .add_editor_command::<ColumnSelectLeft>()
            .add_editor_command::<ColumnSelectRight>()
            .add_editor_command::<AddCaretBelow>()
            .add_editor_command::<AddNextOccurrence>()
            .add_editor_command::<SelectAllOccurrences>()
            .add_editor_command::<AddCaretsToLineEnds>()
            .add_editor_command::<ExpandSelection>()
            .add_editor_command::<ShrinkSelection>()
            .add_editor_command::<JumpToBracket>()
            .add_editor_command::<CopyLineUp>()
            .add_editor_command::<CopyLineDown>()
            .add_editor_command::<MoveLineUp>()
            .add_editor_command::<MoveLineDown>()
            .add_editor_command::<DeleteLine>()
            .add_editor_command::<InsertLineAbove>()
            .add_editor_command::<InsertLineBelow>()
            .add_editor_command::<JoinLines>()
            .add_editor_command::<IndentLines>()
            .add_editor_command::<OutdentLines>()
            .add_editor_command::<ToggleLineComment>()
            .add_editor_command::<ToggleBlockComment>()
            .add_editor_command::<Fold>()
            .add_editor_command::<Unfold>()
            .add_editor_command::<ToggleFold>()
            .add_editor_command::<FoldAll>()
            .add_editor_command::<UnfoldAll>()
            .add_editor_command::<NextChange>()
            .add_editor_command::<PreviousChange>()
            .add_editor_command::<RevertChange>()
            .add_editor_command::<FillParagraph>()
            .add_editor_command::<SortLines>()
            .add_editor_command::<ReverseLines>()
            .add_editor_command::<UniqueLines>()
            .add_editor_command::<ToUpperCase>()
            .add_editor_command::<ToLowerCase>()
            .add_editor_command::<ToggleCase>()
            .add_editor_command::<ToTitleCase>()
            .add_editor_command::<ToCamelCase>()
            .add_editor_command::<ToSnakeCase>()
            .add_editor_command::<ToKebabCase>();
        // Their menu items: a Selection menu while an editor is open (as VS
        // Code's), comments in Edit, folding in View.
        let selection = StandardMenu::Custom("Selection");
        app.show_menu_for::<EditorPanel>(selection)
            .add_menu_item::<ExpandSelection>(selection, "grow")
            .add_menu_item::<ShrinkSelection>(selection, "grow")
            .add_menu_item::<SelectLine>(selection, "grow")
            .add_menu_item::<CopyLineUp>(selection, "lines")
            .add_menu_item::<CopyLineDown>(selection, "lines")
            .add_menu_item::<MoveLineUp>(selection, "lines")
            .add_menu_item::<MoveLineDown>(selection, "lines")
            .add_menu_item::<DeleteLine>(selection, "lines")
            .add_menu_item::<InsertLineAbove>(selection, "lines")
            .add_menu_item::<InsertLineBelow>(selection, "lines")
            .add_menu_item::<JoinLines>(selection, "lines")
            .add_menu_item::<IndentLines>(selection, "lines")
            .add_menu_item::<OutdentLines>(selection, "lines")
            .add_menu_item::<AddCaretAbove>(selection, "carets")
            .add_menu_item::<AddCaretBelow>(selection, "carets")
            .add_menu_item::<AddCaretsToLineEnds>(selection, "carets")
            .add_menu_item::<AddNextOccurrence>(selection, "carets")
            .add_menu_item::<SelectAllOccurrences>(selection, "carets")
            .add_menu_item::<JumpToBracket>(selection, "brackets")
            .add_menu_item::<SortLines>(selection, "transform")
            .add_menu_item::<ReverseLines>(selection, "transform")
            .add_menu_item::<UniqueLines>(selection, "transform")
            .add_menu_item::<ToUpperCase>(selection, "transform")
            .add_menu_item::<ToLowerCase>(selection, "transform")
            .add_menu_item::<ToggleCase>(selection, "transform")
            .add_menu_item::<ToTitleCase>(selection, "transform")
            .add_menu_item::<ToCamelCase>(selection, "transform")
            .add_menu_item::<ToSnakeCase>(selection, "transform")
            .add_menu_item::<ToKebabCase>(selection, "transform")
            .add_menu_item::<ToggleLineComment>(Edit, "code")
            .add_menu_item::<ToggleBlockComment>(Edit, "code")
            .add_menu_item::<Fold>(View, "editor")
            .add_menu_item::<Unfold>(View, "editor")
            .add_menu_item::<ToggleFold>(View, "editor")
            .add_menu_item::<FoldAll>(View, "editor")
            .add_menu_item::<UnfoldAll>(View, "editor")
            .add_menu_item::<NextChange>(Edit, "navigate")
            .add_menu_item::<PreviousChange>(Edit, "navigate")
            .add_menu_item::<RevertChange>(Edit, "code")
            .add_menu_item::<FillParagraph>(Edit, "code");
        app.register_type::<EditorPanel>()
            .register_viewer::<TextBuffer, EditorPanel>("Text Editor")
            .formats([bedtime_workbench::TEXT])
            .register_default_viewer::<EditorPanel>()
            .register_type::<crate::structure::StructurePanel>()
            .add_panel::<crate::structure::StructurePanel>()
            .add_plugins(crate::lsp::LanguageServersPlugin)
            .add_plugins(crate::history::install)
            .add_plugins(crate::everywhere::install)
            .add_plugins(crate::goto::install)
            .add_plugins(crate::bookmarks::install)
            .add_menu_item::<crate::bookmarks::ToggleBookmark>(Edit, "navigate")
            .add_menu_item::<crate::bookmarks::ShowBookmarks>(Edit, "navigate")
            .add_menu_item::<crate::goto::GoToLine>(Edit, "navigate")
            .add_menu_item::<crate::goto::RecentFiles>(Edit, "navigate")
            .add_message::<crate::runnables::RunRequest>()
            .add_message::<SymbolClicked>()
            .init_resource::<ClickClaims>()
            .init_resource::<crate::runnables::TestResults>()
            .add_menu_item::<crate::structure::GoToSymbol>(Edit, "code")
            .add_menu_item::<crate::lsp::GoToImplementation>(Edit, "code")
            .add_menu_item::<crate::lsp::GoToTypeDefinition>(Edit, "code")
            .add_menu_item::<crate::lsp::GoToSuper>(Edit, "code")
            .add_menu_item::<crate::lsp::QuickDefinition>(Edit, "code")
            .add_menu_item::<ToggleWordWrap>(View, "editor")
            .add_menu_item::<crate::lsp::GoToDefinition>(Edit, "code")
            .add_menu_item::<crate::lsp::FindReferences>(Edit, "code")
            .add_menu_item::<crate::lsp::RenameSymbol>(Edit, "code")
            .add_menu_item::<crate::lsp::CodeActions>(Edit, "code")
            .add_menu_item::<crate::lsp::FormatDocument>(Edit, "code")
            .add_menu_item::<crate::lsp::OptimizeImports>(Edit, "code")
            .init_resource::<crate::structure::StructureSource>()
            .add_plugins(crate::structure::picker::install)
            .add_plugins(crate::todos::install)
            .add_plugins(crate::problems::install)
            .add_plugins(crate::templates::install)
            .add_plugins(crate::postfix::install)
            .add_plugins(crate::coverage::install)
            .add_plugins(crate::scratches::install)
            .add_systems(Update, keep_tab_limit)
            .add_plugins(crate::interfaces::install)
            .add_plugins(crate::snippets::install)
            .add_plugins(crate::local_history::install)
            .add_systems(
                Update,
                (
                    crate::syntax::update_syntax,
                    crate::structure::update_source,
                )
                    .chain(),
            );
    }
}

#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
#[cfg_attr(feature = "persistence", reflect(Persist))]
pub struct EditorPanel {
    /// Wrap long lines in this editor; `None` follows `EditorDefaults`.
    #[reflect(default)]
    pub wrap: Option<bool>,
    /// Locked against edits (Toggle Read-Only), though the file could be
    /// written.
    #[reflect(default)]
    pub locked: bool,
    /// Each line's commit shown in the gutter (Annotate with Git Blame).
    #[reflect(default)]
    pub annotate: bool,
    #[reflect(ignore)]
    pub view: EditorView,
    #[reflect(ignore)]
    group: Option<DocumentUndoGroup>,
    /// The document `view`'s state belongs to; another one resets it.
    #[reflect(ignore)]
    state_for: Option<DocumentId>,
    /// A popup of the panel's own (code actions) has keyboard focus.
    #[reflect(ignore)]
    pub(crate) popup: bool,
    /// The panel had the layout's focus when last drawn, and on which frame:
    /// a hidden tab isn't drawn.
    #[reflect(ignore)]
    focused: bool,
    #[reflect(ignore)]
    drawn: u64,
    /// What can run in the text, for the gutter, and the revision and
    /// language it was found at (`None`: not looked for yet).
    #[reflect(ignore)]
    runnables: (Option<(u64, &'static str)>, Vec<crate::runnables::Runnable>),
    /// When the runnables were last looked for (egui's time), and the
    /// text's line count then.
    #[reflect(ignore)]
    runnables_at: (f64, usize),
    /// What can be implemented in the text (and its revision), for the
    /// gutter's "Is implemented by" marks.
    #[reflect(ignore)]
    implementables: (u64, Vec<crate::hierarchy::Implementable>),
    /// The runnables and implementables being looked for on a thread, for
    /// a revision and language.
    #[reflect(ignore)]
    runnables_job: Option<RunnablesJob>,
    /// The document's `.editorconfig` properties, read when it opens.
    #[reflect(ignore)]
    editorconfig: Option<(DocumentId, super::EditorConfig)>,
}

/// Files whose Cmd/Ctrl-clicks something other than a language server
/// answers (`SymbolClicked`): a version catalog's, say.
#[derive(Resource, Default)]
pub struct ClickClaims(
    pub Vec<fn(&std::path::Path, Option<(&TextBuffer, usize)>) -> bool>,
);

impl ClickClaims {
    /// Whether a click on `at` (a text and byte) in `file` is claimed; with
    /// no `at`, whether any click in the file may be.
    pub fn claims(world: &World, file: &std::path::Path, at: Option<(&TextBuffer, usize)>) -> bool {
        world
            .get_resource::<ClickClaims>()
            .is_some_and(|claims| claims.0.iter().any(|claims| claims(file, at)))
    }
}

/// Cmd/Ctrl-click on `byte` of `file`, shown in `panel`, in a file claimed
/// by `ClickClaims`.
#[derive(Message, Clone, Debug)]
pub struct SymbolClicked {
    pub panel: Entity,
    pub file: std::path::PathBuf,
    pub byte: usize,
}

/// The gutter's marks: what can run (found again when the text changes),
/// each as its tests last went, if they've run.
/// Runnables and implementables looked for off the UI thread: the text is
/// flattened and scanned there.
struct RunnablesJob {
    key: (u64, &'static str),
    found: std::sync::Arc<std::sync::Mutex<Option<Found>>>,
}

/// What a `RunnablesJob` found.
type Found = (Vec<crate::runnables::Runnable>, Vec<crate::hierarchy::Implementable>);

/// How often the runnables follow the text while it's typed in, at most,
/// while its lines stay the lines they were (their marks stay on them).
const RUNNABLES_FOLLOW: f64 = 0.3;

fn gutter_marks(
    ctx: &egui::Context,
    world: &World,
    editor: &mut EditorPanel,
    document: DocumentId,
    revision: u64,
    server: bool,
) {
    use crate::{
        editor::{GutterMark, GutterMarkKind},
        runnables::{self, TestOutcome},
    };
    let (Some(language), Some(file)) = (editor.view.language, world.bedtime().document_file(document))
    else {
        editor.view.marks.clear();
        return;
    };
    // Once per revision, at most: it reads the whole text. (A file without
    // any was read again every frame while its revision was 0.) While
    // typing on the same lines, every `RUNNABLES_FOLLOW`.
    // A search's results, once in.
    let done = editor
        .runnables_job
        .as_ref()
        .and_then(|job| Some((job.key, job.found.lock().unwrap().take()?)));
    if let Some((key, (runnables, implementables))) = done {
        editor.runnables = (Some(key), runnables);
        editor.implementables = (key.0, implementables);
        editor.runnables_job = None;
    }
    let searching = editor
        .runnables_job
        .as_ref()
        .is_some_and(|job| job.key == (revision, language));
    if editor.runnables.0 != Some((revision, language)) && !searching {
        let workbench = world.bedtime();
        let text = workbench
            .cast_document::<TextBuffer>(document)
            .and_then(|handle| workbench.read_document(handle).cloned())
            .ok();
        let lines = text.as_ref().map_or(0, |text| text.line_count());
        let now = ctx.input(|i| i.time);
        let (at, lines_then) = editor.runnables_at;
        let wait = at + RUNNABLES_FOLLOW - now;
        let same_language = editor.runnables.0.is_some_and(|(_, then)| then == language);
        if same_language && lines == lines_then && wait > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        } else {
            // Found on a thread (they read the whole text), then the
            // window is woken to show them.
            let found = std::sync::Arc::new(std::sync::Mutex::new(None));
            let into = found.clone();
            let waker = world.get_resource::<bedtime_ui::UiWaker>().cloned().unwrap_or_default();
            let repaint = ctx.clone();
            bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default)
                .spawn(async move {
                    let text = text.map(|text| text.to_string()).unwrap_or_default();
                    let found = (runnables::find(language, &text), crate::hierarchy::find(language, &text));
                    *into.lock().unwrap() = Some(found);
                    repaint.request_repaint();
                    waker.wake();
                })
                .detach();
            editor.runnables_job = Some(RunnablesJob { key: (revision, language), found });
            editor.runnables_at = (now, lines);
        }
    }
    let results = world.get_resource::<runnables::TestResults>();
    let all = &editor.runnables.1;
    let mut marks: Vec<GutterMark> = all
        .iter()
        .map(|runnable| {
            let outcome = results.and_then(|results| results.outcome(&file, runnable, all));
            let (kind, note) = match outcome {
                Some(TestOutcome::Passed) => (GutterMarkKind::Passed, "Passed. ".to_owned()),
                Some(TestOutcome::Failed(message)) => (
                    GutterMarkKind::Failed,
                    format!("Failed: {}
", message.lines().next().unwrap_or_default()),
                ),
                _ => (GutterMarkKind::Run, String::new()),
            };
            GutterMark {
                line: runnable.line,
                kind,
                tooltip: format!("{note}{}", runnable.title()),
            }
        })
        .collect();
    // What implements interfaces, traits and open members, from the language
    // server (where there's no Run mark on the line already).
    if server {
        for implementable in &editor.implementables.1 {
            if marks.iter().any(|mark| mark.line == implementable.line) {
                continue;
            }
            marks.push(GutterMark {
                line: implementable.line,
                kind: GutterMarkKind::Implemented,
                tooltip: if implementable.is_type {
                    format!("Is implemented by… (see what implements {})", implementable.name)
                } else {
                    format!("Is implemented in… (see what implements {})", implementable.name)
                },
            });
        }
        marks.sort_by_key(|mark| mark.line);
    }
    // Links another plugin put on the document (a manifest's crates).
    if let Some(links) = world.get::<crate::editor::GutterLinks>(document.entity()) {
        for link in &links.0 {
            if marks.iter().all(|mark| mark.line != link.line) {
                marks.push(GutterMark {
                    line: link.line,
                    kind: GutterMarkKind::Link,
                    tooltip: link.tooltip.clone(),
                });
            }
        }
        marks.sort_by_key(|mark| mark.line);
    }
    if editor.view.marks != marks {
        editor.view.marks = marks;
    }
}

/// Ctrl (Cmd) and the wheel over an editor zoom it, a step a notch, as
/// IntelliJ's "Change font size with Ctrl+Mouse Wheel".
fn wheel_zoom(ui: &mut egui::Ui, world: &mut World, panel: Entity) {
    let on = world
        .get_resource::<EditorDefaults>()
        .is_none_or(|defaults| defaults.wheel_zoom);
    if !on || !ui.rect_contains_pointer(ui.max_rect()) {
        return;
    }
    let notch = ui.input(|i| {
        if !i.modifiers.command {
            return 0.0;
        }
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            })
            .sum::<f32>()
    });
    if notch == 0.0 {
        return;
    }
    // The wheel zooms here instead of scrolling.
    ui.input_mut(|i| {
        i.events.retain(|event| !matches!(event, egui::Event::MouseWheel { .. }));
        i.smooth_scroll_delta = egui::Vec2::ZERO;
    });
    let zoom = bedtime_ui::layouts::PanelZoom::of(world, panel);
    let next = if notch > 0.0 {
        bedtime_ui::layouts::PanelZoom::bigger(zoom)
    } else {
        bedtime_ui::layouts::PanelZoom::smaller(zoom)
    };
    if let Some(next) = next {
        bedtime_ui::layouts::PanelZoom::set(world, panel, next);
    }
}

/// Draw the editor of `panel` (which has an `EditorPanel` and a document) in
/// `ui`: for a panel that requires `EditorPanel` and draws it in its own
/// drawing (a diff panel).
pub fn draw_editor(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
    wheel_zoom(ui, world, panel);
    // Beside its code, what another plugin shows there (Compose previews).
    super::aside::draw_with_aside(ui, world, context, panel, |ui, world| {
        if let Err(error) = draw(ui, world, context, panel) {
            world
                .bedtime_mut()
                .notify(Notification::warning(error.to_string()));
        }
    });
}

impl Panel for EditorPanel {
    const LABEL: &'static str = "Editor";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        draw_editor(ui, world, context, panel);
    }
}

/// On an editor panel: show this comparison inline, over its document (old
/// lines between the new, each change's `actions` above it). Whoever adds it
/// reads `ComparisonRequest`s back.
#[derive(Component, Clone)]
pub struct EditorComparison {
    pub comparison: super::diff::Comparison,
    pub actions: Vec<super::diff::DiffAction>,
}

/// On an editor panel showing an `EditorComparison`: the action clicked
/// (taken by whoever compares).
#[derive(Component, Clone, Debug)]
pub struct ComparisonRequest(pub super::diff::DiffRequest);

/// Move `panel`'s caret to the next (`forward`) or previous change of its
/// `EditorComparison`, wrapping around, and give the editor the keyboard.
/// Returns false when there's nothing to move to yet (no comparison laid
/// out for the text as it is, or text being composed).
pub fn navigate_change(world: &mut World, panel: Entity, forward: bool) -> bool {
    let Some(document) = world.get::<DocumentReference>(panel).map(|r| r.document()) else {
        return false;
    };
    let workbench = world.bedtime();
    let Some(snapshot) = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| {
            Ok(TextSnapshot {
                text: workbench.read_document(handle)?.clone(),
                revision: workbench.inspect_document(document)?.revision,
            })
        })
        .ok()
    else {
        return false;
    };
    world
        .get_mut::<EditorPanel>(panel)
        .is_some_and(|mut editor| editor.view.navigate_change(&snapshot, forward).is_ok())
}

/// The caret of `panel`'s editor: its line and column (characters, from
/// 0), and how many lines the text has.
pub fn caret_position(world: &World, panel: Entity) -> Option<(usize, usize, usize)> {
    let document = world.get::<DocumentReference>(panel)?.document();
    let workbench = world.bedtime();
    let text = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle).cloned())
        .ok()?;
    let head = world.get::<EditorPanel>(panel)?.view.selection().head.min(text.len());
    let line = text.line_of(head);
    let column = text.range_text(text.line_start(line)..head).chars().count();
    Some((line, column, text.line_count()))
}

/// Scroll `panel`'s editor so the line with `byte` is at the top, the caret
/// and folds left as they are (its Markdown preview was scrolled).
pub fn scroll_line_to_top(world: &mut World, panel: Entity, byte: usize) -> bool {
    let Some(document) = world.get::<DocumentReference>(panel).map(|r| r.document()) else {
        return false;
    };
    let workbench = world.bedtime();
    let Some(snapshot) = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| {
            Ok(TextSnapshot {
                text: workbench.read_document(handle)?.clone(),
                revision: workbench.inspect_document(document)?.revision,
            })
        })
        .ok()
    else {
        return false;
    };
    let text = &snapshot.text;
    let at = text.line_start(text.line_of(byte.min(text.len())));
    let navigation = Navigation {
        revision: snapshot.revision,
        range: at..at,
        selection: None,
        reveal: Scroll::Top,
        focus: false,
    };
    world
        .get_mut::<EditorPanel>(panel)
        .is_some_and(|mut editor| editor.view.request_navigation(&snapshot, navigation).is_ok())
}

/// The tab limit: an editor placed in an area holding more than the limit
/// closes the area's leftmost editor that's unmodified and not pinned.
fn keep_tab_limit(world: &mut World) {
    let limit = world.resource::<EditorDefaults>().tab_limit;
    let placed: Vec<(Entity, Entity)> = world
        .query_filtered::<(Entity, &bedtime_workbench::InArea), (With<EditorPanel>, Added<bedtime_workbench::InArea>)>()
        .iter(world)
        .map(|(panel, area)| (panel, area.0))
        .collect();
    if limit == 0 {
        return;
    }
    let modified = world
        .get_resource::<bedtime_ui::layouts::PanelModified>()
        .map(|m| m.0);
    for (new, area) in placed {
        let editors: Vec<Entity> = world
            .bedtime()
            .layouts()
            .panels_in_area(area)
            .iter()
            .copied()
            .filter(|p| world.get::<EditorPanel>(*p).is_some())
            .collect();
        if editors.len() <= limit {
            continue;
        }
        let closing = editors.into_iter().find(|p| {
            *p != new
                && world.get::<bedtime_ui::layouts::Pinned>(*p).is_none()
                && !modified.is_some_and(|modified| modified(world, *p))
        });
        if let Some(panel) = closing
            && let Some(layout) = world.get::<bedtime_ui::layouts::InLayout>(area).map(|l| l.0)
        {
            let _ = world
                .bedtime_mut()
                .layouts_mut()
                .apply_edit(layout, &bedtime_ui::layouts::LayoutEdit::ClosePanels(vec![panel]));
        }
    }
}

/// Put `panel`'s caret at `line` (from 0) and `column` (characters), or
/// without one at the line's first non-blank, centred in view.
pub fn go_to_position(world: &mut World, panel: Entity, line: usize, column: Option<usize>) -> bool {
    let Some(document) = world.get::<DocumentReference>(panel).map(|r| r.document()) else {
        return false;
    };
    let workbench = world.bedtime();
    let Some(snapshot) = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| {
            Ok(TextSnapshot {
                text: workbench.read_document(handle)?.clone(),
                revision: workbench.inspect_document(document)?.revision,
            })
        })
        .ok()
    else {
        return false;
    };
    let text = &snapshot.text;
    let line = line.min(text.line_count() - 1);
    let range = text.line_range(line);
    let row = text.range_text(range.clone());
    let offset = match column {
        Some(column) => row.char_indices().nth(column).map_or(row.len(), |(at, _)| at),
        None => row.len() - row.trim_start().len(),
    };
    let byte = range.start + offset;
    let Ok(caret) = TextSelection::caret(text, byte) else {
        return false;
    };
    let navigation = Navigation {
        revision: snapshot.revision,
        range: byte..byte,
        selection: Some(caret),
        reveal: Scroll::Center,
        focus: true,
    };
    world
        .get_mut::<EditorPanel>(panel)
        .is_some_and(|mut editor| editor.view.request_navigation(&snapshot, navigation).is_ok())
}

/// Go to the next (or previous) problem in `panel`'s file: its message, or
/// `None` with none to go to.
pub fn navigate_problem(world: &mut World, panel: Entity, forward: bool) -> Option<String> {
    let document = world.get::<DocumentReference>(panel).map(|r| r.document())?;
    let workbench = world.bedtime();
    let snapshot = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| {
            Ok(TextSnapshot {
                text: workbench.read_document(handle)?.clone(),
                revision: workbench.inspect_document(document)?.revision,
            })
        })
        .ok()?;
    world
        .get_mut::<EditorPanel>(panel)?
        .view
        .navigate_problem(&snapshot, forward)
        .ok()
        .flatten()
}

/// The egui id of the editor in `panel` showing `document`.
pub fn editor_id(panel: Entity, document: DocumentId) -> egui::Id {
    egui::Id::new(("bedtime.editor", panel, document))
}

fn draw(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    panel: Entity,
) -> Result<(), EditorError> {
    let Some(document) = world.get::<DocumentReference>(panel).map(|r| r.document()) else {
        return Ok(());
    };
    let info = world.bedtime().inspect_document(document).map_err(error)?;
    match info.status {
        // Read in a moment: nothing shown till then, no spinner.
        DocumentStatus::Loading => return Ok(()),
        DocumentStatus::Failed(error) => {
            egui::Frame::NONE.inner_margin(14).show(ui, |ui| {
                ui.label(format!("This file can't be opened: {error}"));
            });
            return Ok(());
        }
        DocumentStatus::Ready => {}
    }
    let handle = world
        .bedtime()
        .cast_document::<TextBuffer>(document)
        .map_err(error)?;
    let id = editor_id(panel, document);
    let breadcrumbs = world
        .get_resource::<EditorDefaults>()
        .is_some_and(|defaults| defaults.breadcrumbs)
        && world.get::<EditorComparison>(panel).is_none()
        && crate::syntax::document_language(world, document, &info.title).is_some();
    // The breadcrumbs take a strip along the bottom; the text gets the rest.
    let mut text_ui;
    let ui = if breadcrumbs {
        let full = ui.available_rect_before_wrap();
        let strip_height = crate::structure::breadcrumbs::height(context).min(full.height());
        let (top, bottom) = full.split_top_bottom_at_y(full.bottom() - strip_height);
        let mut strip = ui.new_child(egui::UiBuilder::new().max_rect(bottom));
        let _scope = bedtime_ui::perf::scope("editor panel: breadcrumbs");
        crate::structure::breadcrumbs::draw(&mut strip, world, context, panel);
        text_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(top)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        ui.advance_cursor_after_rect(full);
        &mut text_ui
    } else {
        ui
    };
    let gather_scope = bedtime_ui::perf::scope("editor panel: gather state");
    let Some(mut editor) = world.entity_mut(panel).take::<EditorPanel>() else {
        return Ok(());
    };
    if editor.state_for != Some(document) && world.get::<DocumentDraft>(panel).is_none() {
        editor = EditorPanel {
            state_for: Some(document),
            wrap: editor.wrap,
            ..default()
        };
    }
    editor.view.settings.read_only = !info.writable || editor.locked;
    world.get_resource_or_init::<LineBaselines>();
    let defaults = world
        .get_resource::<EditorDefaults>()
        .copied()
        .unwrap_or_default();
    editor.view.settings.wrap = editor.wrap.unwrap_or(defaults.wrap);
    editor.view.settings.line_numbers = defaults.line_numbers;
    editor.view.settings.auto_close = defaults.auto_close;
    editor.view.settings.highlight_occurrences = defaults.highlight_occurrences;
    editor.view.settings.change_marks = defaults.change_marks;
    let saving = world
        .get_resource::<bedtime_workbench::PowerSaveMode>()
        .is_some_and(|mode| mode.0);
    editor.view.settings.inline_blame = defaults.inline_blame && !saving;
    // The project's line length (.editorconfig, detekt) over the setting.
    let s0 = bedtime_ui::perf::scope("gather: settings, editorconfig, baselines");
    let project_margin = editor
        .editorconfig
        .as_ref()
        .and_then(|(of, config)| (*of == document).then_some(config.max_line_length).flatten());
    editor.view.settings.right_margin = project_margin
        .or((defaults.right_margin > 0).then_some(defaults.right_margin));
    editor.view.settings.rainbow_brackets = defaults.rainbow_brackets;
    editor.view.settings.minimap = defaults.minimap;
    editor.view.settings.render_docs = defaults.render_docs;
    editor.view.settings.inlay_hints = defaults.inlay_hints;
    editor.view.settings.code_lens = defaults.code_lens;
    editor.view.settings.show_whitespace = defaults.show_whitespace;
    editor.view.settings.sticky_scroll = defaults.sticky_scroll;
    editor.view.settings.wrap_marks = defaults.wrap_marks;
    editor.view.settings.annotate = editor.annotate;
    if editor.editorconfig.as_ref().is_none_or(|(of, _)| *of != document) {
        let config = world
            .bedtime()
            .document_file(document)
            .map(|file| super::EditorConfig::of(&file))
            .unwrap_or_default();
        editor.editorconfig = Some((document, config));
    }
    if let Some(indentation) = editor.editorconfig.as_ref().and_then(|(_, c)| c.indentation) {
        editor.view.settings.indentation = indentation;
    }
    let file = (defaults.change_marks || defaults.inline_blame || editor.annotate)
        .then(|| world.bedtime().document_file(document))
        .flatten();
    let (baseline, blame) = match (&file, world.get_resource::<LineBaselines>()) {
        (Some(file), Some(baselines)) => (
            baselines.files.get(file).cloned(),
            baselines.blames.get(file).cloned(),
        ),
        _ => (None, None),
    };
    editor.view.line_changes.set_baseline(baseline);
    editor.view.line_changes.set_blame(blame);
    drop(s0);
    // The focused editor's blame is read (once per commit).
    if (defaults.inline_blame && editor.view.has_keyboard() || editor.annotate)
        && let Some(file) = file
    {
        world.resource_mut::<LineBaselines>().wanted_blame.insert(file);
    }
    let s = bedtime_ui::perf::scope("gather: language");
    editor.view.language = crate::syntax::document_language(world, document, &info.title);
    drop(s);
    editor.view.has_syntax = editor.view.language.is_some();
    // The imports fold on the first frame, not once the analysis is in.
    // (Only then: the whole text is read for it.)
    if editor.view.wants_early_imports()
        && let Ok(handle) = world.bedtime().cast_document::<TextBuffer>(document)
        && let Ok(text) = world.bedtime().read_document(handle)
    {
        let text = text.to_string();
        editor.view.fold_imports_early(&text);
    }
    let s = bedtime_ui::perf::scope("gather: analysis");
    match world.get::<crate::syntax::DocumentSyntax>(document.entity()) {
        Some(syntax) => editor.view.set_analysis(&syntax.session),
        None => editor.view.set_syntax(None),
    }
    drop(s);
    let s = bedtime_ui::perf::scope("gather: palette");
    editor.view.syntax_palette = syntax::SyntaxPalette::from_theme(context.theme);
    drop(s);
    if let Some(index) = world.get_resource::<crate::interfaces::InterfaceNames>()
        && !std::sync::Arc::ptr_eq(&index.names, &editor.view.interfaces)
    {
        editor.view.interfaces = index.names.clone();
    }
    let server = crate::lsp::server_of(world, panel).is_some();
    editor.view.bookmarks = world
        .bedtime()
        .document_file(document)
        .zip(world.get_resource::<crate::bookmarks::Bookmarks>())
        .map(|(file, bookmarks)| bookmarks.lines(&file))
        .unwrap_or_default();
    let s = bedtime_ui::perf::scope("gather: gutter marks");
    gutter_marks(ui.ctx(), world, &mut editor, document, info.revision, server);
    drop(s);
    let file = world.bedtime().document_file(document);
    editor.view.debug = crate::debugging::line_state(world, file.as_deref());
    editor.view.coverage = file.as_deref().and_then(|file| {
        world
            .get_resource::<crate::coverage::Coverage>()
            .and_then(|coverage| coverage.of(file))
    });
    let server = crate::lsp::server_of(world, panel).is_some();
    let claimed = || {
        let file = world.bedtime().document_file(document);
        file.is_some_and(|file| ClickClaims::claims(world, &file, None))
    };
    editor.view.language_tools = server || claimed();
    editor.view.inlay_hints = world
        .get::<crate::lsp::DocumentServer>(document.entity())
        .and_then(|server| server.inlay_hints.clone())
        .or_else(|| {
            world
                .get::<crate::editor::LocalInlayHints>(document.entity())
                .map(|hints| hints.0.clone())
        });
    editor.view.code_lens = world
        .get::<crate::lsp::DocumentServer>(document.entity())
        .and_then(|server| server.code_lens.clone());
    let s = bedtime_ui::perf::scope("gather: diagnostics");
    editor.view.set_diagnostics(crate::lint::shown(
        world
            .get::<crate::lsp::DocumentServer>(document.entity())
            .and_then(|server| server.diagnostics.clone()),
        world.get::<crate::lint::LintDiagnostics>(document.entity()),
    ));
    drop(s);
    // Keyboard focus follows the panel's: the text takes it when the panel
    // becomes focused, and gives it up when another panel is.
    let focused = world
        .get::<PanelPresentation>(panel)
        .is_some_and(|presentation| presentation.focused);
    let frame = ui.ctx().cumulative_frame_nr();
    let shown_last_frame = editor.drawn + 1 >= frame;
    // A clicked tab button takes egui's focus: take it back unless a text
    // field (this editor's Find bar, say) has it.
    let typing_elsewhere = ui.ctx().text_edit_focused();
    if focused && !editor.popup && (!(editor.focused && shown_last_frame) || !typing_elsewhere) {
        ui.memory_mut(|memory| memory.request_focus(id));
    } else if !focused && ui.memory(|memory| memory.has_focus(id)) {
        ui.memory_mut(|memory| memory.surrender_focus(id));
    }
    editor.focused = focused;
    editor.drawn = frame;
    // What an open asked to show, now that the text is loaded.
    let reveal = world.entity_mut(panel).take::<Reveal<TextOpenState>>();
    let mut session = DocumentSession {
        world,
        handle,
        panel,
        group: &mut editor.group,
    };
    let mut result = Ok(());
    if let Some(Reveal(state)) = reveal {
        result = session.snapshot().and_then(|snapshot| {
            editor
                .view
                .request_navigation(&snapshot, navigation(&snapshot, &state))
        });
    }
    let comparison = session.world.get::<EditorComparison>(panel).cloned();
    match comparison {
        Some(comparison) => editor
            .view
            .set_comparison(Some(comparison.comparison), comparison.actions),
        None if editor.view.comparing() => editor.view.set_comparison(None, Vec::new()),
        None => {}
    }
    drop(gather_scope);
    let shown = editor.view.show(ui, id, &mut session, context.motion);
    let _after_scope = bedtime_ui::perf::scope("editor panel: after show");
    // Cmd/Ctrl-click on a web address: the browser.
    if let Ok(output) = &shown
        && let Some(url) = output.link_clicked.clone()
        && let Err(error) = session.world.bedtime_mut().open_externally_from(&url, panel)
    {
        session
            .world
            .bedtime_mut()
            .notify(Notification::warning(format!("Couldn't open {url}: {error}")));
    }
    // Cmd/Ctrl-click without a language server, in a file something else
    // claims (a version catalog's): theirs to answer.
    if let Ok(output) = &shown
        && let Some(byte) = output.definition_clicked
        && let Some(file) = session.world.bedtime().document_file(document)
        && (crate::lsp::server_of(session.world, panel).is_none()
            || session.snapshot().is_ok_and(|snapshot| {
                ClickClaims::claims(session.world, &file, Some((&snapshot.text, byte)))
            }))
    {
        session.world.write_message(SymbolClicked { panel, file, byte });
    }
    // A gutter mark clicked: run what's there (or, with a debugger, a menu
    // of Run and Debug); or what implements what's there.
    let mut implementations_at = None;
    if let Ok(output) = &shown
        && let Some(index) = output.mark_clicked
        && let Some(mark) = editor.view.marks.get(index)
    {
        if mark.kind == crate::editor::GutterMarkKind::Link {
            let url = session
                .world
                .get::<crate::editor::GutterLinks>(document.entity())
                .and_then(|links| links.0.iter().find(|link| link.line == mark.line))
                .map(|link| link.url.clone());
            if let Some(url) = url
                && let Err(error) = bedtime_ui::LinksWorldExt::open_externally_from(session.world, &url, panel)
            {
                session.world.bedtime_mut().notify(Notification::warning(error));
            }
        } else if mark.kind == crate::editor::GutterMarkKind::Implemented {
            implementations_at = editor
                .implementables
                .1
                .iter()
                .find(|i| i.line == mark.line)
                .and_then(|i| {
                    let text = session.snapshot().ok()?.text;
                    Some(text.line_start(i.line) + i.column)
                });
        } else if let Some(runnable) = editor.runnables.1.iter().find(|r| r.line == mark.line).cloned()
            && let Some(file) = session.world.bedtime().document_file(document)
        {
            crate::debugging::run_mark_clicked(session.world, ui, panel, file, runnable);
        }
    }
    world.entity_mut(panel).insert(editor);
    if let Some(byte) = implementations_at
        && let Err(error) = crate::lsp::find_implementations_at(world, panel, byte)
    {
        world
            .bedtime_mut()
            .notify(Notification::warning(format!("Go to Implementation: {error}")));
    }
    if let Ok(output) = &shown
        && let Some(request) = output.diff_request.clone()
    {
        world.entity_mut(panel).insert(ComparisonRequest(request));
    }
    if let Ok(output) = &shown {
        context_menu(world, panel, &output.response);
        // The debugger's: breakpoints clicked, a popup, a value hovered.
        crate::debugging::after_show(ui, world, context, panel, document, output);
    }
    // Hover, completions and Cmd/Ctrl-click, from the language server.
    if let Ok(output) = &shown
        && crate::lsp::server_of(world, panel).is_some()
    {
        crate::lsp::assist::draw(ui, world, context, panel, output);
        crate::lsp::actions::draw(ui, world, context, panel, output);
    } else if let Ok(output) = &shown
        && world
            .get_resource::<crate::lsp::LocalCompletions>()
            .is_some_and(|local| !local.0.is_empty())
    {
        // No server (yet): completions of bEd's own, and a usages popup for
        // files something else answers clicks in.
        crate::lsp::assist::draw(ui, world, context, panel, output);
        crate::lsp::actions::draw(ui, world, context, panel, output);
    } else if let Ok(output) = &shown
        && world
            .get::<EditorPanel>(panel)
            .is_some_and(|editor| editor.view.language_tools)
    {
        // A file something else answers clicks in: its usages popup.
        crate::lsp::actions::draw(ui, world, context, panel, output);
    }
    // Over the panel: the text's response can reach past it (scrolled).
    let area = ui.max_rect().intersect(ui.clip_rect());
    if shown.is_ok()
        && crate::structure::picker::draw(ui, world, context, panel, area)
        && let Some(mut editor) = world.get_mut::<EditorPanel>(panel)
    {
        editor.popup = true;
    }
    result.and(shown.map(|_| ()))
}

/// What the right-click menu asked for.
enum MenuChoice {
    Action(bedtime_workbench::ActionId),
    Event(egui::Event),
    Paste,
}

/// The right-click menu: the language server's actions (when the file has
/// one), then Cut, Copy, Paste and Select All. A right-click outside the
/// selection has already moved the caret there.
fn context_menu(world: &mut World, panel: Entity, response: &egui::Response) {
    use bedtime_workbench::{ActionId, Keybindings};
    let shortcut = |world: &World, action: ActionId| {
        world
            .get_resource::<Keybindings>()
            .and_then(|keys| keys.keys(&action).first().map(|chord| chord.label()))
            .unwrap_or_default()
    };
    let language: Vec<(ActionId, &'static str, String)> =
        if crate::lsp::server_of(world, panel).is_some() {
            use crate::lsp::{
                CodeActions, FindReferences, FormatDocument, GoToDefinition, RenameSymbol,
            };
            use bedtime_workbench::Action;
            [
                (ActionId::of::<GoToDefinition>(), GoToDefinition::LABEL),
                (ActionId::of::<FindReferences>(), FindReferences::LABEL),
                (ActionId::of::<RenameSymbol>(), RenameSymbol::LABEL),
                (ActionId::of::<CodeActions>(), CodeActions::LABEL),
                (ActionId::of::<FormatDocument>(), FormatDocument::LABEL),
            ]
            .into_iter()
            .map(|(id, label)| (id.clone(), label, shortcut(world, id)))
            .collect()
        } else {
            Vec::new()
        };
    let read_only = world
        .get::<EditorPanel>(panel)
        .is_some_and(|editor| editor.view.settings.read_only);
    let has_selection = world
        .get::<EditorPanel>(panel)
        .is_some_and(|editor| !editor.view.selection().range().is_empty());
    // Text selected in a comparison's old lines can be copied, not cut.
    let old_lines = world
        .get::<EditorPanel>(panel)
        .is_some_and(|editor| editor.view.old_lines_selected());
    let primary = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let mut choice = None;
    response.context_menu(|ui| {
        for (action, label, keys) in &language {
            if ui
                .add(egui::Button::new(*label).shortcut_text(keys))
                .clicked()
            {
                choice = Some(MenuChoice::Action(action.clone()));
                ui.close();
            }
        }
        if !language.is_empty() {
            ui.separator();
        }
        let item = |ui: &mut egui::Ui, label: &str, key: &str, enabled: bool| {
            ui.add_enabled(
                enabled,
                egui::Button::new(label).shortcut_text(format!("{primary}+{key}")),
            )
            .clicked()
        };
        if item(ui, "Cut", "X", has_selection && !read_only && !old_lines) {
            choice = Some(MenuChoice::Event(egui::Event::Cut));
            ui.close();
        }
        if item(ui, "Copy", "C", has_selection || old_lines) {
            choice = Some(MenuChoice::Event(egui::Event::Copy));
            ui.close();
        }
        if item(ui, "Paste", "V", !read_only) {
            choice = Some(MenuChoice::Paste);
            ui.close();
        }
        ui.separator();
        if item(ui, "Select All", "A", true) {
            choice = Some(MenuChoice::Event(egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }));
            ui.close();
        }
    });
    let event = match choice {
        None => return,
        Some(MenuChoice::Action(action)) => {
            if let Some(mut requests) =
                world.get_resource_mut::<bedtime_workbench::ActionRequests>()
            {
                requests.submit(bedtime_workbench::ActionRequest {
                    action,
                    context: bedtime_workbench::InvocationContext::Entity(panel),
                    source: Some(panel),
                });
            }
            return;
        }
        Some(MenuChoice::Event(event)) => event,
        Some(MenuChoice::Paste) => {
            let text = world
                .get_resource_mut::<bedtime_workbench::Clipboard>()
                .and_then(|mut clipboard| clipboard.read_text().ok());
            match text {
                Some(text) => egui::Event::Paste(text),
                None => return,
            }
        }
    };
    if let Some(mut editor) = world.get_mut::<EditorPanel>(panel) {
        editor.view.queue_event(event);
    }
}

/// Where an open's state puts the cursor, revealed in the middle. Focus is
/// the panel's to give.
fn navigation(snapshot: &TextSnapshot, state: &TextOpenState) -> Navigation {
    let text = &snapshot.text;
    let byte = |position: &TextPosition| match *position {
        // The column counts characters (a tab is one), up to the line's end.
        TextPosition::LineColumn { line, column } => {
            let line = (line as usize).min(text.line_count().saturating_sub(1));
            let range = text.line_range(line);
            let start = range.start;
            let chars = text.range_text(range);
            let chars = chars.trim_end_matches(['\n', '\r']);
            start
                + chars
                    .char_indices()
                    .nth(column as usize)
                    .map_or(chars.len(), |(offset, _)| offset)
        }
        TextPosition::Byte(byte) => text.clamp_boundary(byte.min(text.len())),
    };
    let selection = match (&state.selection, &state.cursor) {
        (Some(range), _) => {
            let start = text.clamp_boundary(range.start.min(text.len()));
            let end = text.clamp_boundary(range.end.min(text.len()));
            TextSelection::new(text, start, end).ok()
        }
        (None, Some(cursor)) => match &state.anchor {
            Some(anchor) => TextSelection::new(text, byte(anchor), byte(cursor)).ok(),
            None => TextSelection::caret(text, byte(cursor)).ok(),
        },
        (None, None) => None,
    };
    let range = selection.map_or(0..0, TextSelection::range);
    Navigation {
        revision: snapshot.revision,
        range,
        selection,
        reveal: Scroll::Center,
        focus: false,
    }
}

fn error(error: DocumentError) -> EditorError {
    EditorError(error.to_string())
}

/// A view's text session over the panel's workbench document.
struct DocumentSession<'a> {
    world: &'a mut World,
    handle: DocumentHandle<TextBuffer>,
    panel: Entity,
    group: &'a mut Option<DocumentUndoGroup>,
}

impl DocumentSession<'_> {
    fn edit_in_group(
        &mut self,
        revision: u64,
        changes: Vec<BufferEdit>,
        group: DocumentUndoGroup,
    ) -> Result<u64, DocumentError> {
        self.world.bedtime_mut().edit_document_transaction(
            self.handle,
            revision,
            changes,
            EditOptions::grouped("Typing", group),
        )
    }
}

impl TextSession for DocumentSession<'_> {
    fn snapshot(&self) -> Result<TextSnapshot, EditorError> {
        let workbench = self.world.bedtime();
        Ok(TextSnapshot {
            text: workbench.read_document(self.handle).map_err(error)?.clone(),
            revision: workbench
                .inspect_document(self.handle.id())
                .map_err(error)?
                .revision,
        })
    }

    fn changes_since(&self, revision: u64) -> Result<Option<Vec<TextCommit>>, EditorError> {
        Ok(self
            .world
            .bedtime()
            .document_changes_since(self.handle, revision)
            .map_err(error)?
            .map(|commits| {
                commits
                    .into_iter()
                    .map(|commit| TextCommit {
                        revision: commit.revision,
                        changes: commit
                            .changes
                            .map(|changes| changes.iter().map(TextDelta::from).collect()),
                    })
                    .collect()
            }))
    }

    fn edit_buffers(
        &mut self,
        revision: u64,
        changes: Vec<BufferEdit>,
    ) -> Result<u64, EditorError> {
        let document = self.handle.id();
        if self.world.bedtime().document_has_drafts(document) {
            return Err(EditorError(
                "Another view has uncommitted text composition".into(),
            ));
        }
        let group = match *self.group {
            Some(group) => group,
            None => self
                .world
                .bedtime_mut()
                .begin_document_undo_group(document, self.panel)
                .map_err(error)?,
        };
        *self.group = Some(group);
        match self.edit_in_group(revision, changes.clone(), group) {
            // The group ended elsewhere (a save, another view): start another.
            Err(DocumentError::StaleUndoGroup) => {
                let group = self
                    .world
                    .bedtime_mut()
                    .begin_document_undo_group(document, self.panel)
                    .map_err(error)?;
                *self.group = Some(group);
                self.edit_in_group(revision, changes, group).map_err(error)
            }
            result => result.map_err(error),
        }
    }

    fn history(&mut self, action: HistoryAction) -> Result<u64, EditorError> {
        let document = self.handle.id();
        let info = self
            .world
            .bedtime()
            .inspect_document(document)
            .map_err(error)?;
        let workbench = self.world.bedtime_mut();
        match action {
            HistoryAction::Undo if info.undo_label.is_some() => {
                workbench.undo_document(document).map_err(error)
            }
            HistoryAction::Redo if info.redo_label.is_some() => {
                workbench.redo_document(document).map_err(error)
            }
            _ => Ok(info.revision),
        }
    }

    fn end_undo_group(&mut self) {
        if let Some(group) = self.group.take() {
            let _ = self
                .world
                .bedtime_mut()
                .end_document_undo_group(self.handle.id(), group);
        }
    }

    fn set_composing(&mut self, _: egui::Id, composing: bool) {
        if composing {
            self.world.entity_mut(self.panel).insert(DocumentDraft);
        } else {
            self.world.entity_mut(self.panel).remove::<DocumentDraft>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bedtime_document::MemorySource;
    use bedtime_workbench::{OpenOptions, WorkbenchCorePlugins};

    /// A workbench with the editor, and `text` open in two editor panels.
    fn host(text: &str) -> (App, DocumentHandle<TextBuffer>, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((WorkbenchCorePlugins, CodePlugin));
        let world = app.world_mut();
        let layout = world.bedtime_mut().layouts_mut().create("Test").unwrap();
        world.bedtime_mut().layouts_mut().activate(layout).unwrap();
        let source = MemorySource::new("notes", TextBuffer::from(text));
        let first = world
            .bedtime_mut()
            .open_document(source.clone(), OpenOptions::default())
            .unwrap();
        let second = world
            .bedtime_mut()
            .open_document(
                source,
                OpenOptions {
                    target: bedtime_workbench::Target::New,
                    ..default()
                },
            )
            .unwrap();
        let document = world.get::<DocumentReference>(first).unwrap().document();
        let handle = world.bedtime().cast_document(document).unwrap();
        // Loading happens on a worker.
        for _ in 0..200 {
            app.update();
            let info = app.world().bedtime().inspect_document(document).unwrap();
            if info.status == DocumentStatus::Ready {
                return (app, handle, first, second);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the document never loaded");
    }

    fn session<'a>(
        world: &'a mut World,
        handle: DocumentHandle<TextBuffer>,
        panel: Entity,
        group: &'a mut Option<DocumentUndoGroup>,
    ) -> DocumentSession<'a> {
        DocumentSession {
            world,
            handle,
            panel,
            group,
        }
    }

    #[test]
    fn views_share_the_documents_text_and_history() {
        let (mut app, handle, first, second) = host("original");
        let (mut one, mut two) = (None, None);
        let mut editing = session(app.world_mut(), handle, first, &mut one);
        editing
            .edit(
                0,
                TextEdit {
                    range: 0..0,
                    replacement: "é".into(),
                },
            )
            .unwrap();
        assert_eq!(editing.snapshot().unwrap().text, "éoriginal");
        // A stale revision changes nothing.
        assert!(
            editing
                .edit(
                    0,
                    TextEdit {
                        range: 0..0,
                        replacement: "x".into(),
                    },
                )
                .is_err()
        );
        let mut other = session(app.world_mut(), handle, second, &mut two);
        other.history(HistoryAction::Undo).unwrap();
        assert_eq!(other.snapshot().unwrap().text, "original");
        other.history(HistoryAction::Redo).unwrap();
        assert_eq!(other.snapshot().unwrap().text, "éoriginal");
        let info = app.world().bedtime().inspect_document(handle.id()).unwrap();
        assert!(info.dirty);

        // Composing in one view blocks edits from the other.
        session(app.world_mut(), handle, first, &mut one).set_composing(egui::Id::NULL, true);
        let revision = info.revision;
        let mut other = session(app.world_mut(), handle, second, &mut two);
        assert!(
            other
                .edit(
                    revision,
                    TextEdit {
                        range: 0..0,
                        replacement: "y".into(),
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn open_states_become_a_selection_revealed_in_the_middle() {
        let snapshot = TextSnapshot {
            revision: 3,
            text: TextBuffer::from("one\n\ttwo\nthree"),
        };
        let at = |cursor| TextOpenState {
            cursor: Some(cursor),
            ..Default::default()
        };
        let line = navigation(
            &snapshot,
            &at(TextPosition::LineColumn { line: 1, column: 4 }),
        );
        // Columns count characters: the tab is one.
        assert_eq!(line.selection.unwrap().head(), 8);
        assert_eq!(
            (line.revision, line.reveal, line.focus),
            (3, Scroll::Center, false)
        );
        let past_the_end = navigation(
            &snapshot,
            &at(TextPosition::LineColumn { line: 9, column: 0 }),
        );
        // The last line's start.
        assert_eq!(past_the_end.selection.unwrap().head(), 9);
        let selected = navigation(
            &snapshot,
            &TextOpenState {
                selection: Some(4..9),
                ..Default::default()
            },
        );
        assert_eq!(selected.range, 4..9);
        assert_eq!(
            navigation(&snapshot, &TextOpenState::default()).selection,
            None
        );
    }
}
