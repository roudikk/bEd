//! Copilot Chat: a panel with the conversation and a box to ask in, as
//! Zed's agent panel has it (`composer`). A question goes with the file
//! being edited and its selection (`textDocument`, with `selection`), so
//! "explain this" means the code selected, and with what's been added:
//! files and folders (`references`) and images (in the message). Ask
//! answers; Agent reads, edits and creates files itself, asking first
//! (`conversation/invokeClientToolConfirmation`, answered in the panel). The first question starts a conversation
//! (`conversation/create`); later ones continue it (`conversation/turn`).
//! The reply streams in as `$/progress` reports for the question's token,
//! and is drawn as Markdown; each code block has Insert at Caret (into the
//! editor last used) and Copy.
use crate::composer::{self, Attachment, ComposerIntent, ContextPicker};
use crate::{Asked, Copilot, CopilotState, documents, protocol};
use bedtime_code::{editor::EditorPanel, lsp::Encoding};
use bedtime_ui::{
    UiContext, egui,
    markdown::{MarkdownStyle, MarkdownView},
};
use bedtime_workbench::{
    BedtimeWorldExt as _, DocumentReference, Panel, PanelsAppExt as _, Root, ShowPanel,
};
use bevy::prelude::*;
use serde_json::Value;

/// The chat panel.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
pub struct CopilotChatPanel;

impl ShowPanel for CopilotChatPanel {
    const SHOW: &'static str = "copilot.chat";
    const SHOW_LABEL: &'static str = "Copilot Chat";
}

/// Opens the chat panel.
pub type OpenChat = bedtime_workbench::Show<CopilotChatPanel>;

/// The conversation (one, for the window; New Chat starts another).
#[derive(Resource, Default)]
pub struct Chat {
    /// The server's id for it, once it has one.
    pub conversation: Option<String>,
    pub turns: Vec<Turn>,
    pub input: String,
    /// The token of the reply streaming in.
    pending: Option<String>,
    next_token: u64,
    /// What `copilot/models` offers, default first; empty until it answers.
    pub models: Vec<protocol::ChatModel>,
    /// The model picked in the panel (`None`: the server's default).
    pub model: Option<String>,
    /// `copilot/models` was asked, this time Copilot's ready.
    models_asked: bool,
    /// The server has no `copilot/models` (an older one): chat without.
    models_failed: bool,
    /// Sent before the models were known: goes once they are.
    pub(crate) send_when_ready: bool,
    /// What the next message mentions (`@name` in `input`, `mentions`).
    pub attachments: Vec<Attachment>,
    /// Attachments just added, to mention at the caret (the composer does).
    pub mention: Vec<usize>,
    /// The file being edited doesn't go along.
    pub leave_out_current: bool,
    /// Agent mode, rather than Ask.
    pub agent: bool,
    /// How hard the model thinks (`None`: its default).
    pub effort: Option<String>,
    /// The request a reply's coming for: Stop cancels it.
    request: Option<u64>,
    /// Tool uses Copilot's asked to go ahead with, in Agent mode.
    pub(crate) confirmations: Vec<Confirmation>,
    pub(crate) picker: ContextPicker,
}

/// Copilot asks before using a tool (editing a file, say): Allow or Deny.
pub(crate) struct Confirmation {
    pub(crate) id: Value,
    pub(crate) title: String,
    pub(crate) message: String,
}

impl Chat {
    /// The model a question goes to: the one picked, if it's still offered,
    /// else the server's default.
    pub fn model(&self) -> Option<&str> {
        self.model
            .as_deref()
            .filter(|id| self.models.iter().any(|model| model.id == *id))
            .or_else(|| self.models.first().map(|model| model.id.as_str()))
    }

    /// The efforts the model being used can be told.
    pub fn efforts(&self) -> Vec<String> {
        let model = self.model();
        self.models
            .iter()
            .find(|candidate| Some(candidate.id.as_str()) == model)
            .map(|model| model.efforts.clone())
            .unwrap_or_default()
    }
}

