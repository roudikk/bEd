//! The Claude Code panel, laid out as Claude Code's desktop app: the
//! conversation, Claude's questions before a tool runs, and the box to
//! write in with the permission mode, model and effort under it.
//!
//! - Enter sends; Shift+Enter is a new line. While Claude works, Stop
//!   interrupts it, and a message sent then waits its turn.
//! - Files dropped on the panel (from the file tree, or from outside bEd)
//!   are mentioned at the end of the message as `@path`, as Claude Code
//!   takes them.
//! - The header: the conversation's title, Remote Control, past
//!   conversations, and New.
use crate::session::{self, Answer, Claude, Permission, SessionState};
use crate::transcript::Item;
use bedtime_ui::{
    BuiltinIcon, LinksWorldExt as _, UiContext, egui,
    markdown::{MarkdownStyle, MarkdownView},
};
use bedtime_workbench::{Panel, PanelsAppExt as _, Root, ShowPanel};
use bevy::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

/// The panel.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
pub struct ClaudePanel;

impl ShowPanel for ClaudePanel {
    const SHOW: &'static str = "claude.panel";
    const SHOW_LABEL: &'static str = "Claude Code";
}

/// Opens the panel.
pub type OpenClaude = bedtime_workbench::Show<ClaudePanel>;

pub(crate) fn install(app: &mut App) {
    app.add_panel::<ClaudePanel>().init_resource::<Views>();
}

/// Markdown parsed once per text, not each frame: by item, with the text
/// it was parsed from.
#[derive(Resource, Default)]
struct Views(HashMap<usize, Shown>, Past);

/// The folder's saved conversations, read again at most every few seconds
/// while the list is open.
#[derive(Default)]
struct Past {
    read: Option<std::time::Instant>,
    list: Vec<crate::history::Past>,
}

impl Past {
    fn get(&mut self, root: Option<&std::path::Path>) -> &[crate::history::Past] {
        if self.read.is_none_or(|read| read.elapsed() > std::time::Duration::from_secs(3)) {
            self.list = root.map(|root| crate::history::list(root, 40)).unwrap_or_default();
            self.read = Some(std::time::Instant::now());
        }
        &self.list
    }
}

fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

enum Intent {
    Start,
    Send,
    Stop,
    New,
    Resume(String, String),
    Answer(usize, Answer),
    Pick(usize, String, String),
    Mode(String),
    Model(Option<String>),
    Effort(Option<String>),
    Remote(bool),
    Open(String),
    /// In the system's browser, where you're signed in to claude.ai.
    Browse(String),
    LogIn,
    Dropped(Vec<PathBuf>),
    /// Open or close the sessions list.
    Sessions,
    Switch(usize),
    Close(usize),
    /// A command picked from the `/` list: its name, in the box.
    Complete(String),
    /// Ctrl+V with an image on the clipboard.
    PasteImage,
    /// `@`, or Add Context: the folder's files and folders to mention.
    OpenPicker,
}

/// Claude Code's permission modes, as its desktop app names them.
const MODES: &[(&str, &str, &str)] = &[
    ("default", "Ask permissions", "Claude asks before editing files or running commands"),
    ("acceptEdits", "Accept edits", "Claude edits files without asking; commands still ask"),
    ("plan", "Plan mode", "Claude reads and plans, and changes nothing until you approve the plan"),
    ("auto", "Auto", "Claude decides what's safe to run, and asks about the rest"),
    ("bypassPermissions", "Bypass permissions", "Claude does everything without asking"),
];

impl Panel for ClaudePanel {
    const LABEL: &'static str = "Claude Code";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _panel: Entity) {
        let mut intents = Vec::new();
        // Dropped files and images (from the tree or outside bEd), as
        // Copilot Chat takes them, the drop shown while it hovers.
        let dropped = bedtime_copilot::composer::take_drops(ui, ui.max_rect());
        if !dropped.is_empty() {
            intents.push(Intent::Dropped(dropped));
        }
        let root = world.get_resource::<Root>().map(|root| root.0.clone());
        {
            let claude = world.resource::<Claude>();
            if !claude.running() && claude.error.is_none() {
                intents.push(Intent::Start);
            }
        }
        let mut views = std::mem::take(&mut world.resource_mut::<Views>().0);
        let mut past = std::mem::take(&mut world.resource_mut::<Views>().1);
        let margin = context.metrics.spacing[0] * 2.0;
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            let mut claude = world.resource_mut::<Claude>();
            let width = ui.available_width();
            ui.set_max_width(width);
            header(ui, context, &claude, &mut intents);
            let composer_id = egui::Id::new("claude-composer-height");
            let composer_height = ui
                .ctx()
                .data(|data| data.get_temp::<f32>(composer_id))
                .unwrap_or(context.metrics.font_size * 7.0);
            // The box at most most of the panel: what it measured last
            // frame can't take all the conversation's room (it once grew
            // to fill it).
            let composer_height = composer_height.min(ui.available_height() * 0.8);
            let transcript_height = (ui.available_height() - composer_height - 12.0).max(60.0);
            // At most the panel's width: a vertical scroll area otherwise
            // keeps the width of anything once laid out wider.
            egui::ScrollArea::vertical()
                .id_salt("claude-transcript")
                .max_width(width)
                .max_height(transcript_height)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(width));
                    if claude.listing {
                        sessions_list(ui, &claude, past.get(root.as_deref()), &mut intents);
                        return;
                    }
                    if claude.transcript.items.is_empty() {
                        empty(ui, &claude, &mut intents);
                    }
                    draw_items(ui, context, &claude, &mut views, &mut intents);
                    let permissions = claude.permissions.clone();
                    for (index, permission) in permissions.iter().enumerate() {
                        ui.push_id(("permission", index), |ui| {
                            draw_permission(ui, context, permission, index, &mut views, &mut intents)
                        });
                    }
                });
            ui.add_space(6.0);
            let before = ui.cursor().min;
            ui.set_max_width(width);
            composer(ui, context, &mut claude, &mut intents);
            let height = ui.cursor().min.y - before.y;
            ui.ctx().data_mut(|data| data.insert_temp(composer_id, height));
        });
        // Views for items no longer there (a new conversation) go.
        let count = world.resource::<Claude>().transcript.items.len();
        views.retain(|index, _| *index < count || *index >= 1_000_000);
        // The folder's files for @, once found.
        {
            let mut claude = world.resource_mut::<Claude>();
            if let Some(found) = claude.picker.finding.as_ref().and_then(|task| task.try_recv().ok()) {
                claude.picker.finding = None;
                claude.picker.files = Some(found);
            }
        }
        world.resource_mut::<Views>().0 = views;
        world.resource_mut::<Views>().1 = past;
        for intent in intents {
            match intent {
                Intent::Start => session::start(world),
                Intent::Send => session::send(world),
                Intent::Stop => session::interrupt(world),
                Intent::New => session::new_conversation(world),
                Intent::Resume(id, title) => session::resume(world, id, title),
                Intent::Answer(index, answer) => session::answer(world, index, answer),
                Intent::Pick(index, question, label) => {
                    if let Some(permission) = world.resource_mut::<Claude>().permissions.get_mut(index) {
                        permission.answers.insert(question, label);
                    }
                }
                Intent::Mode(mode) => session::set_mode(world, mode),
                Intent::Model(model) => session::set_model(world, model),
                Intent::Effort(effort) => session::set_effort(world, effort),
                Intent::Remote(on) => session::remote_control(world, on),
                Intent::Open(url) => {
                    let _ = world.open_externally(&url);
                }
                Intent::Browse(url) => {
                    let _ = bedtime_ui::open_with_system(&url);
                }
                Intent::LogIn => session::log_in(world),
                Intent::Sessions => {
                    let mut claude = world.resource_mut::<Claude>();
                    claude.listing = !claude.listing;
                }
                Intent::Switch(index) => session::switch(world, index),
                Intent::Close(index) => session::close(world, index),
                Intent::Complete(name) => {
                    world.resource_mut::<Claude>().input = format!("/{name} ");
                    complete_at_end(ui.ctx());
                }
                Intent::Dropped(paths) => {
                    let mut claude = world.resource_mut::<Claude>();
                    let claude = &mut **claude;
                    let problems = bedtime_copilot::composer::add_paths_to(&mut claude.attachments, &mut claude.mention, &paths);
                    for problem in problems {
                        claude.transcript.note(format!("Couldn't attach {problem}"), true);
                    }
                }
                Intent::PasteImage => paste_image(world),
                Intent::OpenPicker => open_picker(world),
            }
        }
    }
}

