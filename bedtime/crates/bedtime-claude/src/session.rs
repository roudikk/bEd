//! Conversations with Claude Code, as its app has them: several at once,
//! each its own `claude`, one shown. What they say, and what bEd asks of
//! them.
//!
//! [`Claude`] derefs to the conversation shown, so the panel reads "the
//! conversation" without minding which; what's Claude Code's whole (the
//! models, the account, the commands) is kept once.
use crate::cli::{Cli, Incoming, Launch};
use crate::transcript::Transcript;
use crate::{ClaudeSettings, Usage};
use bedtime_ui::UiWaker;
use bedtime_workbench::Root;
use bevy::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

/// A model Claude Code offers (`initialize`'s `models`).
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// What `--model` / `set_model` take (`default`, `opus`, `sonnet`).
    pub value: String,
    pub name: String,
    pub description: String,
    pub efforts: Vec<String>,
}

/// A slash command or skill (`initialize`'s `commands`).
#[derive(Clone, Debug, Default)]
pub struct Command {
    pub name: String,
    pub description: String,
    /// What it takes after its name (`[what to design]`).
    pub hint: String,
}

/// Claude asking before a tool runs (`can_use_tool`).
#[derive(Clone, Debug)]
pub struct Permission {
    pub request: String,
    pub tool: String,
    /// What it's called to show (`display_name`).
    pub shown: String,
    pub input: Value,
    pub description: Option<String>,
    /// Rules Claude Code suggests for Always Allow.
    pub suggestions: Vec<Value>,
    /// `AskUserQuestion`'s answers as they're picked: question → label.
    pub answers: HashMap<String, String>,
}

/// The account Claude Code is logged in with.
#[derive(Clone, Debug, Default)]
pub struct Account {
    pub email: String,
    pub organization: String,
    pub plan: String,
}

/// Remote Control for a conversation.
#[derive(Clone, Debug, Default)]
pub struct Remote {
    /// Claude Code says it can (logged in to claude.ai, allowed).
    pub available: bool,
    pub on: bool,
    /// Where to continue it (claude.ai).
    pub url: Option<String>,
    /// Asked for, not answered yet.
    pub asking: bool,
}

/// What bEd asked, by request id.
enum Asked {
    Initialize,
    RemoteControl(bool),
    LogIn,
    LoggedIn,
    /// The mode before, to go back to if it's refused.
    Mode(String),
    Other(&'static str),
}

/// One conversation: its `claude`, what's been said, and its own picks.
#[derive(Default)]
pub struct Session {
    cli: Option<Cli>,
    pub transcript: Transcript,
    /// Claude Code's id for it.
    pub session: Option<String>,
    /// Claude's working: the message sent hasn't had its `result`.
    pub busy: bool,
    pub permissions: Vec<Permission>,
    /// What's picked (`None`: Claude Code's default).
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: String,
    pub remote: Remote,
    /// Why it isn't running, when it isn't.
    pub error: Option<String>,
    asked: HashMap<String, Asked>,
    /// Typed in the box.
    pub input: String,
    /// What the box mentions (files, folders, images), as Copilot Chat's.
    pub attachments: Vec<bedtime_copilot::composer::Attachment>,
    /// Attachments just added, to mention at the caret (the box does).
    pub mention: Vec<usize>,
    /// A conversation to continue when it next starts.
    resume: Option<String>,
    pub title: Option<String>,
    /// It finished (or asked something) while another was shown.
    pub unread: bool,
    /// Stop was pressed: the turn's end (an error, to Claude Code) is an
    /// interruption, not a failure.
    interrupting: bool,
}

impl Session {
    pub fn running(&self) -> bool {
        self.cli.is_some()
    }

    /// What it's doing, for the list: waiting on you, working, or neither.
    pub fn state(&self) -> SessionState {
        if !self.permissions.is_empty() {
            SessionState::NeedsYou
        } else if self.busy {
            SessionState::Working
        } else if self.unread {
            SessionState::Unread
        } else {
            SessionState::Idle
        }
    }

    pub fn title(&self) -> String {
        self.title.clone().unwrap_or_else(|| "New session".into())
    }

