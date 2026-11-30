//! The conversation with Claude Code: starting `claude`, what it says, and
//! what bEd asks of it.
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

/// Remote Control for the conversation.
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

#[derive(Resource, Default)]
pub struct Claude {
    cli: Option<Cli>,
    pub transcript: Transcript,
    pub session: Option<String>,
    /// Claude's working: the message sent hasn't had its `result`.
    pub busy: bool,
    pub permissions: Vec<Permission>,
    pub models: Vec<Model>,
    /// What's picked (`None`: Claude Code's default).
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: String,
    pub account: Option<Account>,
    /// Claude Code isn't logged in: Log In is offered.
    pub logged_out: bool,
    pub remote: Remote,
    /// Why it isn't running, when it isn't.
    pub error: Option<String>,
    /// The program wasn't found.
    pub missing: bool,
    asked: HashMap<String, Asked>,
    /// Typed in the box.
    pub input: String,
    /// Images to go with the next message: (media type, base64, name).
    pub images: Vec<(String, String, String)>,
    /// A conversation to continue when it next starts.
    resume: Option<String>,
    pub title: Option<String>,
}

impl Claude {
    pub fn running(&self) -> bool {
        self.cli.is_some()
    }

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

    fn request(&mut self, request: Value, asked: Asked) -> bool {
        let Some(cli) = &mut self.cli else { return false };
        let id = cli.request(request);
        self.asked.insert(id, asked);
        true
    }
}

/// Start `claude` if it isn't running.
pub fn start(world: &mut World) {
    if world.resource::<Claude>().cli.is_some() {
        return;
    }
    let path = world.resource::<ClaudeSettings>().path.clone();
    let Some(program) = crate::cli::locate(&path) else {
        let mut claude = world.resource_mut::<Claude>();
        claude.missing = true;
        claude.error = Some("Claude Code isn't installed (claude wasn't found)".into());
        return;
    };
    let folder = world
        .get_resource::<Root>()
        .map(|root| root.0.clone())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let waker = world.get_resource::<UiWaker>().cloned().unwrap_or_default();
    let remote = world.resource::<ClaudeSettings>().remote_control;
    let mut claude = world.resource_mut::<Claude>();
    let launch = Launch {
        program,
        folder,
        resume: claude.resume.take(),
        model: claude.model.clone(),
        effort: claude.effort.clone(),
        permission_mode: Some(claude.mode.clone()).filter(|mode| !mode.is_empty()),
    };
    match Cli::spawn(&launch, move || waker.wake()) {
        Ok(cli) => {
            claude.cli = Some(cli);
            claude.missing = false;
            claude.error = None;
            claude.request(json!({ "subtype": "initialize" }), Asked::Initialize);
            if remote {
                set_remote(&mut claude, true);
            }
        }
        Err(error) => claude.error = Some(error),
    }
}

/// Stop it (the conversation's saved; it can be continued).
pub fn stop(claude: &mut Claude) {
    claude.cli = None;
    claude.busy = false;
    claude.permissions.clear();
    claude.asked.clear();
    claude.remote.on = false;
    claude.remote.url = None;
    claude.remote.asking = false;
}

/// A new conversation.
pub fn new_conversation(world: &mut World) {
    let mut claude = world.resource_mut::<Claude>();
    stop(&mut claude);
    claude.transcript = Transcript::default();
    claude.session = None;
    claude.title = None;
    claude.resume = None;
    start(world);
}

/// Continue conversation `id`: what was said shows, and it goes on.
pub fn resume(world: &mut World, id: String, title: String) {
    let folder = world.get_resource::<Root>().map(|root| root.0.clone());
    let saved = folder
        .and_then(|folder| crate::cli::transcripts_folder(&folder))
        .map(|saved| saved.join(format!("{id}.jsonl")));
    let text = saved.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let mut claude = world.resource_mut::<Claude>();
    stop(&mut claude);
    claude.transcript = Transcript::load(&text);
    claude.session = Some(id.clone());
    claude.title = Some(title);
    claude.resume = Some(id);
    start(world);
}