/// A question and its reply.
#[derive(Clone, Default)]
pub struct Turn {
    pub question: String,
    pub reply: String,
    pub error: Option<String>,
    pub done: bool,
    /// The file it was asked about, to show.
    pub about: Option<String>,
    /// The name of the model it went to, to show.
    pub model: Option<String>,
    /// What it mentions, to draw as chips in `question`.
    pub mentions: Vec<crate::mentions::Mention>,
    /// The tools Copilot used for it (Agent mode).
    pub steps: Vec<protocol::ToolStep>,
    /// What the model thought, where it says.
    pub thinking: String,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Chat>()
        .add_panel::<CopilotChatPanel>()
        .add_systems(Update, ask_for_models);
}

/// Once Copilot's ready, ask which models chat can use (again after
/// signing in anew).
fn ask_for_models(mut copilot: ResMut<Copilot>, mut chat: ResMut<Chat>) {
    if !copilot.ready() {
        chat.models_asked = false;
        return;
    }
    if !chat.models_asked {
        chat.models_asked = true;
        copilot.request("copilot/models", serde_json::json!({}), Asked::Models);
        // Agent mode's file editing is bEd's to do.
        copilot.request("conversation/registerTools", crate::tools::definitions(), Asked::Accepted);
    }
}

/// `copilot/models`' answer. A server without it chats without a model.
pub(crate) fn models(world: &mut World, result: Result<Value, crate::rpc::RpcError>) {
    let mut chat = world.resource_mut::<Chat>();
    match result {
        Ok(value) => chat.models = protocol::chat_models(&value),
        Err(_) => chat.models_failed = true,
    }
}

/// Ask `question`, about the editor last used and its selection, with
/// what's been added.
pub fn ask(world: &mut World, question: String) -> Result<(), String> {
    let question = question.trim().to_owned();
    if question.is_empty() {
        return Ok(());
    }
    if !world.resource::<Copilot>().ready() {
        return Err("Copilot isn't signed in".into());
    }
    // A question needs a model: wait for the list (a second or two after
    // Copilot starts), unless the server has none to give.
    {
        let chat = world.resource::<Chat>();
        if chat.models.is_empty() && !chat.models_failed {
            return Err("Copilot's still listing its models: send again in a moment".into());
        }
    }
    let leave_out = world.resource::<Chat>().leave_out_current;
    let (document, about) = if leave_out {
        (None, None)
    } else {
        context(world).unzip()
    };
    let root = world
        .get_resource::<Root>()
        .and_then(|root| bedtime_code::lsp::FileUri::from_path(&root.0).ok())
        .map(|uri| uri.as_str().to_owned());
    let root_path = world.get_resource::<Root>().map(|root| root.0.clone());
    let mut chat = world.resource_mut::<Chat>();
    // Files as their paths where they're mentioned, images in place.
    let (message, used) = crate::mentions::message(&question, &chat.attachments, root_path.as_deref());
    let images = used
        .iter()
        .any(|&index| matches!(chat.attachments.get(index), Some(Attachment::Image(_))));
    if images {
        let model = chat.model().map(str::to_owned);
        if let Some(model) = chat.models.iter().find(|m| Some(&m.id) == model.as_ref())
            && !model.vision
        {
            return Err(format!("{} doesn't read images: pick a model marked (images)", model.name));
        }
    }
    let references: Vec<Value> = used
        .iter()
        .filter_map(|&index| chat.attachments.get(index))
        .filter_map(|attachment| match attachment {
            Attachment::File(path) => bedtime_code::lsp::FileUri::from_path(path)
                .ok()
                .map(|uri| protocol::file_reference(uri.as_str())),
            Attachment::Folder(path) => bedtime_code::lsp::FileUri::from_path(path)
                .ok()
                .map(|uri| protocol::directory_reference(uri.as_str())),
            Attachment::Image(_) => None,
        })
        .collect();
    // What it mentions, to show in the conversation as in the composer.
    let labels = composer::labels(&chat.attachments);
    let mentions: Vec<crate::mentions::Mention> = used
        .iter()
        .map(|&index| {
            let label = labels[index].clone();
            let attachment = &chat.attachments[index];
            crate::mentions::Mention {
                label,
                kind: match attachment {
                    Attachment::File(_) => crate::mentions::MentionKind::File,
                    Attachment::Folder(_) => crate::mentions::MentionKind::Folder,
                    Attachment::Image(_) => crate::mentions::MentionKind::Image,
                },
                detail: match attachment {
                    Attachment::File(path) | Attachment::Folder(path) => path.display().to_string(),
                    Attachment::Image(image) => image.source.clone(),
                },
                texture: match attachment {
                    Attachment::Image(image) => image.texture.clone(),
                    _ => None,
                },
            }
        })
        .collect();
    chat.next_token += 1;
    let token = format!("bed-chat-{}", chat.next_token);
    let model = chat.model().map(str::to_owned);
    let effort = chat
        .effort
        .clone()
        .filter(|effort| chat.efforts().contains(effort));
    let request = protocol::ChatRequest {
        token: &token,
        message,
        document,
        root: root.as_deref(),
        model: model.as_deref(),
        effort: effort.as_deref(),
        references,
        agent: chat.agent,
    };
    let params = match &chat.conversation {
        Some(id) => protocol::conversation_turn(id, &request),
        None => protocol::conversation_create(&request),
    };
    let method = if chat.conversation.is_some() {
        "conversation/turn"
    } else {
        "conversation/create"
    };
    chat.pending = Some(token.clone());
    chat.attachments.clear();
    let model_name = model.as_ref().and_then(|id| {
        chat.models
            .iter()
            .find(|candidate| candidate.id == *id)
            .map(|candidate| candidate.name.clone())
    });
    chat.turns.push(Turn {
        question,
        about,
        model: model_name,
        mentions,
        ..default()
    });
    let id = world
        .resource_mut::<Copilot>()
        .request(method, params, Asked::Chat { token });
    world.resource_mut::<Chat>().request = id;
    Ok(())
}