fn input_id() -> egui::Id {
    egui::Id::new("claude-input")
}

/// The title, Remote Control, past conversations and New.
fn header(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    claude: &Claude,
    intents: &mut Vec<Intent>,
) {
    let title = claude.title.clone().unwrap_or_else(|| "New conversation".into());
    // From the right: New, past conversations, Remote Control; then the
    // title, in exactly the room left.
    let side = context.metrics.font_size;
    let width = ui.available_width();
    let height = ui.spacing().interact_size.y.max(side + 8.0);
    ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_max_width(width);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if context
                .frame(ui)
                .icon_button_sized(BuiltinIcon::Plus, side)
                .on_hover_text("New conversation")
                .clicked()
            {
                intents.push(Intent::New);
            }
            let listing = claude.listing;
            let waiting = claude
                .sessions
                .iter()
                .enumerate()
                .any(|(index, session)| index != claude.active && session.state() != SessionState::Idle);
            let sessions = context
                .frame(ui)
                .icon_button_sized(BuiltinIcon::History, side)
                .on_hover_text(if listing { "Back to the conversation" } else { "Sessions" });
            // Lit while the list is open.
            if listing {
                ui.painter().rect_stroke(
                    sessions.rect,
                    context.metrics.rounding.max(4.0),
                    egui::Stroke::new(1.5, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            // Another session wants you or is working: a dot on the button.
            if waiting {
                let at = sessions.rect.right_top() + egui::vec2(-3.0, 3.0);
                ui.painter().circle_filled(at, 3.0, ui.visuals().selection.stroke.color);
            }
            if sessions.clicked() {
                intents.push(Intent::Sessions);
            }
            // Remote Control: a chip, lit while it's on. Off, a click turns
            // it on; on, a click offers the link and turning it off.
            if claude.remote.available || claude.remote.on {
                let on = claude.remote.on;
                let text = egui::RichText::new("Remote Control").small();
                let chip = ui
                    .add_enabled(!claude.remote.asking, egui::Button::selectable(on, text))
                    .on_hover_text(if on {
                        "On: this conversation can be continued from claude.ai or the Claude app"
                    } else {
                        "Continue this conversation from claude.ai or the Claude app on your phone"
                    });
                if on {
                    egui::Popup::menu(&chip).show(|ui| {
                        if let Some(url) = &claude.remote.url {
                            if ui.button("Open on claude.ai").clicked() {
                                intents.push(Intent::Browse(url.clone()));
                            }
                            if ui.button("Copy Link").clicked() {
                                ui.ctx().copy_text(url.clone());
                            }
                            ui.separator();
                        }
                        if ui.button("Turn Off Remote Control").clicked() {
                            intents.push(Intent::Remote(false));
                        }
                    });
                } else if chip.clicked() {
                    intents.push(Intent::Remote(true));
                }
            }
            let room = ui.available_width();
            // Too little room for a word of it: none, not an ellipsis.
            if room > side * 4.0 {
                ui.allocate_ui_with_layout(egui::vec2(room, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_max_width(room);
                    ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
                });
            }
        });
    });
    ui.add_space(4.0);
}

/// Before anything's said: what's wrong, or what to do.
fn empty(ui: &mut egui::Ui, claude: &Claude, intents: &mut Vec<Intent>) {
    if claude.missing {
        ui.label("Claude Code isn't installed: bEd runs the claude program, and it wasn't found.");
        if ui.link("How to install Claude Code").clicked() {
            intents.push(Intent::Open("https://code.claude.com/docs/en/setup".into()));
        }
        ui.weak("Or set its path in Settings › Claude Code › Program.");
        return;
    }
    if let Some(error) = &claude.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
        if ui.button("Try Again").clicked() {
            intents.push(Intent::New);
        }
        return;
    }
    if claude.logged_out {
        log_in_prompt(ui, intents);
        return;
    }
    ui.weak("Ask Claude to explain, change or build something in this folder. It reads your files, runs commands and edits code, asking first as the mode below says. Drop files here to mention them.");
}

fn log_in_prompt(ui: &mut egui::Ui, intents: &mut Vec<Intent>) {
    ui.label("Claude Code isn't logged in.");
    if ui.button("Log In…").on_hover_text("Opens Claude's login page in your browser").clicked() {
        intents.push(Intent::LogIn);
    }
}

