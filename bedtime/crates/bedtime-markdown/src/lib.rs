//! Markdown Preview: the document rendered, following edits. Code blocks are
//! coloured by the document's syntax analysis (shared with its editors), so
//! the preview waits briefly for it after each edit instead of flashing
//! uncoloured code. Links open in the browser, relative files in the app,
//! and `#anchors` scroll to their heading. Images beside the file show in
//! place, at their own size or the text's width.
//!
//! It isn't the default for Markdown files (the editor is): a Markdown
//! editor shows it beside its text (Code, Split and Preview at the top
//! right, as IntelliJ's), and it's in "Open With" on its own.
//!
//! Parsing and drawing are `bedtime_ui::markdown` (`MarkdownView`); this
//! crate shows a document's text with it and follows its links.
use bedtime_code::{
    AsideMode, EditorAside, EditorPanel,
    syntax::{AnalysisStatus, DocumentSyntax, SyntaxViewer},
};
use bedtime_document::TextBuffer;
use bedtime_ui::{
    UiContext, egui,
    markdown::{MarkdownView, percent_decode},
    theme::SyntaxRole,
};
#[cfg(feature = "persistence")]
use bedtime_workbench::persistence::ReflectPersist;
use bedtime_workbench::{
    BedtimeWorldExt, DocumentReference, Format, FormatId, FormatsAppExt, Notification, Panel,
    PathOptions, TEXT, ViewersAppExt, viewer_document,
};
use bevy::prelude::*;
use std::{path::PathBuf, time::Duration};

pub use bedtime_ui::markdown::{Block, Callout, Code, Item, Markdown, Run, Style, parse, slug};

/// Markdown files. bedtime-code knows them as a language too (formats are
/// shared by id).
pub const MARKDOWN: FormatId = FormatId("markdown");

pub struct MarkdownPlugin;

mod paste_image;

impl Plugin for MarkdownPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<MarkdownPanel>()
            .register_format(
                Format::new(MARKDOWN)
                    .extensions(["md", "markdown", "mdown", "mkd", "mkdn"])
                    .conforms_to([TEXT]),
            )
            .register_viewer::<TextBuffer, MarkdownPanel>("Markdown Preview")
            .formats([MARKDOWN])
            // The editor stays the default; an app can say otherwise.
            .set_default_viewer::<EditorPanel>(MARKDOWN)
            .init_resource::<MarkdownDefaults>()
            .add_systems(Update, (attach_previews, open_readme, paste_image::paste_images));
        #[cfg(feature = "persistence")]
        {
            use bedtime_workbench::settings::SettingsAppExt;
            app.register_setting::<PreviewBeside>()
                .register_setting::<OpenReadme>();
        }
    }
}

#[cfg(feature = "persistence")]
bedtime_workbench::settings! {
    "Markdown" {
        /// The preview beside a Markdown file's text, in its editor.
        pub PreviewBeside: bool {
            default: true,
            key: "markdown.preview_beside",
            label: "Preview beside the text",
            description: "Markdown files open with their preview beside the text (Code, Split and Preview switch it)",
            apply: |world, on| world.resource_mut::<MarkdownDefaults>().preview_beside = *on,
        }
        /// Zed's: a folder opening with no files open shows its README.
        pub OpenReadme: bool {
            default: false,
            key: "markdown.open_readme",
            label: "Open the README",
            description: "When a folder opens with no files open, show its README",
            apply: |world, on| world.resource_mut::<MarkdownDefaults>().open_readme = *on,
        }
    }
}

/// How Markdown editors start out (`PreviewBeside`).
#[derive(Resource, Clone, Copy, Debug)]
pub struct MarkdownDefaults {
    pub preview_beside: bool,
    pub open_readme: bool,
}

impl Default for MarkdownDefaults {
    fn default() -> Self {
        Self {
            preview_beside: true,
            open_readme: false,
        }
    }
}

/// With Open the README on: once a folder's layout has come back (a few
/// frames after it opens), its README opens if no file is open.
fn open_readme(world: &mut World, mut seen: Local<Option<PathBuf>>, mut frames: Local<u32>) {
    let Some(root) = world.get_resource::<bedtime_workbench::Root>().map(|r| r.0.clone()) else {
        return;
    };
    if seen.as_ref() == Some(&root) {
        return;
    }
    // The layout restores over the first frames.
    *frames += 1;
    if *frames < 20 {
        return;
    }
    *frames = 0;
    *seen = Some(root.clone());
    if !world
        .get_resource::<MarkdownDefaults>()
        .is_some_and(|defaults| defaults.open_readme)
    {
        return;
    }
    let editors = world
        .query_filtered::<(), With<DocumentReference>>()
        .iter(world)
        .count();
    if editors > 0 {
        return;
    }
    let readme = ["README.md", "Readme.md", "readme.md", "README.markdown", "README"]
        .iter()
        .map(|name| root.join(name))
        .find(|path| path.is_file());
    if let Some(readme) = readme {
        let _ = world.bedtime_mut().open_path(&readme, PathOptions::default());
    }
}