/// Stop the reply coming: the request's cancelled, and the turn ends.
fn stop(world: &mut World) {
    let id = world.resource_mut::<Chat>().request.take();
    if let Some(id) = id {
        world
            .resource_mut::<Copilot>()
            .notify("$/cancelRequest", serde_json::json!({ "id": id }));
    }
    let mut chat = world.resource_mut::<Chat>();
    chat.pending = None;
    let confirmations = std::mem::take(&mut chat.confirmations);
    if let Some(turn) = chat.turns.last_mut()
        && !turn.done
    {
        turn.done = true;
        turn.error = Some("Stopped".into());
    }
    for confirmation in confirmations {
        answer_confirmation(world, confirmation.id, false);
    }
}

/// Copilot asks to use a tool (Agent mode): shown in the panel until
/// Allowed or Denied.
pub(crate) fn confirm(world: &mut World, id: Value, params: &Value) {
    let text = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let title = text("title");
    let confirmation = Confirmation {
        id,
        title: if title.is_empty() { text("name") } else { title },
        // A command: the command itself, to Allow or not.
        message: params
            .get("input")
            .and_then(crate::commands::described)
            .unwrap_or_else(|| text("message")),
    };
    world.resource_mut::<Chat>().confirmations.push(confirmation);
}

fn answer_confirmation(world: &mut World, id: Value, allow: bool) {
    // Answered as the server reads its own requests: `[result, error]`.
    let result = serde_json::json!([{ "result": if allow { "accept" } else { "dismiss" } }, null]);
    if let Some(connection) = &mut world.resource_mut::<Copilot>().connection {
        connection.respond(id, result);
    }
}

/// The editor last used: its document for the server, with the selection,
/// and the file's name.
fn context(world: &World) -> Option<(Value, String)> {
    let copilot = world.resource::<Copilot>();
    let panel = copilot.last_editor?;
    let document = world.get::<DocumentReference>(panel)?.document().entity();
    let synced = copilot.documents.get(&document)?;
    let (text, _) = documents::text(world, document)?;
    let selection = world.get::<EditorPanel>(panel)?.view.selection().range();
    let range = (!selection.is_empty())
        .then(|| {
            Some(bedtime_code::lsp::ProtocolRange {
                start: Encoding::Utf16.position(&text, selection.start).ok()?,
                end: Encoding::Utf16.position(&text, selection.end).ok()?,
            })
        })
        .flatten();
    let name = synced.uri.rsplit('/').next().unwrap_or_default().to_owned();
    let about = if range.is_some() {
        format!("{name} (selection)")
    } else {
        name
    };
    Some((protocol::chat_document(&synced.uri, synced.version, range), about))
}