/// Send what's typed (and the images).
pub fn send(world: &mut World) {
    start(world);
    let mut claude = world.resource_mut::<Claude>();
    let text = claude.input.trim().to_owned();
    if text.is_empty() && claude.images.is_empty() {
        return;
    }
    let images: Vec<_> = std::mem::take(&mut claude.images)
        .into_iter()
        .map(|(media, data, _)| (media, data))
        .collect();
    let Some(cli) = &claude.cli else { return };
    cli.say(&text, &images);
    claude.input.clear();
    let shown = if images.is_empty() {
        text
    } else {
        format!("{text}\n\n*{} image{}*", images.len(), if images.len() == 1 { "" } else { "s" })
    };
    if claude.title.is_none() {
        claude.title = Some(shown.lines().next().unwrap_or_default().chars().take(60).collect());
    }
    claude.transcript.said(shown);
    claude.busy = true;
}

/// Stop what Claude's doing.
pub fn interrupt(world: &mut World) {
    let mut claude = world.resource_mut::<Claude>();
    for permission in std::mem::take(&mut claude.permissions) {
        if let Some(cli) = &claude.cli {
            cli.respond(&permission.request, json!({ "behavior": "deny", "message": "The user interrupted.", "interrupt": true }));
        }
    }
    claude.request(json!({ "subtype": "interrupt" }), Asked::Other("interrupt"));
}

/// How a permission's answered.
pub enum Answer {
    Allow,
    AlwaysAllow,
    Deny,
}

/// Answer permission `index`.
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

/// Turn Remote Control on or off for the conversation.
pub fn remote_control(world: &mut World, on: bool) {
    start(world);
    let mut claude = world.resource_mut::<Claude>();
    set_remote(&mut claude, on);
}

fn set_remote(claude: &mut Claude, on: bool) {
    claude.remote.asking = true;
    claude.request(json!({ "subtype": "remote_control", "enabled": on }), Asked::RemoteControl(on));
}

/// Log in to Claude Code: its login page opens in the browser, where you
/// log in; Claude Code is told when it's done.
pub fn log_in(world: &mut World) {
    start(world);
    world
        .resource_mut::<Claude>()
        .request(json!({ "subtype": "claude_authenticate", "loginWithClaudeAi": true }), Asked::LogIn);
}

/// Each frame: take what Claude Code said.
pub fn receive(world: &mut World) {
    let mut messages = Vec::new();
    {
        let claude = world.resource::<Claude>();
        let Some(cli) = &claude.cli else { return };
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
            Incoming::Message(message) => take(world, message),
            Incoming::Closed(reason) => {
                let mut claude = world.resource_mut::<Claude>();
                let tail = claude.cli.as_ref().map(|cli| cli.stderr_tail(4)).unwrap_or_default();
                // Continue the same conversation when it's next started.
                claude.resume = claude.session.clone();
                stop(&mut claude);
                let text = if tail.is_empty() { reason } else { format!("{reason}: {tail}") };
                claude.transcript.note(text.clone(), true);
                claude.error = Some(text);
                break;
            }
        }
    }
}