/// The sessions, as Claude Code's app lists them: the open ones (each its
/// own `claude`), what each is doing, and the folder's earlier ones to
/// continue. A click shows one; × stops and closes it.
fn sessions_list(ui: &mut egui::Ui, claude: &Claude, past: &[crate::history::Past], intents: &mut Vec<Intent>) {
    let visuals = ui.visuals().clone();
    let accent = visuals.selection.stroke.color;
    let small = egui::TextStyle::Body.resolve(ui.style()).size * 0.85;
    let heading = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(text).size(small).color(visuals.weak_text_color()));
        ui.add_space(2.0);
    };
    heading(ui, "Open");
    let width = ui.available_width();
    for (index, session) in claude.sessions.iter().enumerate().rev() {
        let current = index == claude.active;
        let (state, dot) = match session.state() {
            SessionState::NeedsYou => ("Needs you", true),
            SessionState::Working => ("Working", false),
            SessionState::Unread => ("", true),
            SessionState::Idle => ("", false),
        };
        let row = ui.push_id(("session", index), |ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(width, ui.spacing().interact_size.y + 6.0), egui::Sense::click());
            let title = session.title();
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &title));
            let hovered = response.hovered();
            if current || hovered {
                let fill = if current { visuals.selection.bg_fill.gamma_multiply(0.5) } else { visuals.widgets.hovered.weak_bg_fill };
                ui.painter().rect_filled(rect, 6.0, fill);
            }
            let inner = rect.shrink2(egui::vec2(10.0, 0.0));
            // Its state at the right (or × on hover), the title in the rest.
            let mut right = inner.right();
            let close = egui::Rect::from_center_size(egui::pos2(inner.right() - 8.0, rect.center().y), egui::vec2(18.0, 18.0));
            let close_hit = hovered && ui.rect_contains_pointer(close);
            if hovered {
                ui.painter().text(close.center(), egui::Align2::CENTER_CENTER, "×", egui::FontId::proportional(small * 1.2),
                    if close_hit { visuals.text_color() } else { visuals.weak_text_color() });
                right = close.left() - 6.0;
            } else if dot {
                ui.painter().circle_filled(egui::pos2(inner.right() - 4.0, rect.center().y), 3.5, accent);
                right -= 14.0;
            }
            if !state.is_empty() && !hovered {
                let galley = ui.painter().layout_no_wrap(state.into(), egui::FontId::proportional(small), visuals.weak_text_color());
                right -= galley.size().x;
                ui.painter().galley(egui::pos2(right, rect.center().y - galley.size().y / 2.0), galley, visuals.weak_text_color());
                right -= 8.0;
            }
            let mut job = egui::text::LayoutJob::simple_singleline(
                session.title(),
                egui::TextStyle::Body.resolve(ui.style()),
                if current { visuals.strong_text_color() } else { visuals.text_color() },
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width((right - inner.left()).max(10.0));
            let galley = ui.painter().layout_job(job);
            ui.painter().galley(egui::pos2(inner.left(), rect.center().y - galley.size().y / 2.0), galley, visuals.text_color());
            (response, close_hit)
        });
        let (response, close_hit) = row.inner;
        if response.clicked() {
            intents.push(if close_hit { Intent::Close(index) } else { Intent::Switch(index) });
        }
    }
    let open: std::collections::HashSet<&str> = claude.sessions.iter().filter_map(|session| session.session.as_deref()).collect();
    let earlier: Vec<_> = past.iter().filter(|conversation| !open.contains(conversation.id.as_str())).collect();
    if !earlier.is_empty() {
        heading(ui, "Earlier in this folder");
        for conversation in earlier {
            let response = ui.push_id(("past", &conversation.id), |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(width, ui.spacing().interact_size.y + 2.0), egui::Sense::click());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &conversation.title));
                if response.hovered() {
                    ui.painter().rect_filled(rect, 6.0, visuals.widgets.hovered.weak_bg_fill);
                }
                let inner = rect.shrink2(egui::vec2(10.0, 0.0));
                let ago = ui.painter().layout_no_wrap(
                    crate::history::ago(conversation.modified),
                    egui::FontId::proportional(small),
                    visuals.weak_text_color(),
                );
                let right = inner.right() - ago.size().x;
                ui.painter().galley(egui::pos2(right, rect.center().y - ago.size().y / 2.0), ago, visuals.weak_text_color());
                let mut job = egui::text::LayoutJob::simple_singleline(
                    conversation.title.clone(),
                    egui::TextStyle::Body.resolve(ui.style()),
                    visuals.weak_text_color(),
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width((right - 10.0 - inner.left()).max(10.0));
                let galley = ui.painter().layout_job(job);
                ui.painter().galley(egui::pos2(inner.left(), rect.center().y - galley.size().y / 2.0), galley, visuals.text_color());
                response
            });
            if response.inner.clicked() {
                intents.push(Intent::Resume(conversation.id.clone(), conversation.title.clone()));
            }
        }
    }
}

/// The commands matching what's typed after `/` (none once a space ends
/// the name): names starting with it first, then ones containing it.
fn matching<'a>(commands: &'a [session::Command], input: &str) -> Vec<&'a session::Command> {
    let Some(typed) = input.strip_prefix('/') else { return Vec::new() };
    if typed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let typed = typed.to_lowercase();
    let mut found: Vec<_> = commands.iter().filter(|command| command.name.to_lowercase().starts_with(&typed)).collect();
    found.extend(
        commands
            .iter()
            .filter(|command| !command.name.to_lowercase().starts_with(&typed) && command.name.to_lowercase().contains(&typed)),
    );
    found.truncate(30);
    found
}

/// The caret to the end of the box, after a completion.
fn complete_at_end(ctx: &egui::Context) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, input_id()) {
        let end = egui::text::CCursor::new(usize::MAX / 2);
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ctx, input_id());
    }
    ctx.memory_mut(|memory| memory.request_focus(input_id()));
}