/// A `$/progress` report: more of a reply, or its end.
pub(crate) fn progress(world: &mut World, params: &Value) {
    let token = params.get("token").map(|token| match token {
        Value::String(token) => token.clone(),
        other => other.to_string(),
    });
    let mut chat = world.resource_mut::<Chat>();
    if token.is_none() || token != chat.pending {
        return;
    }
    let Some(value) = params.get("value") else {
        return;
    };
    if let Some(turn) = chat.turns.last_mut() {
        for step in protocol::tool_steps(value) {
            match turn.steps.iter_mut().find(|known| known.id == step.id) {
                Some(known) => *known = step,
                None => turn.steps.push(step),
            }
        }
        turn.thinking.push_str(&protocol::thinking(value));
    }
    match protocol::chat_progress(value) {
        protocol::ChatProgress::Reply(more) => {
            if let Some(turn) = chat.turns.last_mut() {
                turn.reply.push_str(&more);
            }
        }
        protocol::ChatProgress::End { error } => {
            chat.pending = None;
            chat.request = None;
            if let Some(turn) = chat.turns.last_mut() {
                turn.done = true;
                turn.error = error;
            }
        }
        protocol::ChatProgress::Begin {
            conversation: Some(id),
        } => chat.conversation = Some(id),
        _ => {}
    }
}

/// The answer to `conversation/create` or `/turn`: the conversation's id,
/// or why it failed.
pub(crate) fn answered(world: &mut World, token: &str, result: Result<Value, crate::rpc::RpcError>) {
    let mut chat = world.resource_mut::<Chat>();
    match result {
        Ok(value) => {
            if let Some(id) = value.get("conversationId").and_then(Value::as_str) {
                chat.conversation = Some(id.to_owned());
            }
        }
        Err(error) => {
            if chat.pending.as_deref() == Some(token) {
                chat.pending = None;
                chat.request = None;
            }
            if let Some(turn) = chat.turns.last_mut() {
                turn.done = true;
                turn.error = Some(if error.code == -32601 {
                    "This Copilot server has no chat".into()
                } else {
                    error.message
                });
            }
        }
    }
}

/// A reply in pieces: prose, and code blocks (the last may still be
/// streaming in, without its closing fence).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Code { language: String, code: String },
}

pub fn pieces(reply: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut code: Option<(String, String)> = None;
    for line in reply.split_inclusive('\n') {
        let fence = line.trim_start().starts_with("```");
        match &mut code {
            None if fence => {
                if !text.trim().is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                text.clear();
                let language = line.trim().trim_start_matches('`').trim().to_owned();
                code = Some((language, String::new()));
            }
            None => text.push_str(line),
            Some(_) if fence => {
                let (language, body) = code.take().unwrap();
                pieces.push(Piece::Code {
                    language,
                    code: body.strip_suffix('\n').unwrap_or(&body).to_owned(),
                });
            }
            Some((_, body)) => body.push_str(line),
        }
    }
    if let Some((language, body)) = code {
        pieces.push(Piece::Code {
            language,
            code: body.strip_suffix('\n').unwrap_or(&body).to_owned(),
        });
    } else if !text.trim().is_empty() {
        pieces.push(Piece::Text(text));
    }
    pieces
}

/// Put `code` in at the caret of the editor last used, and go there.
fn insert_at_caret(world: &mut World, code: &str) -> Result<(), String> {
    let panel = world
        .resource::<Copilot>()
        .last_editor
        .filter(|&panel| world.get::<EditorPanel>(panel).is_some())
        .ok_or("No editor to insert into")?;
    world
        .get_mut::<EditorPanel>(panel)
        .unwrap()
        .view
        .queue_event(egui::Event::Paste(code.to_owned()));
    let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
    Ok(())
}

/// What the panel's controls asked for.
enum Intent {
    Composer(ComposerIntent),
    NewChat,
    SignIn,
    Insert(String),
    Confirm(usize, bool),
    Dropped(Vec<std::path::PathBuf>),
}