/// Whether `file` is Markdown, by its extension.
fn is_markdown(file: &std::path::Path) -> bool {
    file.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["md", "markdown", "mdown", "mkd", "mkdn"].contains(&e.to_ascii_lowercase().as_str()))
}

/// Markdown editors get their preview beside them, once each: Split, or
/// with the preview off by default Code (the switch brings it).
fn attach_previews(world: &mut World) {
    let editors: Vec<(Entity, bedtime_workbench::DocumentId)> = world
        .query_filtered::<(Entity, &DocumentReference), (With<EditorPanel>, Without<EditorAside>)>()
        .iter(world)
        .map(|(entity, document)| (entity, document.document()))
        .collect();
    if editors.is_empty() {
        return;
    }
    let beside = world
        .get_resource::<MarkdownDefaults>()
        .is_none_or(|defaults| defaults.preview_beside);
    for (editor, document) in editors {
        let Some(file) = world.bedtime().document_file(document) else {
            continue;
        };
        if !is_markdown(&file) {
            continue;
        }
        let mut aside = EditorAside::new("Preview", draw_aside);
        aside.mode = if beside { AsideMode::Split } else { AsideMode::Code };
        world
            .entity_mut(editor)
            .insert((aside, PreviewState::default(), SyntaxViewer::default()));
    }
}

/// A Markdown editor's preview, beside its text.
fn draw_aside(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, editor: Entity) {
    if world.get::<PreviewState>(editor).is_none() {
        world.entity_mut(editor).insert(PreviewState::default());
    }
    let fill = ui.visuals().extreme_bg_color;
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, fill);
    // The two scroll together: whichever is scrolled leads.
    let now = ui.input(|i| i.time);
    let editor_top = world.get::<EditorPanel>(editor).and_then(|e| e.view.top_byte);
    let scrolling_here = ui.rect_contains_pointer(rect)
        && ui.input(|i| i.smooth_scroll_delta.y != 0.0 || i.pointer.primary_down());
    if !scrolling_here
        && let Some(mut state) = world.get_mut::<PreviewState>(editor)
        && state.editor_top != editor_top
    {
        state.editor_top = editor_top;
        if now >= state.quiet_until
            && let (Some(shown), Some(top)) = (&mut state.shown, editor_top)
        {
            shown.view.sync_to = Some(top);
        }
    }
    // Formatting for the text beside it, at the preview's top left (its
    // Code/Split/Preview switch is at the right).
    let mut invoke: Option<bedtime_workbench::ActionId> = None;
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        use bedtime_code::editor::{MarkdownBold, MarkdownCode, MarkdownItalic, MarkdownLink, MarkdownStrikethrough};
        use bedtime_workbench::ActionId;
        let buttons = [
            (egui::RichText::new("B").strong(), "Bold", ActionId::of::<MarkdownBold>()),
            (egui::RichText::new("I").italics(), "Italic", ActionId::of::<MarkdownItalic>()),
            (egui::RichText::new("</>").monospace(), "Code", ActionId::of::<MarkdownCode>()),
            (egui::RichText::new("S").strikethrough(), "Strikethrough", ActionId::of::<MarkdownStrikethrough>()),
            (egui::RichText::new("Link"), "Link", ActionId::of::<MarkdownLink>()),
        ];
        for (text, tip, action) in buttons {
            if ui.small_button(text).on_hover_text(tip).clicked() {
                invoke = Some(action);
            }
        }
    });
    // The text gets the keyboard back (its commands run while it has it),
    // then the command runs for it.
    if let Some(action) = invoke {
        if let Some(document) = world.get::<DocumentReference>(editor).map(DocumentReference::document) {
            ui.memory_mut(|memory| memory.request_focus(bedtime_code::editor::editor_id(editor, document)));
        }
        if let Some(mut state) = world.get_mut::<PreviewState>(editor) {
            state.format = Some((action, 10));
        }
        ui.ctx().request_repaint();
    }
    let pending = world.get::<PreviewState>(editor).and_then(|state| state.format.clone());
    if let Some((action, frames)) = pending {
        let ready = world.get::<EditorPanel>(editor).is_some_and(|e| e.view.has_keyboard());
        if let Some(mut state) = world.get_mut::<PreviewState>(editor) {
            state.format = (!ready && frames > 0).then(|| (action.clone(), frames - 1));
        }
        if ready {
            world
                .resource_mut::<bedtime_workbench::ActionRequests>()
                .submit(bedtime_workbench::ActionRequest {
                    action,
                    context: bedtime_workbench::InvocationContext::Entity(editor),
                    source: None,
                });
        } else {
            ui.ctx().request_repaint();
        }
    }
    egui::Frame::NONE
        .inner_margin(egui::Margin { left: 12, right: 8, top: 4, bottom: 4 })
        .show(ui, |ui| draw_preview(ui, world, context, editor));
    if scrolling_here {
        let top = world
            .get::<PreviewState>(editor)
            .and_then(|state| state.shown.as_ref()?.view.top_byte);
        if let Some(top) = top
            && Some(top) != editor_top
        {
            bedtime_code::scroll_line_to_top(world, editor, top);
            if let Some(mut state) = world.get_mut::<PreviewState>(editor) {
                state.quiet_until = now + 0.4;
            }
        }
    }
}