/// Ctrl+V's image, if the clipboard has one: attached, mentioned at the
/// caret (text pastes as text).
fn paste_image(world: &mut World) {
    let image = world
        .get_resource_mut::<bedtime_workbench::Clipboard>()
        .and_then(|mut clipboard| clipboard.read_image_if_present().ok().flatten());
    let Some(image) = image else { return };
    let mut claude = world.resource_mut::<Claude>();
    let name = bedtime_copilot::composer::next_image_name_in(&claude.attachments);
    match bedtime_copilot::composer::ImageAttachment::from_rgba(name, image.width, image.height, image.rgba) {
        Ok(attachment) => {
            claude.attachments.push(bedtime_copilot::composer::Attachment::Image(attachment));
            let index = claude.attachments.len() - 1;
            claude.mention.push(index);
        }
        Err(error) => claude.transcript.note(format!("Couldn't paste the image: {error}"), true),
    }
}

/// `@`: the folder's files and folders, found the first time.
fn open_picker(world: &mut World) {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let needs_files = {
        let claude = world.resource::<Claude>();
        claude.picker.files.is_none() && claude.picker.finding.is_none()
    };
    if needs_files && let Some(root) = root.clone() {
        let walked = root.clone();
        let task = world
            .resource_mut::<bedtime_workbench::ManagedWork>()
            .spawn_task(None, "Find the folder's files", move |_| bedtime_copilot::composer::project_entries(&walked));
        if let Ok(task) = task {
            world.resource_mut::<Claude>().picker.finding = Some(task);
        }
    }
    let mut claude = world.resource_mut::<Claude>();
    claude.picker.open = true;
    claude.picker.query.clear();
    claude.picker.selected = 0;
    claude.picker.root = root;
}

/// A reply's Markdown, parsed once per text: the view drawn, and the next
/// one being coloured (its code blocks), drawn once it is.
#[derive(Default)]
struct Shown {
    shown: Option<(u64, MarkdownView)>,
    next: Option<(u64, MarkdownView)>,
}

fn markdown(ui: &mut egui::Ui, context: &UiContext<'_>, key: usize, text: &str, views: &mut HashMap<usize, Shown>) -> Option<String> {
    let wanted = hash(text);
    let entry = views.entry(key).or_default();
    let view = |text: &str| MarkdownView::new(text).style(MarkdownStyle::Compact).code_language("text");
    if entry.shown.as_ref().is_none_or(|(at, _)| *at != wanted) {
        // As text streams in, the code blocks would be plain until coloured
        // again, each time: the last coloured view stays until the next is.
        // One being coloured finishes rather than starting over with each
        // piece of text (it'd never finish while text streams).
        if entry.next.is_none() {
            entry.next = Some((wanted, view(text)));
        }
        if let Some((_, next)) = &mut entry.next {
            next.poll(ui.ctx());
            if !next.colouring() || entry.shown.is_none() {
                entry.shown = entry.next.take();
            }
        }
        // Still behind: colour what's there now, next.
        if entry.next.is_none() && entry.shown.as_ref().is_some_and(|(at, _)| *at != wanted) {
            entry.next = Some((wanted, view(text)));
            ui.ctx().request_repaint();
        }
    }
    entry.shown.as_mut().and_then(|(_, view)| view.show(ui, context))
}

/// Steps: what Claude does on the way (thinking, tools), drawn small and
/// quiet so what it says to you stands out.
fn is_step(item: &Item) -> bool {
    matches!(item, Item::Tool(_) | Item::Thinking(_))
}

/// The conversation: what you said, what Claude said, and between them its
/// steps. A finished run of steps folds into one line ("Ran 3 commands,
/// read 2 files"); the run it's on shows each step as it happens.
fn draw_items(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    claude: &Claude,
    views: &mut HashMap<usize, Shown>,
    intents: &mut Vec<Intent>,
) {
    let items = &claude.transcript.items;
    let mut index = 0;
    while index < items.len() {
        if !is_step(&items[index]) {
            let mentions = &claude.transcript.mentions;
            ui.push_id(index, |ui| draw_item(ui, context, &items[index], index, mentions, views, intents));
            index += 1;
            continue;
        }
        let start = index;
        while index < items.len() && is_step(&items[index]) {
            index += 1;
        }
        let current = index == items.len() && claude.busy;
        // Only thinking without its text, done: nothing to show.
        let empty = items[start..index].iter().all(|item| matches!(item, Item::Thinking(text) if text.trim().is_empty()));
        if empty && !current {
            continue;
        }
        ui.add_space(2.0);
        if index - start >= 2 && !current {
            let title = vec![(summary(&items[start..index]), step_format(ui, StepTone::Quiet, false))];
            folding(ui, ("steps", start), title, |ui| {
                for (at, item) in items.iter().enumerate().take(index).skip(start) {
                    ui.push_id(at, |ui| draw_step(ui, item, at, false));
                }
            });
        } else {
            for (at, item) in items.iter().enumerate().take(index).skip(start) {
                let last = current && at + 1 == index;
                ui.push_id(at, |ui| draw_step(ui, item, at, last));
            }
        }
        ui.add_space(2.0);
    }
    // While Claude works and isn't waiting on you: a quiet line saying so.
    // (Not under a "Thinking…" saying as much.)
    let thinking = matches!(items.last(), Some(Item::Thinking(text)) if text.trim().is_empty());
    if claude.busy && claude.permissions.is_empty() && !thinking {
        ui.add_space(4.0);
        let size = step_size(ui);
        ui.label(egui::RichText::new("Working…").italics().size(size).color(ui.visuals().weak_text_color()));
    }
}

/// A run of steps in a line: "Ran 3 commands, read 2 files, thought".
fn summary(items: &[Item]) -> String {
    let mut counts: Vec<(&str, &str, usize)> = Vec::new();
    for item in items {
        let (one, many) = match item {
            Item::Thinking(_) => ("thought", "thought"),
            Item::Tool(tool) => match tool.name.as_str() {
                "Bash" | "PowerShell" => ("ran a command", "ran {} commands"),
                "Read" | "NotebookRead" => ("read a file", "read {} files"),
                "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ("edited a file", "edited {} files"),
                "Grep" | "Glob" | "WebSearch" | "ToolSearch" => ("searched", "searched {} times"),
                "WebFetch" => ("fetched a page", "fetched {} pages"),
                "Task" | "Agent" => ("ran an agent", "ran {} agents"),
                "TodoWrite" | "TaskCreate" | "TaskUpdate" => ("updated the to-dos", "updated the to-dos"),
                _ => ("used a tool", "used {} tools"),
            },
            _ => continue,
        };
        match counts.iter_mut().find(|entry| entry.0 == one) {
            Some(entry) => entry.2 += 1,
            None => counts.push((one, many, 1)),
        }
    }
    let text = counts
        .iter()
        .map(|(one, many, n)| if *n == 1 { (*one).to_owned() } else { many.replace("{}", &n.to_string()) })
        .collect::<Vec<_>>()
        .join(", ");
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq)]
enum StepTone {
    Quiet,
    Running,
    Failed,
}