impl Panel for CopilotChatPanel {
    const LABEL: &'static str = "Copilot Chat";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _panel: Entity) {
        let state = world.resource::<Copilot>().state.clone();
        let current = crate::chat::context(world).map(|(_, about)| about);
        let mut intents = Vec::new();
        let panel_rect = ui.max_rect();
        let dropped = composer::take_drops(ui, panel_rect);
        {
            let chat = world.resource::<Chat>();
            if chat.send_when_ready && (!chat.models.is_empty() || chat.models_failed) {
                world.resource_mut::<Chat>().send_when_ready = false;
                intents.push(Intent::Composer(ComposerIntent::Send));
            }
        }
        if !dropped.is_empty() {
            intents.push(Intent::Dropped(dropped));
        }
        let margin = context.metrics.spacing[0] * 2.0;
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            let mut chat = world.resource_mut::<Chat>();
            // The composer's height as it was last drawn: it grows with
            // what's attached and typed, and the transcript takes the rest.
            let composer_id = egui::Id::new("copilot-chat-composer-height");
            let input_height = ui
                .ctx()
                .data(|data| data.get_temp::<f32>(composer_id))
                .unwrap_or(context.metrics.font_size * 9.0);
            let transcript_height = (ui.available_height() - input_height - 40.0).max(60.0);
            let width = ui.available_width();
            ui.set_max_width(width);
            // New Chat, at the top right.
            ui.horizontal(|ui| {
                ui.weak(if chat.agent { "Agent" } else { "Ask" });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if context
                        .frame(ui)
                        .icon_button_sized(bedtime_ui::BuiltinIcon::Plus, 14.0)
                        .on_hover_text("New Chat")
                        .clicked()
                    {
                        intents.push(Intent::NewChat);
                    }
                });
            });
            egui::ScrollArea::vertical()
                .id_salt("copilot-chat-transcript")
                .max_height(transcript_height)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_max_width(width);
                    if chat.turns.is_empty() {
                        ui.weak("Ask Copilot about your code. Questions go with the file you're editing and what's selected in it; add files, folders and images with @, a drop or Ctrl+V.");
                    }
                    for (index, turn) in chat.turns.iter().enumerate() {
                        ui.push_id(index, |ui| draw_turn(ui, context, turn, &mut intents));
                        ui.add_space(context.metrics.spacing[1] * 4.0);
                    }
                    for (index, confirmation) in chat.confirmations.iter().enumerate() {
                        ui.push_id(("confirm", index), |ui| {
                            draw_confirmation(ui, context, confirmation, index, &mut intents)
                        });
                    }
                });
            ui.add_space(6.0);
            match &state {
                CopilotState::Ready { .. } => {
                    let busy = chat.pending.is_some() || chat.send_when_ready;
                    let mut composer_intents = Vec::new();
                    let before = ui.cursor().min;
                    composer::draw(ui, context, &mut chat, current.as_deref(), busy, &mut composer_intents);
                    let box_rect = egui::Rect::from_min_max(before, egui::pos2(before.x + width, ui.cursor().min.y));
                    ui.ctx().data_mut(|data| data.insert_temp(composer_id, box_rect.height()));
                    let mut picker = std::mem::take(&mut chat.picker);
                    composer::draw_picker(ui, &mut picker, box_rect, &mut composer_intents);
                    chat.picker = picker;
                    intents.extend(composer_intents.into_iter().map(Intent::Composer));
                }
                CopilotState::NotSignedIn | CopilotState::NotAuthorized { .. } => {
                    ui.label("Sign in to GitHub to chat with Copilot.");
                    if ui.button("Sign In…").clicked() {
                        intents.push(Intent::SignIn);
                    }
                }
                other => {
                    ui.weak(format!("Copilot: {}", other.label()));
                }
            }
        });
        for intent in intents {
            let result = match intent {
                Intent::Composer(ComposerIntent::Send) => {
                    let busy = world.resource::<Chat>().pending.is_some();
                    let chat = world.resource::<Chat>();
                    let listing = chat.models.is_empty() && !chat.models_failed;
                    if listing {
                        // No model yet (Copilot's starting): it goes as soon
                        // as the list comes.
                        world.resource_mut::<Chat>().send_when_ready = true;
                        Ok(())
                    } else if busy {
                        Ok(())
                    } else {
                        let question = std::mem::take(&mut world.resource_mut::<Chat>().input);
                        let asked = ask(world, question.clone());
                        if asked.is_err() {
                            world.resource_mut::<Chat>().input = question;
                        }
                        asked
                    }
                }
                Intent::Composer(ComposerIntent::Stop) => {
                    stop(world);
                    Ok(())
                }
                Intent::Composer(ComposerIntent::PasteImage) => paste_image(world),
                Intent::Composer(ComposerIntent::OpenPicker) => {
                    open_picker(world);
                    Ok(())
                }
                Intent::Composer(ComposerIntent::Add(path)) => add(world, &[path]),
                Intent::Dropped(paths) => add(world, &paths),
                Intent::Composer(ComposerIntent::Remove(index)) => {
                    let mut chat = world.resource_mut::<Chat>();
                    if index < chat.attachments.len() {
                        chat.attachments.remove(index);
                    }
                    Ok(())
                }
                Intent::Confirm(index, allow) => {
                    let mut chat = world.resource_mut::<Chat>();
                    if index < chat.confirmations.len() {
                        let confirmation = chat.confirmations.remove(index);
                        answer_confirmation(world, confirmation.id, allow);
                    }
                    Ok(())
                }
                Intent::NewChat => {
                    stop(world);
                    let mut chat = world.resource_mut::<Chat>();
                    chat.conversation = None;
                    chat.turns.clear();
                    chat.pending = None;
                    Ok(())
                }
                Intent::SignIn => crate::signin::begin(world),
                Intent::Insert(code) => insert_at_caret(world, &code),
            };
            if let Err(error) = result {
                world
                    .bedtime_mut()
                    .notify(bedtime_workbench::Notification::warning(error));
            }
        }
        // The project's files for Add Context, once found.
        let mut chat = world.resource_mut::<Chat>();
        if let Some(found) = chat.picker.finding.as_ref().and_then(|task| task.try_recv().ok()) {
            chat.picker.finding = None;
            chat.picker.files = Some(found);
        }
    }
}