/// How long a new revision waits for its code's colours.
const WAIT_FOR_COLOURS: f64 = 0.3;

#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
#[cfg_attr(feature = "persistence", reflect(Persist))]
#[require(SyntaxViewer, PreviewState)]
pub struct MarkdownPanel {}

/// What a preview shows (on its panel, or on the editor it's beside).
#[derive(Component, Default)]
struct PreviewState {
    shown: Option<Shown>,
    /// When the document changed past `shown`.
    waiting_since: Option<f64>,
    /// A heading to scroll to, by anchor.
    scroll_to: Option<String>,
    /// Beside an editor: the editor's top as last followed, and until when
    /// the editor's moves are its following the preview (not to follow back).
    editor_top: Option<usize>,
    quiet_until: f64,
    /// A toolbar button's command, run once the text has the keyboard
    /// again (the click took it), and for how many more frames to wait.
    format: Option<(bedtime_workbench::ActionId, u8)>,
    /// A block double-clicked in the preview, being edited where it shows
    /// (VS Code's Edit in Preview): its source range and the revision it's of.
    editing: Option<(std::ops::Range<usize>, u64)>,
}

struct Shown {
    revision: u64,
    view: MarkdownView,
    coloured: bool,
}

impl Panel for MarkdownPanel {
    const LABEL: &'static str = "Markdown Preview";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        draw_preview(ui, world, context, panel);
    }
}

