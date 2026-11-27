//! Copilot Chat: a panel with the conversation and a box to ask in, as
//! IntelliJ's tool window has it. A question goes with the file being
//! edited and its selection (`textDocument`, with `selection`), so "explain
//! this" means the code selected. The first question starts a conversation
//! (`conversation/create`); later ones continue it (`conversation/turn`).
//! The reply streams in as `$/progress` reports for the question's token,
//! and is drawn as Markdown; each code block has Insert at Caret (into the
//! editor last used) and Copy.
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
}

/// A question and its reply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub question: String,
    pub reply: String,
    pub error: Option<String>,
    pub done: bool,
    /// The file it was asked about, to show.
    pub about: Option<String>,
    /// The name of the model it went to, to show.
    pub model: Option<String>,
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
    }
}

/// `copilot/models`' answer. A server without it chats without a model.
pub(crate) fn models(world: &mut World, result: Result<Value, crate::rpc::RpcError>) {
    if let Ok(value) = result {
        world.resource_mut::<Chat>().models = protocol::chat_models(&value);
    }
}

/// Ask `question`, about the editor last used and its selection.
pub fn ask(world: &mut World, question: String) -> Result<(), String> {
    let question = question.trim().to_owned();
    if question.is_empty() {
        return Ok(());
    }
    if !world.resource::<Copilot>().ready() {
        return Err("Copilot isn't signed in".into());
    }
    let (document, about) = context(world).unzip();
    let root = world
        .get_resource::<Root>()
        .and_then(|root| bedtime_code::lsp::FileUri::from_path(&root.0).ok())
        .map(|uri| uri.as_str().to_owned());
    let mut chat = world.resource_mut::<Chat>();
    chat.next_token += 1;
    let token = format!("bed-chat-{}", chat.next_token);
    let model = chat.model().map(str::to_owned);
    let params = match &chat.conversation {
        Some(id) => protocol::conversation_turn(
            id,
            &token,
            &question,
            document,
            root.as_deref(),
            model.as_deref(),
        ),
        None => protocol::conversation_create(
            &token,
            &question,
            document,
            root.as_deref(),
            model.as_deref(),
        ),
    };
    let method = if chat.conversation.is_some() {
        "conversation/turn"
    } else {
        "conversation/create"
    };
    chat.pending = Some(token.clone());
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
        ..default()
    });
    world
        .resource_mut::<Copilot>()
        .request(method, params, Asked::Chat { token });
    Ok(())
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
    match protocol::chat_progress(value) {
        protocol::ChatProgress::Reply(more) => {
            if let Some(turn) = chat.turns.last_mut() {
                turn.reply.push_str(&more);
            }
        }
        protocol::ChatProgress::End { error } => {
            chat.pending = None;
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
    Send,
    NewChat,
    SignIn,
    Insert(String),
}

impl Panel for CopilotChatPanel {
    const LABEL: &'static str = "Copilot Chat";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _panel: Entity) {
        let state = world.resource::<Copilot>().state.clone();
        let mut intents = Vec::new();
        let margin = context.metrics.spacing[0] * 2.0;
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            let mut chat = world.resource_mut::<Chat>();
            let input_height = context.metrics.font_size * 6.0;
            let transcript_height = (ui.available_height() - input_height).max(60.0);
            let width = ui.available_width();
            ui.set_max_width(width);
            egui::ScrollArea::vertical()
                .id_salt("copilot-chat-transcript")
                .max_height(transcript_height)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_max_width(width);
                    if chat.turns.is_empty() {
                        ui.weak("Ask Copilot about your code. Questions go with the file you're editing and what's selected in it.");
                    }
                    for (index, turn) in chat.turns.iter().enumerate() {
                        ui.push_id(index, |ui| draw_turn(ui, context, turn, &mut intents));
                        ui.add_space(context.metrics.spacing[1] * 4.0);
                    }
                });
            ui.separator();
            match &state {
                CopilotState::Ready { .. } => {
                    let id = ui.make_persistent_id("copilot-chat-input");
                    // Enter sends; Shift+Enter is a new line.
                    if ui.memory(|memory| memory.has_focus(id))
                        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                    {
                        intents.push(Intent::Send);
                    }
                    let busy = chat.pending.is_some();
                    ui.add(
                        egui::TextEdit::multiline(&mut chat.input)
                            .id(id)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .hint_text("Ask Copilot (Enter to send)"),
                    );
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Send")).clicked() {
                            intents.push(Intent::Send);
                        }
                        if ui.button("New Chat").clicked() {
                            intents.push(Intent::NewChat);
                        }
                        // The model, as IntelliJ's picker by the box.
                        if !chat.models.is_empty() {
                            let current = chat.model().map(str::to_owned);
                            let label = chat
                                .models
                                .iter()
                                .find(|model| Some(&model.id) == current.as_ref())
                                .map_or_else(String::new, |model| model.name.clone());
                            let mut picked = None;
                            egui::ComboBox::from_id_salt("copilot-chat-model")
                                .selected_text(label)
                                .show_ui(ui, |ui| {
                                    for model in &chat.models {
                                        let chosen = Some(&model.id) == current.as_ref();
                                        if ui.selectable_label(chosen, &model.name).clicked() {
                                            picked = Some(model.id.clone());
                                        }
                                    }
                                });
                            if picked.is_some() {
                                chat.model = picked;
                            }
                        }
                        if busy {
                            ui.spinner();
                        }
                    });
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
                Intent::Send => {
                    let busy = world.resource::<Chat>().pending.is_some();
                    if busy {
                        Ok(())
                    } else {
                        let question = std::mem::take(&mut world.resource_mut::<Chat>().input);
                        ask(world, question)
                    }
                }
                Intent::NewChat => {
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
    }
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
                        ui.add(egui::Label::new(&turn.question).wrap());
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
            if !turn.done && turn.reply.is_empty() {
                ui.horizontal(|ui| {
                    ui.spinner();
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
        let params = protocol::conversation_create("t", "hi", None, None, chat.model());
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