/// Paths added (dropped, or picked): images attached, others as context.
fn add(world: &mut World, paths: &[std::path::PathBuf]) -> Result<(), String> {
    let mut chat = world.resource_mut::<Chat>();
    let problems = composer::add_paths(&mut chat, paths);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("Couldn't add {}", problems.join("; ")))
    }
}

/// Ctrl+V: the clipboard's image, attached (nothing when it holds none).
fn paste_image(world: &mut World) -> Result<(), String> {
    let image = world
        .get_resource_mut::<bedtime_workbench::Clipboard>()
        .map(|mut clipboard| clipboard.read_image_if_present())
        .transpose()
        .map_err(|error| error.to_string())?
        .flatten();
    let Some(image) = image else {
        return Ok(());
    };
    let mut chat = world.resource_mut::<Chat>();
    let name = composer::next_image_name(&chat);
    let attachment = composer::ImageAttachment::from_rgba(name, image.width, image.height, image.rgba)?;
    chat.attachments.push(Attachment::Image(attachment));
    // Mentioned at the caret.
    let index = chat.attachments.len() - 1;
    chat.mention.push(index);
    Ok(())
}

/// Open Add Context; the project's files are found the first time.
fn open_picker(world: &mut World) {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let needs_files = {
        let chat = world.resource::<Chat>();
        chat.picker.files.is_none() && chat.picker.finding.is_none()
    };
    if needs_files && let Some(root) = root.clone() {
        let walked = root.clone();
        let task = world
            .resource_mut::<bedtime_workbench::ManagedWork>()
            .spawn_task(None, "Find the project's files", move |_| composer::project_entries(&walked));
        if let Ok(task) = task {
            world.resource_mut::<Chat>().picker.finding = Some(task);
        }
    }
    let mut chat = world.resource_mut::<Chat>();
    chat.picker.open = true;
    chat.picker.query.clear();
    chat.picker.selected = 0;
    chat.picker.root = root;
}