    fn request(&mut self, request: Value, asked: Asked) -> bool {
        let Some(cli) = &mut self.cli else { return false };
        let id = cli.request(request);
        self.asked.insert(id, asked);
        true
    }

    /// Stop its `claude` (the conversation's saved; it can be continued).
    fn stop(&mut self) {
        self.cli = None;
        self.busy = false;
        self.permissions.clear();
        self.asked.clear();
        self.remote.on = false;
        self.remote.url = None;
        self.remote.asking = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionState {
    NeedsYou,
    Working,
    Unread,
    Idle,
}

/// The conversations, the one shown, and what's Claude Code's whole.
#[derive(Resource)]
pub struct Claude {
    pub sessions: Vec<Session>,
    pub active: usize,
    pub models: Vec<Model>,
    pub commands: Vec<Command>,
    pub account: Option<Account>,
    /// Claude Code isn't logged in: Log In is offered.
    pub logged_out: bool,
    /// The program wasn't found.
    pub missing: bool,
    /// The sessions list is open.
    pub listing: bool,
    /// `@`: the folder's files and folders to mention.
    pub picker: bedtime_copilot::composer::ContextPicker,
}

impl Default for Claude {
    fn default() -> Self {
        Self {
            sessions: vec![Session::default()],
            active: 0,
            models: Vec::new(),
            commands: Vec::new(),
            account: None,
            logged_out: false,
            missing: false,
            listing: false,
            picker: Default::default(),
        }
    }
}

impl std::ops::Deref for Claude {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.sessions[self.active]
    }
}

impl std::ops::DerefMut for Claude {
    fn deref_mut(&mut self) -> &mut Session {
        let active = self.active;
        &mut self.sessions[active]
    }
}

impl Claude {
    /// The efforts the model picked can be told.
    pub fn efforts(&self) -> Vec<String> {
        let current = self.model.as_deref().unwrap_or("default");
        self.models
            .iter()
            .find(|model| model.value == current)
            .or_else(|| self.models.first())
            .map(|model| model.efforts.clone())
            .unwrap_or_default()
    }
}

/// Start the shown conversation's `claude` if it isn't running.
pub fn start(world: &mut World) {
    let active = world.resource::<Claude>().active;
    start_at(world, active);
}

fn start_at(world: &mut World, index: usize) {
    if world.resource::<Claude>().sessions[index].cli.is_some() {
        return;
    }
    let path = world.resource::<ClaudeSettings>().path.clone();
    let Some(program) = crate::cli::locate(&path) else {
        let mut claude = world.resource_mut::<Claude>();
        claude.missing = true;
        claude.sessions[index].error = Some("Claude Code isn't installed (claude wasn't found)".into());
        return;
    };
    let folder = world
        .get_resource::<Root>()
        .map(|root| root.0.clone())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let waker = world.get_resource::<UiWaker>().cloned().unwrap_or_default();
    let remote = world.resource::<ClaudeSettings>().remote_control;
    let mut claude = world.resource_mut::<Claude>();
    claude.missing = false;
    let session = &mut claude.sessions[index];
    let launch = Launch {
        program,
        folder,
        resume: session.resume.take(),
        model: session.model.clone(),
        effort: session.effort.clone(),
        permission_mode: Some(session.mode.clone()).filter(|mode| !mode.is_empty()),
    };
    match Cli::spawn(&launch, move || waker.wake()) {
        Ok(cli) => {
            session.cli = Some(cli);
            session.error = None;
            session.request(json!({ "subtype": "initialize" }), Asked::Initialize);
            if remote {
                set_remote(session, true);
            }
        }
        Err(error) => session.error = Some(error),
    }
}

/// A new conversation, shown; the others go on.
pub fn new_conversation(world: &mut World) {
    let mut claude = world.resource_mut::<Claude>();
    // The shown one, if nothing's been said in it, is the new one already.
    let fresh = claude.transcript.items.is_empty() && claude.session.is_none() && claude.resume.is_none();
    if !fresh {
        let mode = claude.mode.clone();
        let model = claude.model.clone();
        let effort = claude.effort.clone();
        claude.sessions.push(Session { mode, model, effort, ..Default::default() });
        claude.active = claude.sessions.len() - 1;
    }
    claude.listing = false;
    start(world);
}

/// Show conversation `index`.
pub fn switch(world: &mut World, index: usize) {
    let mut claude = world.resource_mut::<Claude>();
    if index < claude.sessions.len() {
        claude.active = index;
        claude.sessions[index].unread = false;
        claude.listing = false;
    }
    start(world);
}

/// Stop and close conversation `index` (it's saved: it can be continued
/// from the list's earlier ones).
pub fn close(world: &mut World, index: usize) {
    let mut claude = world.resource_mut::<Claude>();
    if index >= claude.sessions.len() {
        return;
    }
    claude.sessions.remove(index);
    if claude.sessions.is_empty() {
        claude.sessions.push(Session::default());
    }
    if claude.active > index || claude.active >= claude.sessions.len() {
        claude.active = claude.active.saturating_sub(1).min(claude.sessions.len() - 1);
    }
}

/// Continue saved conversation `id`: shown if it's open, else opened with
/// what was said in it.
pub fn resume(world: &mut World, id: String, title: String) {
    if let Some(index) = world
        .resource::<Claude>()
        .sessions
        .iter()
        .position(|session| session.session.as_deref() == Some(id.as_str()))
    {
        switch(world, index);
        return;
    }
    let folder = world.get_resource::<Root>().map(|root| root.0.clone());
    let saved = folder
        .and_then(|folder| crate::cli::transcripts_folder(&folder))
        .map(|saved| saved.join(format!("{id}.jsonl")));
    let text = saved.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let mut claude = world.resource_mut::<Claude>();
    let session = Session {
        transcript: Transcript::load(&text),
        session: Some(id.clone()),
        title: Some(title),
        resume: Some(id),
        mode: claude.mode.clone(),
        ..Default::default()
    };
    // An untouched shown conversation is replaced rather than kept.
    if claude.transcript.items.is_empty() && claude.session.is_none() {
        **claude = session;
    } else {
        claude.sessions.push(session);
        claude.active = claude.sessions.len() - 1;
    }
    claude.listing = false;
    start(world);
}

/// Send what's typed (and the images) in the shown conversation.
pub fn send(world: &mut World) {
    start(world);
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let mut claude = world.resource_mut::<Claude>();
    let text = claude.input.trim().to_owned();
    if text.is_empty() {
        return;
    }
    let content = crate::message::content(&text, &claude.attachments, root.as_deref());
    let Some(cli) = &claude.cli else { return };
    cli.say(content);
    claude.input.clear();
    // Its mentions, to draw as chips in it (an image's thumbnail kept).
    let mentions = mentions(&claude.attachments);
    claude.attachments.clear();
    let shown = text.replace('\u{a0}', " ");
    if claude.title.is_none() && !shown.starts_with('/') {
        claude.title = Some(shown.lines().next().unwrap_or_default().chars().take(60).collect());
    }
    claude.transcript.said_with(text, mentions);
    claude.busy = true;
}

/// `attachments` as mentions, for drawing (an image's thumbnail as it was
/// uploaded for the box).
fn mentions(attachments: &[bedtime_copilot::composer::Attachment]) -> Vec<bedtime_copilot::mentions::Mention> {
    use bedtime_copilot::composer::Attachment;
    use bedtime_copilot::mentions::{Mention, MentionKind};
    bedtime_copilot::composer::labels(attachments)
        .into_iter()
        .zip(attachments)
        .map(|(label, attachment)| match attachment {
            Attachment::File(path) => Mention { label, kind: MentionKind::File, detail: path.display().to_string(), texture: None },
            Attachment::Folder(path) => {
                Mention { label, kind: MentionKind::Folder, detail: path.display().to_string(), texture: None }
            }
            Attachment::Image(image) => {
                Mention { label, kind: MentionKind::Image, detail: image.source.clone(), texture: image.texture.clone() }
            }
        })
        .collect()
}

/// Stop what Claude's doing in the shown conversation.
pub fn interrupt(world: &mut World) {
    let mut claude = world.resource_mut::<Claude>();
    for permission in std::mem::take(&mut claude.permissions) {
        if let Some(cli) = &claude.cli {
            cli.respond(&permission.request, json!({ "behavior": "deny", "message": "The user interrupted.", "interrupt": true }));
        }
    }
    if claude.busy {
        claude.interrupting = true;
    }
    claude.request(json!({ "subtype": "interrupt" }), Asked::Other("interrupt"));
}

/// How a permission's answered.
pub enum Answer {
    Allow,
    AlwaysAllow,
    Deny,
}

/// Answer permission `index` of the shown conversation.
pub fn answer(world: &mut World, index: usize, answer: Answer) {
    let mut claude = world.resource_mut::<Claude>();
    if index >= claude.permissions.len() {
        return;
    }
    let permission = claude.permissions.remove(index);
    let response = match answer {
        Answer::Deny => json!({ "behavior": "deny", "message": "The user denied this." }),
        Answer::Allow | Answer::AlwaysAllow => {
            let mut input = permission.input.clone();
            if permission.tool == "AskUserQuestion" {
                input["answers"] = json!(permission.answers);
            }
            let mut allow = json!({ "behavior": "allow", "updatedInput": input });
            if matches!(answer, Answer::AlwaysAllow) && !permission.suggestions.is_empty() {
                allow["updatedPermissions"] = Value::Array(permission.suggestions.clone());
            }
            allow
        }
    };
    if let Some(cli) = &claude.cli {
        cli.respond(&permission.request, response);
    }
}

pub fn set_model(world: &mut World, model: Option<String>) {
    let mut claude = world.resource_mut::<Claude>();
    claude.model = model.clone();
    let model = model.unwrap_or_else(|| "default".into());
    claude.request(json!({ "subtype": "set_model", "model": model }), Asked::Other("set_model"));
}

pub fn set_mode(world: &mut World, mode: String) {
    let mut claude = world.resource_mut::<Claude>();
    let before = std::mem::replace(&mut claude.mode, mode.clone());
    claude.request(json!({ "subtype": "set_permission_mode", "mode": mode }), Asked::Mode(before));
}

pub fn set_effort(world: &mut World, effort: Option<String>) {
    let mut claude = world.resource_mut::<Claude>();
    claude.effort = effort.clone();
    claude.request(
        json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": effort } }),
        Asked::Other("apply_flag_settings"),
    );
}

/// Turn Remote Control on or off for the shown conversation.
pub fn remote_control(world: &mut World, on: bool) {
    start(world);
    let mut claude = world.resource_mut::<Claude>();
    set_remote(&mut claude, on);
}

fn set_remote(session: &mut Session, on: bool) {
    session.remote.asking = true;
    session.request(json!({ "subtype": "remote_control", "enabled": on }), Asked::RemoteControl(on));
}

/// Log in to Claude Code: its login page opens in the browser, where you
/// log in; Claude Code is told when it's done.
pub fn log_in(world: &mut World) {
    start(world);
    world
        .resource_mut::<Claude>()
        .request(json!({ "subtype": "claude_authenticate", "loginWithClaudeAi": true }), Asked::LogIn);
}

/// Each frame: take what each conversation's Claude Code said.
pub fn receive(world: &mut World) {
    let count = world.resource::<Claude>().sessions.len();
    for index in 0..count {
        let mut messages = Vec::new();
        {
            let claude = world.resource::<Claude>();
            let Some(cli) = claude.sessions.get(index).and_then(|session| session.cli.as_ref()) else {
                continue;
            };
            while messages.len() < 256
                && let Some(message) = cli.try_recv()
            {
                let closed = matches!(message, Incoming::Closed(_));
                messages.push(message);
                if closed {
                    break;
                }
            }
        }
        for message in messages {
            match message {
                Incoming::Message(message) => take(world, index, message),
                Incoming::Closed(reason) => {
                    let mut claude = world.resource_mut::<Claude>();
                    let session = &mut claude.sessions[index];
                    let tail = session.cli.as_ref().map(|cli| cli.stderr_tail(4)).unwrap_or_default();
                    // Continue the same conversation when it's next started.
                    session.resume = session.session.clone();
                    session.stop();
                    let text = if tail.is_empty() { reason } else { format!("{reason}: {tail}") };
                    session.transcript.note(text.clone(), true);
                    session.error = Some(text);
                    break;
                }
            }
        }
    }
}

/// Conversation `index` has something for you: marked unread unless shown.
fn noticed(claude: &mut Claude, index: usize) {
    if index != claude.active || claude.listing {
        claude.sessions[index].unread = true;
    }
}

fn take(world: &mut World, index: usize, message: Value) {
    let kind = message.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    match kind.as_str() {
        "control_response" => {
            let response = message.get("response").cloned().unwrap_or(Value::Null);
            let id = response.get("request_id").and_then(Value::as_str).unwrap_or_default();
            let asked = world.resource_mut::<Claude>().sessions[index].asked.remove(id);
            let failed = response.get("subtype").and_then(Value::as_str) == Some("error");
            let error = response.get("error").and_then(Value::as_str).unwrap_or("failed").to_owned();
            let body = response.get("response").cloned().unwrap_or(Value::Null);
            match asked {
                Some(asked) if failed => answered_error(world, index, asked, error),
                Some(Asked::Initialize) => initialized(world, index, &body),
                Some(Asked::RemoteControl(on)) => {
                    let mut claude = world.resource_mut::<Claude>();
                    let remote = &mut claude.sessions[index].remote;
                    remote.asking = false;
                    remote.on = on;
                    remote.url = on
                        .then(|| body.get("session_url").and_then(Value::as_str).map(str::to_owned))
                        .flatten();
                }
                Some(Asked::LogIn) => {
                    let url = body
                        .get("automaticUrl")
                        .or_else(|| body.get("manualUrl"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let mut claude = world.resource_mut::<Claude>();
                    let session = &mut claude.sessions[index];
                    // In the system's browser, not bEd's own: signing in
                    // with Google or Apple needs the browser you're signed
                    // in to (and the page's redirect back to Claude Code).
                    if let Some(url) = url
                        && let Err(error) = bedtime_ui::open_with_system(&url)
                    {
                        session.transcript.note(format!("Couldn't open the login page ({error}): {url}"), true);
                    }
                    session.request(json!({ "subtype": "claude_oauth_wait_for_completion" }), Asked::LoggedIn);
                }
                Some(Asked::LoggedIn) => {
                    let account = body.get("account").map(account).unwrap_or_default();
                    let mut claude = world.resource_mut::<Claude>();
                    claude.account = Some(account);
                    claude.logged_out = false;
                    claude.sessions[index].transcript.note("Logged in", false);
                }
                Some(Asked::Mode(_) | Asked::Other(_)) | None => {}
            }
        }
        "control_request" => {
            let id = message.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let request = message.get("request").cloned().unwrap_or(Value::Null);
            let subtype = request.get("subtype").and_then(Value::as_str).unwrap_or_default();
            let mut claude = world.resource_mut::<Claude>();
            if subtype == "can_use_tool" {
                let text = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_owned);
                let tool = text("tool_name").unwrap_or_default();
                claude.sessions[index].permissions.push(Permission {
                    request: id,
                    shown: text("display_name").unwrap_or_else(|| tool.clone()),
                    tool,
                    input: request.get("input").cloned().unwrap_or(Value::Null),
                    description: text("description").or_else(|| text("decision_reason")),
                    suggestions: request
                        .get("permission_suggestions")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    answers: HashMap::new(),
                });
                noticed(&mut claude, index);
            } else if let Some(cli) = &claude.sessions[index].cli {
                cli.refuse(&id, &format!("bEd doesn't answer {subtype}"));
            }
        }
        "control_cancel_request" => {
            let id = message.get("request_id").and_then(Value::as_str).unwrap_or_default();
            world.resource_mut::<Claude>().sessions[index]
                .permissions
                .retain(|permission| permission.request != id);
        }
        // `/clear`: Claude Code starts the conversation afresh.
        "conversation_reset" => {
            let mut claude = world.resource_mut::<Claude>();
            let session = &mut claude.sessions[index];
            session.transcript = Transcript::default();
            session.session = message
                .get("new_conversation_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or(session.session.take());
            session.title = None;
            session.transcript.note("Conversation cleared", false);
        }
        "system" => {
            let mut claude = world.resource_mut::<Claude>();
            let session = &mut claude.sessions[index];
            match message.get("subtype").and_then(Value::as_str) {
                Some("init") => {
                    session.session = message.get("session_id").and_then(Value::as_str).map(str::to_owned);
                    if let Some(mode) = message.get("permissionMode").and_then(Value::as_str) {
                        session.mode = mode.to_owned();
                    }
                }
                Some("session_title_changed") => {
                    if let Some(title) = message.get("title").and_then(Value::as_str) {
                        session.title = Some(title.to_owned());
                    }
                }
                _ => {}
            }
            session.transcript.take(&message);
        }
        "rate_limit_event" => {
            if let Some(info) = message.get("rate_limit_info") {
                world.resource_mut::<Usage>().take(info);
            }
        }
        "result" => {
            let mut claude = world.resource_mut::<Claude>();
            let mut logged_out = false;
            let session = &mut claude.sessions[index];
            session.busy = false;
            let interrupted = std::mem::take(&mut session.interrupting);
            if message.get("is_error").and_then(Value::as_bool) == Some(true) {
                let subtype = message.get("subtype").and_then(Value::as_str).unwrap_or_default();
                if interrupted && subtype == "error_during_execution" {
                    // Stop, as Claude Code says it.
                    session.transcript.note("Interrupted", false);
                } else {
                    let text = message
                        .get("result")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| match subtype {
                            "error_max_turns" => "Claude Code stopped: it reached its turn limit".into(),
                            "error_max_budget_usd" => "Claude Code stopped: it reached its spending limit".into(),
                            "error_during_execution" => "Claude Code stopped with an error".into(),
                            "" => "Claude Code stopped with an error".into(),
                            other => format!("Claude Code stopped: {}", other.replace('_', " ")),
                        });
                    logged_out = text.contains("authenticate") || text.contains("/login") || text.contains("OAuth");
                    session.transcript.note(text, true);
                }
            }
            if logged_out {
                claude.logged_out = true;
            }
            noticed(&mut claude, index);
        }
        _ => world.resource_mut::<Claude>().sessions[index].transcript.take(&message),
    }
}

fn answered_error(world: &mut World, index: usize, asked: Asked, error: String) {
    let mut claude = world.resource_mut::<Claude>();
    let session = &mut claude.sessions[index];
    match asked {
        Asked::RemoteControl(_) => {
            session.remote.asking = false;
            session.remote.on = false;
            session.transcript.note(format!("Remote Control: {error}"), true);
        }
        Asked::LogIn | Asked::LoggedIn => session.transcript.note(format!("Log in: {error}"), true),
        Asked::Initialize => session.error = Some(error),
        Asked::Mode(before) => {
            session.mode = before;
            session.transcript.note(format!("Couldn't change the permission mode: {error}"), true);
        }
        Asked::Other(what) => session.transcript.note(format!("{what}: {error}"), true),
    }
}

fn initialized(world: &mut World, index: usize, body: &Value) {
    let mut claude = world.resource_mut::<Claude>();
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let models: Vec<Model> = body
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|model| Model {
            value: text(model, "value"),
            name: text(model, "displayName"),
            description: text(model, "description"),
            efforts: model
                .get("supportedEffortLevels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|effort| effort.as_str().map(str::to_owned))
                .collect(),
        })
        .collect();
    if !models.is_empty() {
        claude.models = models;
    }
    let commands: Vec<Command> = body
        .get("commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|command| Command {
            name: text(command, "name"),
            description: text(command, "description"),
            hint: text(command, "argumentHint"),
        })
        // Claude Code's own plumbing (`__remote-workflow`).
        .filter(|command| !command.name.is_empty() && !command.name.starts_with("__"))
        .collect();
    if !commands.is_empty() {
        claude.commands = commands;
    }
    let account = body.get("account").map(account);
    claude.logged_out = account.as_ref().is_none_or(|account| account.email.is_empty() && account.plan.is_empty());
    claude.account = account;
    let session = &mut claude.sessions[index];
    if let Some(mode) = body.get("current_permission_mode").and_then(Value::as_str) {
        session.mode = mode.to_owned();
    }
    session.remote.available = body.get("remote_control_available").and_then(Value::as_bool).unwrap_or(false);
}

fn account(value: &Value) -> Account {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    Account {
        email: text("email"),
        organization: text("organization"),
        plan: text("subscriptionType"),
    }
}