fn step_size(ui: &egui::Ui) -> f32 {
    egui::TextStyle::Body.resolve(ui.style()).size * 0.88
}

fn step_format(ui: &egui::Ui, tone: StepTone, mono: bool) -> egui::TextFormat {
    let visuals = ui.visuals();
    let color = match tone {
        StepTone::Quiet => visuals.weak_text_color(),
        StepTone::Running => visuals.text_color(),
        StepTone::Failed => visuals.error_fg_color,
    };
    let size = step_size(ui);
    let font_id = if mono { egui::FontId::monospace(size * 0.95) } else { egui::FontId::proportional(size) };
    egui::TextFormat { font_id, color, ..Default::default() }
}

/// One step: thinking, or a tool with what it's about; open, its input
/// and what came back. `last`: the one Claude's on now, a shade brighter.
fn draw_step(ui: &mut egui::Ui, item: &Item, index: usize, last: bool) {
    match item {
        // Thinking Claude Code left the text out of (it does for some):
        // nothing to open. While it's the step Claude's on, a line saying
        // so, in line with the rows' titles; after, nothing (the group's
        // summary still says "thought").
        Item::Thinking(text) if text.trim().is_empty() => {
            if last {
                ui.horizontal(|ui| {
                    ui.add_space(ui.spacing().icon_width + 4.0);
                    let mut format = step_format(ui, StepTone::Running, false);
                    format.italics = true;
                    let mut job = egui::text::LayoutJob::default();
                    job.append("Thinking…", 0.0, format);
                    ui.label(job);
                });
            }
        }
        Item::Thinking(text) => {
            let tone = if last { StepTone::Running } else { StepTone::Quiet };
            let mut format = step_format(ui, tone, false);
            format.italics = true;
            folding(ui, ("thinking", index), vec![("Thinking".into(), format)], |ui| {
                let size = step_size(ui);
                let color = ui.visuals().weak_text_color();
                ui.add(egui::Label::new(egui::RichText::new(text).italics().size(size).color(color)).wrap());
            });
        }
        Item::Tool(tool) => {
            let tone = if tool.error {
                StepTone::Failed
            } else if tool.result.is_none() && last {
                StepTone::Running
            } else {
                StepTone::Quiet
            };
            let mut title = vec![(tool.name.clone(), step_format(ui, tone, false))];
            let summary = tool.summary();
            if !summary.is_empty() {
                title.push((format!("  {summary}"), step_format(ui, StepTone::Quiet, true)));
            }
            folding(ui, ("tool", index), title, |ui| {
                match tool.name.as_str() {
                    "Edit" | "MultiEdit" => diff(ui, &tool.input),
                    "Write" => code(ui, tool.input.get("content").and_then(Value::as_str).unwrap_or_default(), 30),
                    "Bash" | "PowerShell" => {
                        code(ui, tool.input.get("command").and_then(Value::as_str).unwrap_or_default(), 30)
                    }
                    _ if !tool.input.is_null() => {
                        code(ui, &serde_json::to_string_pretty(&tool.input).unwrap_or_default(), 20)
                    }
                    _ => {}
                }
                if let Some(result) = &tool.result {
                    ui.add_space(4.0);
                    code(ui, result, 40);
                }
            });
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_item(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    item: &Item,
    index: usize,
    mentions: &HashMap<usize, Vec<bedtime_copilot::mentions::Mention>>,
    views: &mut HashMap<usize, Shown>,
    intents: &mut Vec<Intent>,
) {
    let visuals = ui.visuals().clone();
    let rounding = context.metrics.rounding.max(6.0);
    match item {
        Item::User(text) => {
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                egui::Frame::NONE
                    .fill(visuals.selection.stroke.color.gamma_multiply(0.16))
                    .corner_radius(rounding)
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        // As wide as its text (up to most of the panel),
                        // its lines left-aligned: the bubble's at the right
                        // (a right-to-left layout), its lines aren't. Laid
                        // out first for its width, since a left-to-right
                        // layout in here would take all the room there is.
                        // What it mentions, chips as in the box.
                        let most = ui.available_width() * 0.85;
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let ink = ui.visuals().text_color();
                        let mentions = mentions.get(&index).map(Vec::as_slice).unwrap_or_default();
                        if mentions.is_empty() {
                            let width = ui
                                .painter()
                                .layout(text.clone(), font, ink, most)
                                .size()
                                .x
                                .ceil();
                            ui.set_width(width);
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.add(egui::Label::new(text).wrap().selectable(true));
                            });
                        } else {
                            let galley = bedtime_copilot::mentions::layout(ui, text, mentions, font, ink, most);
                            ui.set_width(galley.size().x.ceil());
                            let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
                            let behind = ui.painter().add(egui::Shape::Noop);
                            ui.painter().galley(rect.min, galley.clone(), ink);
                            let clip = ui.clip_rect();
                            bedtime_copilot::mentions::decorate(ui, context, &galley, rect.min, text, mentions, clip, behind);
                        }
                    });
            });
            ui.add_space(8.0);
        }
        Item::Text(text) => {
            ui.add_space(4.0);
            if let Some(link) = markdown(ui, context, index, text, views) {
                intents.push(Intent::Open(link));
            }
            ui.add_space(6.0);
        }
        Item::Note { text, error } => {
            let color = if *error { visuals.error_fg_color } else { visuals.weak_text_color() };
            let size = step_size(ui);
            ui.add(egui::Label::new(egui::RichText::new(text).size(size).color(color)).wrap());
            ui.add_space(4.0);
        }
        Item::Tool(_) | Item::Thinking(_) => draw_step(ui, item, index, false),
    }
}