/// The rendered document of `panel` (a preview panel, or an editor the
/// preview is beside).
fn draw_preview(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
    {
        let Some(document) = viewer_document::<TextBuffer>(ui, world, panel) else {
            return;
        };
        let Some(entity) = world
            .get::<DocumentReference>(panel)
            .map(|r| r.document().entity())
        else {
            return;
        };
        let now = ui.input(|i| i.time);
        let syntax = world.get::<DocumentSyntax>(entity);
        // Colours for `revision` are on their way.
        let colouring = |revision: u64| {
            syntax.is_some_and(|syntax| {
                syntax.at(revision).is_none() && *syntax.session.status() == AnalysisStatus::Pending
            })
        };
        let pending = colouring(document.revision);
        let observation = syntax
            .and_then(|syntax| syntax.at(document.revision))
            .cloned();
        let base = world
            .bedtime()
            .holder_file(panel)
            .and_then(|file| file.parent().map(PathBuf::from));
        let Some(mut state) = world.get_mut::<PreviewState>(panel) else {
            return;
        };
        let state = &mut *state;
        let stale = state
            .shown
            .as_ref()
            .is_none_or(|shown| shown.revision != document.revision);
        if stale {
            let since = *state.waiting_since.get_or_insert(now);
            if state.shown.is_none() || !pending || now - since >= WAIT_FOR_COLOURS {
                let text = document.model.range_text(0..document.model.len());
                let mut view = MarkdownView::new(&text);
                view.images = true;
                state.shown = Some(Shown {
                    revision: document.revision,
                    view,
                    coloured: false,
                });
                state.waiting_since = None;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
        if let Some(shown) = &mut state.shown
            && !shown.coloured
        {
            if let Some(observation) = observation.filter(|_| shown.revision == document.revision) {
                let spans: Vec<_> = observation
                    .highlights
                    .iter()
                    .filter_map(|h| Some((h.range.clone(), SyntaxRole::of_capture(&h.capture)?)))
                    .collect();
                shown.view.colour(&spans);
                shown.coloured = true;
            } else if pending {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
        let mut clicked = None;
        let mut saved = None;
        if let Some(shown) = &mut state.shown {
            if let Some(anchor) = state.scroll_to.take() {
                shown.view.scroll_to = Some(anchor);
            }
            shown.view.base = base;
            clicked = shown.view.show(ui, context);
            // Double-click a block: its source, to edit where it shows.
            if let Some(block) = shown.view.double_clicked.take()
                && shown.view.editing.is_none()
                && shown.revision == document.revision
            {
                let source = document.model.range_text(0..document.model.len());
                if let Some(range) = shown.view.block_source(block, &source) {
                    shown.view.editing = Some((block, source[range.clone()].to_owned(), true));
                    state.editing = Some((range, document.revision));
                }
            }
            if let Some(outcome) = shown.view.edited.take() {
                shown.view.editing = None;
                if let (Some(text), Some((range, revision))) = (outcome, state.editing.take()) {
                    saved = Some((range, revision, text));
                }
                state.editing = None;
            }
        }
        if let Some(link) = clicked {
            follow(world, panel, &link);
        }
        if let Some((range, revision, text)) = saved {
            save_block(world, panel, range, revision, text);
        }
    }
}

/// An edited block's text back into its source.
fn save_block(world: &mut World, panel: Entity, range: std::ops::Range<usize>, revision: u64, text: String) {
    let result = (|| -> Result<(), String> {
        let document = world
            .get::<DocumentReference>(panel)
            .map(DocumentReference::document)
            .ok_or("Nothing is shown")?;
        let workbench = world.bedtime();
        let handle = workbench.cast_document::<TextBuffer>(document).map_err(|e| e.to_string())?;
        let now = workbench.inspect_document(document).map_err(|e| e.to_string())?.revision;
        if now != revision {
            return Err("The text changed meanwhile: not saved".into());
        }
        world
            .bedtime_mut()
            .edit_document(
                handle,
                revision,
                bedtime_document::text::BufferEdit::new(range, text.trim_end().to_owned()),
                bedtime_workbench::EditOptions::new("Edit in Preview"),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })();
    if let Err(error) = result {
        world
            .bedtime_mut()
            .notify(bedtime_workbench::Notification::warning(format!("Edit in Preview: {error}")));
    }
}

/// Check or uncheck the task whose `[ ]` starts at `marker` in `panel`'s
/// document.
fn toggle_task(world: &mut World, panel: Entity, marker: usize) -> Result<(), String> {
    let document = world
        .get::<DocumentReference>(panel)
        .map(DocumentReference::document)
        .ok_or("Nothing is shown")?;
    let workbench = world.bedtime();
    let handle = workbench
        .cast_document::<TextBuffer>(document)
        .map_err(|e| e.to_string())?;
    let text = workbench.read_document(handle).map_err(|e| e.to_string())?;
    let mark = marker + 1;
    let now = text.range_text(mark..(mark + 1).min(text.len()));
    let replacement = match now.as_str() {
        " " => "x",
        "x" | "X" => " ",
        _ => return Err("The task's box moved: try again".into()),
    };
    let revision = workbench
        .inspect_document(document)
        .map_err(|e| e.to_string())?
        .revision;
    world
        .bedtime_mut()
        .edit_document(
            handle,
            revision,
            bedtime_document::text::BufferEdit::new(mark..mark + 1, replacement.to_owned()),
            bedtime_workbench::EditOptions::new("Toggle Task"),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Open a clicked link: an anchor here, a web page outside, a file in the app.
fn follow(world: &mut World, panel: Entity, link: &str) {
    // A task's box: `[ ]` and `[x]` swap in the source, one undoable edit.
    if let Some(marker) = link.strip_prefix("task:").and_then(|at| at.parse::<usize>().ok()) {
        if let Err(error) = toggle_task(world, panel, marker) {
            world.bedtime_mut().notify(Notification::warning(error));
        }
        return;
    }
    if let Some(anchor) = link.strip_prefix('#') {
        if let Some(mut state) = world.get_mut::<PreviewState>(panel) {
            state.scroll_to = Some(anchor.to_lowercase());
        }
        return;
    }
    let external = link.contains("://") || link.starts_with("mailto:");
    let result = if external {
        world.bedtime_mut().open_externally_from(link, panel)
    } else {
        let file = link.split('#').next().unwrap_or(link);
        let file = percent_decode(file);
        match world.bedtime().holder_file(panel) {
            Some(viewer) => {
                let base = viewer.parent().unwrap_or(std::path::Path::new(""));
                let path = base.join(&file);
                world
                    .bedtime_mut()
                    .open_path(
                        &path,
                        PathOptions {
                            place: Some(bedtime_workbench::Placement::From(panel)),
                            ..default()
                        },
                    )
                    .map(|_| ())
                    .map_err(|error| format!("{}: {error}", path.display()))
            }
            None => Err(format!("{file} is relative to a file this isn't")),
        }
    };
    if let Err(error) = result {
        world.bedtime_mut().notify(Notification::warning(error));
    }
}