fn take(world: &mut World, message: Value) {
    let kind = message.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    match kind.as_str() {
        "control_response" => {
            let response = message.get("response").cloned().unwrap_or(Value::Null);
            let id = response.get("request_id").and_then(Value::as_str).unwrap_or_default();
            let asked = world.resource_mut::<Claude>().asked.remove(id);
            let failed = response.get("subtype").and_then(Value::as_str) == Some("error");
            let error = response.get("error").and_then(Value::as_str).unwrap_or("failed").to_owned();
            let body = response.get("response").cloned().unwrap_or(Value::Null);
            match asked {
                Some(_) if failed => answered_error(world, asked.unwrap(), error),
                Some(Asked::Initialize) => initialized(world, &body),
                Some(Asked::RemoteControl(on)) => {
                    let mut claude = world.resource_mut::<Claude>();
                    claude.remote.asking = false;
                    claude.remote.on = on;
                    claude.remote.url = on
                        .then(|| body.get("session_url").and_then(Value::as_str).map(str::to_owned))
                        .flatten();
                }
                Some(Asked::LogIn) => {
                    let url = body
                        .get("automaticUrl")
                        .or_else(|| body.get("manualUrl"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    // In the system's browser, not bEd's own: signing in
                    // with Google or Apple needs the browser you're signed
                    // in to (and the page's redirect back to Claude Code).
                    if let Some(url) = url
                        && let Err(error) = bedtime_ui::open_with_system(&url)
                    {
                        world
                            .resource_mut::<Claude>()
                            .transcript
                            .note(format!("Couldn't open the login page ({error}): {url}"), true);
                    }
                    world
                        .resource_mut::<Claude>()
                        .request(json!({ "subtype": "claude_oauth_wait_for_completion" }), Asked::LoggedIn);
                }
                Some(Asked::LoggedIn) => {
                    let account = body.get("account").map(account).unwrap_or_default();
                    let mut claude = world.resource_mut::<Claude>();
                    claude.account = Some(account);
                    claude.logged_out = false;
                    claude.transcript.note("Logged in", false);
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
                claude.permissions.push(Permission {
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
            } else if let Some(cli) = &claude.cli {
                cli.refuse(&id, &format!("bEd doesn't answer {subtype}"));
            }
        }
        "control_cancel_request" => {
            let id = message.get("request_id").and_then(Value::as_str).unwrap_or_default();
            world.resource_mut::<Claude>().permissions.retain(|permission| permission.request != id);
        }
        "system" => {
            let mut claude = world.resource_mut::<Claude>();
            match message.get("subtype").and_then(Value::as_str) {
                Some("init") => {
                    claude.session = message.get("session_id").and_then(Value::as_str).map(str::to_owned);
                    if let Some(mode) = message.get("permissionMode").and_then(Value::as_str) {
                        claude.mode = mode.to_owned();
                    }
                }
                Some("session_title_changed") => {
                    if let Some(title) = message.get("title").and_then(Value::as_str) {
                        claude.title = Some(title.to_owned());
                    }
                }
                _ => {}
            }
            claude.transcript.take(&message);
        }
        "rate_limit_event" => {
            if let Some(info) = message.get("rate_limit_info") {
                world.resource_mut::<Usage>().take(info);
            }
        }
        "result" => {
            let mut claude = world.resource_mut::<Claude>();
            claude.busy = false;
            if message.get("is_error").and_then(Value::as_bool) == Some(true) {
                let text = message
                    .get("result")
                    .and_then(Value::as_str)
                    .or_else(|| message.get("subtype").and_then(Value::as_str))
                    .unwrap_or("Claude Code stopped with an error")
                    .to_owned();
                if text.contains("authenticate") || text.contains("/login") || text.contains("OAuth") {
                    claude.logged_out = true;
                }
                claude.transcript.note(text, true);
            }
        }
        _ => world.resource_mut::<Claude>().transcript.take(&message),
    }
}

fn answered_error(world: &mut World, asked: Asked, error: String) {
    let mut claude = world.resource_mut::<Claude>();
    match asked {
        Asked::RemoteControl(_) => {
            claude.remote.asking = false;
            claude.remote.on = false;
            claude.transcript.note(format!("Remote Control: {error}"), true);
        }
        Asked::LogIn | Asked::LoggedIn => claude.transcript.note(format!("Log in: {error}"), true),
        Asked::Initialize => claude.error = Some(error),
        Asked::Mode(before) => {
            claude.mode = before;
            claude.transcript.note(format!("Couldn't change the permission mode: {error}"), true);
        }
        Asked::Other(what) => claude.transcript.note(format!("{what}: {error}"), true),
    }
}

fn initialized(world: &mut World, body: &Value) {
    let mut claude = world.resource_mut::<Claude>();
    claude.models = body
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|model| {
            let text = |key: &str| model.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            Model {
                value: text("value"),
                name: text("displayName"),
                description: text("description"),
                efforts: model
                    .get("supportedEffortLevels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| effort.as_str().map(str::to_owned))
                    .collect(),
            }
        })
        .collect();
    if let Some(mode) = body.get("current_permission_mode").and_then(Value::as_str) {
        claude.mode = mode.to_owned();
    }
    claude.remote.available = body.get("remote_control_available").and_then(Value::as_bool).unwrap_or(false);
    let account = body.get("account").map(account);
    claude.logged_out = account.as_ref().is_none_or(|account| account.email.is_empty() && account.plan.is_empty());
    claude.account = account;
}

fn account(value: &Value) -> Account {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    Account {
        email: text("email"),
        organization: text("organization"),
        plan: text("subscriptionType"),
    }
}