/// A folded row: an arrow and its title on one line, cut with an ellipsis
/// at the panel's edge (a title wider than the panel would widen the
/// scroll area, and everything in it), opening to `body`. Clicking the
/// title opens it too.
fn folding(ui: &mut egui::Ui, id: (&str, usize), title: Vec<(String, egui::TextFormat)>, body: impl FnOnce(&mut egui::Ui)) {
    use egui::collapsing_header::{CollapsingState, paint_default_icon};
    let id = ui.make_persistent_id(id);
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let header = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        state.show_toggle_button(ui, paint_default_icon);
        let room = ui.available_width().max(20.0);
        let mut job = egui::text::LayoutJob::default();
        for (text, format) in title {
            job.append(&text, 0.0, format);
        }
        // One row, cut at the room left. `truncate` too: in a horizontal
        // row a Label otherwise lays text out whole (TextWrapMode::Extend),
        // whatever the job says.
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        if ui.add(egui::Label::new(job).truncate().sense(egui::Sense::click())).clicked() {
            state.toggle(ui);
        }
    });
    state.show_body_indented(&header.response, ui, body);
}

/// Monospace text in a box, at most `lines` of it.
fn code(ui: &mut egui::Ui, text: &str, lines: usize) {
    let total = text.lines().count();
    let mut shown: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    if total > lines {
        shown.push_str(&format!("\n… {} more lines", total - lines));
    }
    egui::Frame::NONE
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(egui::RichText::new(shown).monospace()).wrap().selectable(true));
        });
}

/// An edit as removed and added lines.
fn diff(ui: &mut egui::Ui, input: &Value) {
    let edits: Vec<(String, String)> = match input.get("edits").and_then(Value::as_array) {
        Some(edits) => edits
            .iter()
            .map(|edit| {
                let text = |key: &str| edit.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
                (text("old_string"), text("new_string"))
            })
            .collect(),
        None => {
            let text = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            vec![(text("old_string"), text("new_string"))]
        }
    };
    let visuals = ui.visuals().clone();
    let removed = visuals.error_fg_color;
    let added = egui::Color32::from_rgb(0x6a, 0xb0, 0x6a);
    egui::Frame::NONE
        .fill(visuals.extreme_bg_color)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mono = egui::TextStyle::Monospace.resolve(ui.style());
            let mut job = egui::text::LayoutJob::default();
            let mut count = 0;
            for (old, new) in &edits {
                for (sign, text, color) in [("-", old, removed), ("+", new, added)] {
                    for line in text.lines() {
                        count += 1;
                        if count > 60 {
                            continue;
                        }
                        job.append(
                            &format!("{sign} {line}\n"),
                            0.0,
                            egui::TextFormat { font_id: mono.clone(), color, ..Default::default() },
                        );
                    }
                }
            }
            if count > 60 {
                job.append(
                    &format!("… {} more lines", count - 60),
                    0.0,
                    egui::TextFormat { font_id: mono, color: visuals.weak_text_color(), ..Default::default() },
                );
            }
            ui.add(egui::Label::new(job).wrap().selectable(true));
        });
}

/// Claude asking before a tool runs: what it wants to do, and Allow,
/// Always Allow or Deny. A plan is approved or not; questions are
/// answered.
fn draw_permission(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    permission: &Permission,
    index: usize,
    views: &mut HashMap<usize, Shown>,
    intents: &mut Vec<Intent>,
) {
    let visuals = ui.visuals().clone();
    egui::Frame::NONE
        .fill(visuals.warn_fg_color.gamma_multiply(0.08))
        .stroke(egui::Stroke::new(1.0, visuals.warn_fg_color.gamma_multiply(0.6)))
        .corner_radius(context.metrics.rounding.max(6.0))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let input = &permission.input;
            let text = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            match permission.tool.as_str() {
                "ExitPlanMode" => {
                    ui.strong("Claude's plan");
                    if let Some(link) = markdown(ui, context, 1_000_000 + index, &text("plan"), views) {
                        intents.push(Intent::Open(link));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Approve Plan").clicked() {
                            intents.push(Intent::Answer(index, Answer::Allow));
                        }
                        if ui.button("Keep Planning").clicked() {
                            intents.push(Intent::Answer(index, Answer::Deny));
                        }
                    });
                    return;
                }
                "AskUserQuestion" => {
                    let questions = input.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
                    for question in &questions {
                        let asked = question.get("question").and_then(Value::as_str).unwrap_or_default().to_owned();
                        ui.strong(&asked);
                        let picked = permission.answers.get(&asked).cloned();
                        for option in question.get("options").and_then(Value::as_array).into_iter().flatten() {
                            let label = option.get("label").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let about = option.get("description").and_then(Value::as_str).unwrap_or_default();
                            let chosen = picked.as_deref() == Some(label.as_str());
                            if ui.selectable_label(chosen, &label).on_hover_text(about).clicked() {
                                intents.push(Intent::Pick(index, asked.clone(), label));
                            }
                        }
                        ui.add_space(6.0);
                    }
                    let all = questions.iter().all(|question| {
                        question
                            .get("question")
                            .and_then(Value::as_str)
                            .is_some_and(|asked| permission.answers.contains_key(asked))
                    });
                    ui.horizontal(|ui| {
                        if ui.add_enabled(all, egui::Button::new("Answer")).clicked() {
                            intents.push(Intent::Answer(index, Answer::Allow));
                        }
                        if ui.button("Skip").clicked() {
                            intents.push(Intent::Answer(index, Answer::Deny));
                        }
                    });
                    return;
                }
                _ => {}
            }
            ui.strong(format!("Allow {}?", permission.shown));
            if let Some(description) = &permission.description {
                ui.weak(description);
            }
            match permission.tool.as_str() {
                "Bash" | "PowerShell" => code(ui, &text("command"), 30),
                "Edit" | "MultiEdit" => {
                    ui.monospace(text("file_path"));
                    diff(ui, input);
                }
                "Write" => {
                    ui.monospace(text("file_path"));
                    code(ui, &text("content"), 20);
                }
                _ if !input.is_null() => code(ui, &serde_json::to_string_pretty(input).unwrap_or_default(), 16),
                _ => {}
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Allow").clicked() {
                    intents.push(Intent::Answer(index, Answer::Allow));
                }
                if !permission.suggestions.is_empty() {
                    let rules = rules(&permission.suggestions);
                    if ui
                        .button("Always Allow")
                        .on_hover_text(if rules.is_empty() { "Don't ask again for this".to_owned() } else { format!("Don't ask again: {rules}") })
                        .clicked()
                    {
                        intents.push(Intent::Answer(index, Answer::AlwaysAllow));
                    }
                }
                if ui.button("Deny").clicked() {
                    intents.push(Intent::Answer(index, Answer::Deny));
                }
            });
        });
    ui.add_space(8.0);
}