/// Copilot asking to use a tool: what and why, Allow or Deny.
fn draw_confirmation(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    confirmation: &Confirmation,
    index: usize,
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
            ui.strong(&confirmation.title);
            if !confirmation.message.is_empty() {
                MarkdownView::new(&confirmation.message)
                    .style(MarkdownStyle::Compact)
                    .show(ui, context);
            }
            ui.horizontal(|ui| {
                if ui.button("Allow").clicked() {
                    intents.push(Intent::Confirm(index, true));
                }
                if ui.button("Deny").clicked() {
                    intents.push(Intent::Confirm(index, false));
                }
            });
        });
    ui.add_space(8.0);
}

/// A turn as two bubbles: your question on the right, tinted with the
/// accent; Copilot's answer below it in a card across the panel. Space
/// between turns keeps one exchange apart from the next.
fn draw_turn(ui: &mut egui::Ui, context: &UiContext<'_>, turn: &Turn, intents: &mut Vec<Intent>) {
    let accent = ui.visuals().selection.stroke.color;
    let rounding = context.metrics.rounding.max(6.0);
    let pad = egui::Margin::symmetric(
        (context.metrics.font_size * 0.9) as i8,
        (context.metrics.font_size * 0.6) as i8,
    );
    let width = ui.available_width();
    // Your question, as wide as its text (up to most of the panel). Sized
    // up front: in a right-to-left row a frame's content grows from the
    // right edge, so a child laid out from the left would stretch it.
    let header = match &turn.about {
        Some(about) => format!("You · {about}"),
        None => "You".to_owned(),
    };
    let most = (width * 0.85 - pad.sum().x).max(40.0);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let ink = ui.visuals().text_color();
    let inner = ui.fonts_mut(|fonts| {
        let question = fonts.layout(turn.question.clone(), font.clone(), ink, most).size().x;
        let header = fonts.layout_no_wrap(header.clone(), font.clone(), ink).size().x;
        question.max(header)
    });
    let inner = (inner.ceil() + 1.0).min(most);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        egui::Frame::NONE
            .fill(accent.gamma_multiply(0.22))
            .stroke(egui::Stroke::new(1.0, accent.gamma_multiply(0.55)))
            .corner_radius(rounding)
            .inner_margin(pad)
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(inner, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(inner);
                        ui.horizontal(|ui| {
                            ui.strong("You");
                            if let Some(about) = &turn.about {
                                ui.weak(format!("· {about}"));
                            }
                        });
                        // The question, its mentions as chips (an image
                        // shown on hover), as written.
                        let galley = crate::mentions::layout(
                            ui,
                            &turn.question,
                            &turn.mentions,
                            font.clone(),
                            ink,
                            inner,
                        );
                        let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
                        let behind = ui.painter().add(egui::Shape::Noop);
                        ui.painter().galley(rect.min, galley.clone(), ink);
                        let clip = ui.clip_rect();
                        crate::mentions::decorate(
                            ui,
                            context,
                            &galley,
                            rect.min,
                            &turn.question,
                            &turn.mentions,
                            clip,
                            behind,
                        );
                    },
                );
            });
    });
    ui.add_space(context.metrics.spacing[1] * 1.5);
    // Copilot's answer.
    let card = ui.visuals().extreme_bg_color.gamma_multiply(0.85);
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    egui::Frame::NONE
        .fill(card)
        .stroke(border)
        .corner_radius(rounding)
        .inner_margin(pad)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.strong("Copilot");
                if let Some(model) = &turn.model {
                    ui.weak(format!("· {model}"));
                }
            });
            ui.add_space(context.metrics.spacing[1] * 0.5);
            // What it thought, folded away.
            if !turn.thinking.trim().is_empty() {
                egui::CollapsingHeader::new(egui::RichText::new("Thinking").weak())
                    .id_salt("thinking")
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(turn.thinking.trim()).weak()).wrap());
                    });
            }
            // The tools it used, each with how it went.
            for (index, step) in turn.steps.iter().enumerate() {
                ui.push_id(("step", index), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        match step.status.as_str() {
                            "running" | "pending" => {
                                ui.add(egui::Spinner::new().size(ui.text_style_height(&egui::TextStyle::Body) * 0.8));
                            }
                            "completed" | "success" => {
                                ui.colored_label(egui::Color32::from_rgb(0x4c, 0xaf, 0x50), "✓");
                            }
                            _ => {
                                ui.colored_label(ui.visuals().error_fg_color, "✗");
                            }
                        }
                        MarkdownView::new(&step.message).style(MarkdownStyle::Compact).show(ui, context);
                    });
                });
            }
            for (index, piece) in pieces(&turn.reply).into_iter().enumerate() {
                ui.push_id(index, |ui| match piece {
                    Piece::Text(text) => {
                        MarkdownView::new(&text).style(MarkdownStyle::Compact).show(ui, context);
                    }
                    Piece::Code { language, code } => {
                        let fenced = format!("```{language}
{code}
```
");
                        MarkdownView::new(&fenced).style(MarkdownStyle::Compact).show(ui, context);
                        ui.horizontal_wrapped(|ui| {
                            if ui.small_button("Insert at Caret").clicked() {
                                intents.push(Intent::Insert(code.clone()));
                            }
                            if ui.small_button("Copy").clicked() {
                                ui.ctx().copy_text(code.clone());
                            }
                        });
                    }
                });
            }
            if !turn.done && turn.reply.is_empty() && turn.steps.iter().all(|s| s.status != "running") {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(ui.text_style_height(&egui::TextStyle::Body) * 0.8));
                    ui.weak("Thinking…");
                });
            }
            if let Some(error) = &turn.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_split_into_prose_and_code_blocks() {
        let reply = "Here:\n```rust\nfn a() {}\n```\nThat's it.\n";
        assert_eq!(
            pieces(reply),
            [
                Piece::Text("Here:\n".into()),
                Piece::Code {
                    language: "rust".into(),
                    code: "fn a() {}".into()
                },
                Piece::Text("That's it.\n".into()),
            ]
        );
        // Still streaming: the open block is code so far.
        assert_eq!(
            pieces("```py\nprint(1)\n"),
            [Piece::Code {
                language: "py".into(),
                code: "print(1)".into()
            }]
        );
        assert!(pieces("").is_empty());
    }

    #[test]
    fn questions_go_to_the_picked_model_or_the_default() {
        let models = protocol::chat_models(&serde_json::json!([
            {"id": "a", "modelName": "A", "scopes": ["chat-panel"], "modelPolicy": {"state": "enabled"}},
            {"id": "off", "modelName": "Off", "scopes": ["chat-panel"], "modelPolicy": {"state": "unconfigured"}},
            {"id": "inline", "modelName": "Inline", "scopes": ["completion"]},
            {"id": "d", "modelName": "D", "scopes": ["chat-panel"], "isChatDefault": true},
        ]));
        let ids: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["d", "a"]);
        let mut chat = Chat { models, ..default() };
        assert_eq!(chat.model(), Some("d"));
        chat.model = Some("a".into());
        assert_eq!(chat.model(), Some("a"));
        chat.model = Some("gone".into());
        assert_eq!(chat.model(), Some("d"));
        let params = protocol::conversation_create(&protocol::ChatRequest {
            token: "t",
            message: protocol::chat_message("hi", &[]),
            model: chat.model(),
            ..Default::default()
        });
        assert_eq!(params["modelInfo"]["id"], "d");
    }

    #[test]
    fn progress_streams_into_the_last_turn() {
        let mut world = World::new();
        world.init_resource::<Chat>();
        {
            let mut chat = world.resource_mut::<Chat>();
            chat.pending = Some("t1".into());
            chat.turns.push(Turn::default());
        }
        let report = |value: Value| serde_json::json!({"token": "t1", "value": value});
        progress(&mut world, &report(serde_json::json!({"kind": "begin", "conversationId": "c1"})));
        progress(&mut world, &report(serde_json::json!({"kind": "report", "reply": "Hel"})));
        progress(&mut world, &report(serde_json::json!({"kind": "report", "reply": "lo"})));
        progress(&mut world, &serde_json::json!({"token": "other", "value": {"kind": "report", "reply": "x"}}));
        progress(&mut world, &report(serde_json::json!({"kind": "end"})));
        let chat = world.resource::<Chat>();
        assert_eq!(chat.conversation.as_deref(), Some("c1"));
        assert_eq!(chat.turns[0].reply, "Hello");
        assert!(chat.turns[0].done);
        assert!(chat.pending.is_none());
    }
}