/// Claude Code's suggested rules, as it writes them (`Bash(git status:*)`).
fn rules(suggestions: &[Value]) -> String {
    suggestions
        .iter()
        .flat_map(|suggestion| suggestion.get("rules").and_then(Value::as_array).into_iter().flatten())
        .map(|rule| {
            let tool = rule.get("toolName").and_then(Value::as_str).unwrap_or_default();
            match rule.get("ruleContent").and_then(Value::as_str) {
                Some(content) => format!("{tool}({content})"),
                None => tool.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The box to write in, and under it the mode, model, effort and Send.
fn composer(ui: &mut egui::Ui, context: &UiContext<'_>, claude: &mut Claude, intents: &mut Vec<Intent>) {
    let visuals = ui.visuals().clone();
    if claude.logged_out && !claude.transcript.items.is_empty() {
        log_in_prompt(ui, intents);
        ui.add_space(4.0);
    }
    use bedtime_copilot::{composer::labels, mentions};
    // What was added (picked, dropped, pasted): mentioned at the caret.
    if !claude.mention.is_empty() {
        let names = labels(&claude.attachments);
        for index in std::mem::take(&mut claude.mention) {
            if let Some(name) = names.get(index) {
                mentions::insert(ui.ctx(), input_id(), &mut claude.input, name);
            }
        }
        ui.memory_mut(|memory| memory.request_focus(input_id()));
    }
    let typing = ui.memory(|memory| memory.has_focus(input_id()));
    // Ctrl+V: an image on the clipboard is attached (text pastes as text).
    if typing
        && ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::Paste(text) if text.is_empty())
                    || matches!(event, egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.command)
            })
        })
    {
        intents.push(Intent::PasteImage);
    }
    // `@` at the start of a word: the files and folders to mention.
    if typing
        && ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::Text(text) if text == "@")))
        && (claude.input.is_empty() || claude.input.ends_with(char::is_whitespace))
    {
        ui.input_mut(|input| input.events.retain(|event| !matches!(event, egui::Event::Text(text) if text == "@")));
        intents.push(Intent::OpenPicker);
    }
    // While the picker's open it has the keys (Enter picks, not sends).
    let picking = claude.picker.open;
    // `/` lists Claude Code's commands and skills: Up and Down pick, Tab
    // completes, Enter runs one that takes nothing after it (else
    // completes it), Escape closes the list.
    let focused = ui.memory(|memory| memory.has_focus(input_id()));
    let dismissed_id = egui::Id::new("claude-commands-dismissed");
    let choice_id = egui::Id::new("claude-commands-choice");
    let dismissed = ui.data(|data| data.get_temp::<String>(dismissed_id)).is_some_and(|text| text == claude.input);
    let found: Vec<session::Command> = if focused && !dismissed && !picking {
        matching(&claude.commands, &claude.input).into_iter().cloned().collect()
    } else {
        Vec::new()
    };
    let mut choice = ui.data(|data| data.get_temp::<usize>(choice_id)).unwrap_or(0).min(found.len().saturating_sub(1));
    let mut moved = false;
    if !found.is_empty() {
        ui.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                choice = (choice + 1) % found.len();
                moved = true;
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                choice = (choice + found.len() - 1) % found.len();
                moved = true;
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
                intents.push(Intent::Complete(found[choice].name.clone()));
            } else if input.events.iter().any(|event| {
                matches!(event, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none())
            }) {
                input.events.retain(|event| !matches!(event, egui::Event::Key { key: egui::Key::Enter, pressed: true, .. }));
                intents.push(Intent::Complete(found[choice].name.clone()));
                if found[choice].hint.is_empty() {
                    intents.push(Intent::Send);
                }
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                ui.data_mut(|data| data.insert_temp(dismissed_id, claude.input.clone()));
            }
        });
    }
    ui.data_mut(|data| data.insert_temp(choice_id, choice));
    let frame = egui::Frame::NONE
        .stroke(egui::Stroke::new(1.0, visuals.widgets.inactive.bg_stroke.color))
        .corner_radius(context.metrics.rounding.max(8.0))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Enter sends; Shift+Enter is a new line.
            let enter = focused
                && !picking
                && bedtime_copilot::composer::take_plain_enter(ui);
            let busy = claude.busy;
            let side = context.metrics.font_size;
            // Stop and Send at the right; the text in the room left.
            let width = ui.available_width();
            ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::right_to_left(egui::Align::Min), |ui| {
                ui.set_max_width(width);
                if busy && context.frame(ui).icon_button_sized(BuiltinIcon::Stop, side).on_hover_text("Stop").clicked() {
                    intents.push(Intent::Stop);
                }
                let can_send = !claude.input.trim().is_empty() && !claude.missing;
                let send = ui.add_enabled_ui(can_send, |ui| {
                    context.frame(ui).icon_button_sized(BuiltinIcon::Play, side).on_hover_text("Send (Enter)")
                });
                if send.inner.clicked() {
                    intents.push(Intent::Send);
                }
                let room = ui.available_width().max(40.0);
                ui.allocate_ui_with_layout(egui::vec2(room, 0.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
                    // Mentions drawn as chips (as in Copilot Chat), removed whole.
                    let shown: Vec<mentions::Mention> = {
                        let names = labels(&claude.attachments);
                        claude
                            .attachments
                            .iter_mut()
                            .zip(names)
                            .map(|(attachment, name)| mentions::Mention::of(attachment, name, ui.ctx()))
                            .collect()
                    };
                    let names: Vec<&str> = shown.iter().map(|mention| mention.label.as_str()).collect();
                    if focused {
                        mentions::delete_whole(ui, input_id(), &mut claude.input, &names);
                    }
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let ink = ui.visuals().text_color();
                    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                        mentions::layout(ui, text.as_str(), &shown, font.clone(), ink, wrap)
                    };
                    let behind = ui.painter().add(egui::Shape::Noop);
                    let output = egui::TextEdit::multiline(&mut claude.input)
                        .id(input_id())
                        .hint_text("Ask Claude… (@ for files, paste images)")
                        .desired_rows(2)
                        .desired_width(room)
                        .frame(egui::Frame::NONE)
                        .layouter(&mut layouter)
                        .show(ui);
                    mentions::decorate(
                        ui,
                        context,
                        &output.galley,
                        output.galley_pos,
                        &claude.input,
                        &shown,
                        output.text_clip_rect,
                        behind,
                    );
                });
            });
            if enter && !claude.input.trim().is_empty() {
                intents.push(Intent::Send);
            }
            // In a row when there's room; one under another in a narrow
            // panel (a ComboBox doesn't wrap in a wrapping row).
            // (A row, not `with_layout`: a left-to-right layout centres
            // in all the height there is, and the box grew to fill it.)
            let narrow = ui.available_width() < 380.0;
            let pickers = |ui: &mut egui::Ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .add(egui::Button::new(egui::RichText::new("@ Add Context").small()).corner_radius(4.0))
                    .on_hover_text("Files and folders of this folder (or type @)")
                    .clicked()
                {
                    intents.push(Intent::OpenPicker);
                }
                let mode = MODES
                    .iter()
                    .find(|(key, ..)| *key == claude.mode)
                    .map(|(_, name, _)| *name)
                    .unwrap_or("Ask permissions");
                egui::ComboBox::from_id_salt("claude-mode")
                    .selected_text(egui::RichText::new(mode).small())
                    .show_ui(ui, |ui| {
                        for (key, name, about) in MODES {
                            if ui.selectable_label(claude.mode == *key, *name).on_hover_text(*about).clicked() {
                                intents.push(Intent::Mode((*key).to_owned()));
                            }
                        }
                    });
                if !claude.models.is_empty() {
                    let current = claude.model.clone().unwrap_or_else(|| "default".into());
                    let name = claude
                        .models
                        .iter()
                        .find(|model| model.value == current)
                        .map(|model| model.name.trim_end_matches(" (recommended)").to_owned())
                        .unwrap_or_else(|| current.clone());
                    egui::ComboBox::from_id_salt("claude-model")
                        .selected_text(egui::RichText::new(name).small())
                        .show_ui(ui, |ui| {
                            for model in &claude.models {
                                if ui
                                    .selectable_label(model.value == current, &model.name)
                                    .on_hover_text(&model.description)
                                    .clicked()
                                {
                                    let picked = (model.value != "default").then(|| model.value.clone());
                                    intents.push(Intent::Model(picked));
                                }
                            }
                        });
                }
                let efforts = claude.efforts();
                if !efforts.is_empty() {
                    let shown = claude.effort.clone().map(|effort| capitalized(&effort)).unwrap_or_else(|| "Default".into());
                    egui::ComboBox::from_id_salt("claude-effort")
                        .selected_text(egui::RichText::new(format!("Effort: {shown}")).small())
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(claude.effort.is_none(), "Default").clicked() {
                                intents.push(Intent::Effort(None));
                            }
                            for effort in &efforts {
                                if ui
                                    .selectable_label(claude.effort.as_deref() == Some(effort.as_str()), capitalized(effort))
                                    .clicked()
                                {
                                    intents.push(Intent::Effort(Some(effort.clone())));
                                }
                            }
                        });
                }
            };
            if narrow {
                ui.vertical(pickers);
            } else {
                ui.horizontal(pickers);
            }
        });
    if !found.is_empty() {
        command_list(ui, &found, choice, moved, frame.response.rect, intents);
    }
    let mut picked = Vec::new();
    bedtime_copilot::composer::draw_picker(ui, &mut claude.picker, frame.response.rect, &mut picked);
    for intent in picked {
        if let bedtime_copilot::composer::ComposerIntent::Add(path) = intent {
            intents.push(Intent::Dropped(vec![path]));
        }
    }
}

/// The `/` list, above the message box (`at`), as wide as it.
fn command_list(
    ui: &egui::Ui,
    found: &[session::Command],
    choice: usize,
    moved: bool,
    at: egui::Rect,
    intents: &mut Vec<Intent>,
) {
    let visuals = ui.visuals().clone();
    egui::Area::new(egui::Id::new("claude-commands"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(at.left_top() - egui::vec2(0.0, 4.0))
        .show(ui.ctx(), |ui| {
            // Opaque, whatever the theme's translucency: the conversation
            // mustn't show through the names.
            let [r, g, b, _] = ui.visuals().window_fill.to_srgba_unmultiplied();
            let frame = egui::Frame::popup(ui.style()).fill(egui::Color32::from_rgb(r, g, b));
            // As wide as the box, margins and border included.
            let inset = frame.total_margin().sum().x;
            frame.show(ui, |ui| {
                ui.set_width((at.width() - inset).max(40.0));
                // Up to 8 rows tall, whatever the area's size last frame
                // (a scroll area in a popup otherwise shrinks to a row).
                let row = ui.spacing().interact_size.y + 4.0 + ui.spacing().item_spacing.y;
                let tall = row * found.len().min(8) as f32;
                egui::ScrollArea::vertical().min_scrolled_height(tall).max_height(tall).show(ui, |ui| {
                    let small = egui::TextStyle::Body.resolve(ui.style()).size * 0.85;
                    for (index, command) in found.iter().enumerate() {
                        let width = ui.available_width();
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(width, ui.spacing().interact_size.y + 4.0),
                            egui::Sense::click(),
                        );
                        let name = format!("/{}", command.name);
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
                        // The picked one lit; another under the pointer, a shade.
                        if index == choice {
                            ui.painter().rect_filled(rect, 4.0, visuals.selection.bg_fill.gamma_multiply(0.6));
                        } else if response.hovered() {
                            ui.painter().rect_filled(rect, 4.0, visuals.widgets.hovered.weak_bg_fill);
                        }
                        if index == choice && moved {
                            response.scroll_to_me(None);
                        }
                        let mut job = egui::text::LayoutJob::default();
                        job.append(
                            &format!("/{}", command.name),
                            0.0,
                            egui::TextFormat {
                                font_id: egui::TextStyle::Body.resolve(ui.style()),
                                color: visuals.strong_text_color(),
                                ..Default::default()
                            },
                        );
                        let about = if command.hint.is_empty() {
                            command.description.clone()
                        } else {
                            format!("{}  {}", command.hint, command.description)
                        };
                        job.append(
                            &about,
                            10.0,
                            egui::TextFormat {
                                font_id: egui::FontId::proportional(small),
                                color: visuals.weak_text_color(),
                                ..Default::default()
                            },
                        );
                        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 16.0);
                        let galley = ui.painter().layout_job(job);
                        ui.painter().galley(
                            egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
                            galley,
                            visuals.text_color(),
                        );
                        if response.clicked() {
                            intents.push(Intent::Complete(command.name.clone()));
                        }
                    }
                });
            });
        });
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
