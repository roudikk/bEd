//! The server's life: started when Copilot is on and the server's found,
//! for the workspace's folder; started again when the folder or the
//! Server path setting changes (or on Restart); stopped when Copilot's
//! turned off. Starting is `initialize`, then `initialized`, the
//! configuration, and `checkStatus` to learn whether we're signed in.
//!
//! What it sends is taken each frame: answers go where their request
//! said (`Asked`), its questions are answered (`protocol::answer_request`),
//! and its notifications update its health and chat.
use crate::{
    Asked, Copilot, CopilotSettings, CopilotState, chat, inline,
    protocol::{self, Auth},
    rpc::{Incoming, RpcError},
    server, signin,
};
use bedtime_workbench::{BedtimeWorldExt as _, ManagedWork, Notification, Root};
use bevy::prelude::*;
use serde_json::{Value, json};
use std::path::PathBuf;

/// What the server was started for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedFor {
    pub root: Option<PathBuf>,
    pub server_path: String,
}

/// The code for a method a server doesn't have.
const METHOD_NOT_FOUND: i64 = -32601;

/// Start, stop or restart the server as settings and the workspace want.
pub fn run(world: &mut World) {
    let settings = world.resource::<CopilotSettings>().clone();
    let closing = world
        .get_resource::<ManagedWork>()
        .is_some_and(ManagedWork::is_closing);
    if !settings.enabled || closing {
        let mut copilot = world.resource_mut::<Copilot>();
        if copilot.state != CopilotState::Disabled || copilot.connection.is_some() {
            stop(&mut copilot);
            copilot.started_for = None;
            copilot.state = CopilotState::Disabled;
        }
        return;
    }
    if world.resource::<Copilot>().state == CopilotState::Installing {
        if !signin::install_running(world) {
            // Look again: the install may have put it there.
            let mut copilot = world.resource_mut::<Copilot>();
            copilot.installing = None;
            copilot.started_for = None;
            copilot.state = CopilotState::NotInstalled;
        } else {
            return;
        }
    }
    let wanted = StartedFor {
        root: world.get_resource::<Root>().map(|root| root.0.clone()),
        server_path: settings.server_path.clone(),
    };
    if world.resource::<Copilot>().started_for.as_ref() == Some(&wanted) {
        return;
    }
    stop(&mut world.resource_mut::<Copilot>());
    start(world, wanted);
}

/// Look for the server and start it.
fn start(world: &mut World, wanted: StartedFor) {
    let places = server::Places::here(&wanted.server_path);
    let located = server::locate(&places);
    let waker = world
        .get_resource::<bedtime_ui::UiWaker>()
        .cloned()
        .unwrap_or_default();
    let mut copilot = world.resource_mut::<Copilot>();
    copilot.started_for = Some(wanted.clone());
    copilot.located = located.clone();
    let Some(located) = located else {
        copilot.state = CopilotState::NotInstalled;
        return;
    };
    let node = server::node(places.path.as_deref());
    let mut command = server::command(&located.program, &node);
    if let Some(root) = &wanted.root {
        command.current_dir(root);
    }
    match crate::rpc::Connection::spawn(command, move || waker.wake()) {
        Ok(connection) => {
            copilot.connection = Some(connection);
            copilot.state = CopilotState::Starting;
            let root = wanted.root.as_ref().and_then(|root| {
                let uri = bedtime_code::lsp::FileUri::from_path(root).ok()?;
                let name = root.file_name()?.to_string_lossy().into_owned();
                Some((uri.as_str().to_owned(), name))
            });
            let params = protocol::initialize(
                std::process::id(),
                root.as_ref().map(|(uri, _)| uri.as_str()),
                root.as_ref().map_or("", |(_, name)| name.as_str()),
            );
            copilot.request("initialize", params, Asked::Initialize);
        }
        Err(error) => copilot.state = CopilotState::Error(error),
    }
}

/// Stop the server, forgetting what it knew.
pub fn stop(copilot: &mut Copilot) {
    if let Some(mut connection) = copilot.connection.take() {
        if copilot.initialized {
            connection.request("shutdown", Value::Null);
        }
        // Dropping it ends the process.
    }
    copilot.initialized = false;
    copilot.asked.clear();
    copilot.documents.clear();
    copilot.focused = None;
    copilot.shown = None;
    copilot.dismissed = None;
    copilot.debounce.reset();
    copilot.sign_in = None;
    copilot.health = None;
}

/// Start it again, finding it afresh.
pub fn restart(world: &mut World) {
    let mut copilot = world.resource_mut::<Copilot>();
    stop(&mut copilot);
    copilot.started_for = None;
}

/// Take what the server sent (a bounded amount each frame).
pub fn receive(world: &mut World) {
    let mut messages = Vec::new();
    {
        let copilot = world.resource::<Copilot>();
        let Some(connection) = &copilot.connection else {
            return;
        };
        while messages.len() < 64
            && let Some(message) = connection.try_recv()
        {
            let closed = matches!(message, Incoming::Closed(_));
            messages.push(message);
            if closed {
                break;
            }
        }
    }
    if messages.is_empty() {
        return;
    }
    for message in messages {
        match message {
            Incoming::Response { id, result } => {
                let asked = world.resource_mut::<Copilot>().asked.remove(&id);
                if let Some(asked) = asked {
                    answered(world, id, asked, result);
                }
            }
            // Agent mode: Copilot asks before using a tool; the panel
            // answers when it's Allowed or Denied.
            Incoming::Request { id, method, params } if method == "conversation/invokeClientToolConfirmation" => {
                chat::confirm(world, id, &params);
            }
            // Agent mode: bEd's own tools (editing files), once Allowed.
            Incoming::Request { id, method, params } if method == "conversation/invokeClientTool" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                let input = params.get("input").cloned().unwrap_or(Value::Null);
                // A command answers when it's done (`commands::finish`).
                let answer = if name == "run_in_terminal" {
                    crate::commands::start(world, id.clone(), &input)
                } else {
                    Some(crate::tools::invoke(world, &name, &input))
                };
                if let Some(answer) = answer
                    && let Some(connection) = &mut world.resource_mut::<Copilot>().connection
                {
                    connection.respond(id, answer);
                }
            }
            // Agent mode: an edit to the files, applied as a language
            // server's (open documents through their history).
            Incoming::Request { id, method, params } if method == "workspace/applyEdit" => {
                let applied = params
                    .get("edit")
                    .ok_or_else(|| "no edit".to_owned())
                    .and_then(|edit| {
                        bedtime_code::lsp::parse_workspace_edit(edit, bedtime_code::lsp::Encoding::Utf16)
                    })
                    .and_then(|edit| bedtime_code::lsp::apply_workspace_edit(world, &edit, "Copilot"));
                let answer = match applied {
                    Ok(_) => serde_json::json!({ "applied": true }),
                    Err(error) => serde_json::json!({ "applied": false, "failureReason": error }),
                };
                if let Some(connection) = &mut world.resource_mut::<Copilot>().connection {
                    connection.respond(id, answer);
                }
            }
            Incoming::Request { id, method, params } => {
                let answer = protocol::answer_request(&method, &params);
                if let Some(connection) = &mut world.resource_mut::<Copilot>().connection {
                    connection.respond(id, answer);
                }
            }
            Incoming::Notification { method, params } => notified(world, &method, &params),
            Incoming::Closed(reason) => {
                let mut copilot = world.resource_mut::<Copilot>();
                let tail = copilot
                    .connection
                    .as_ref()
                    .map(|connection| connection.stderr_tail(3))
                    .unwrap_or_default();
                stop(&mut copilot);
                copilot.state = CopilotState::Error(if tail.is_empty() {
                    reason
                } else {
                    format!("{reason}: {tail}")
                });
                break;
            }
        }
    }
    bedtime_ui::repaint_now(world);
}

/// What the server says unasked: its health, chat progress, messages.
fn notified(world: &mut World, method: &str, params: &Value) {
    match method {
        "didChangeStatus" | "statusNotification" => {
            world.resource_mut::<Copilot>().health = Some(protocol::health(params));
        }
        "$/progress" => chat::progress(world, params),
        "window/showMessage" => {
            let text = params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !text.is_empty() {
                let level = params.get("type").and_then(Value::as_i64).unwrap_or(3);
                let notification = match level {
                    1 => Notification::error(format!("Copilot: {text}")),
                    2 => Notification::warning(format!("Copilot: {text}")),
                    _ => Notification::info(format!("Copilot: {text}")),
                };
                world.bedtime_mut().notify(notification);
            }
        }
        _ => {}
    }
}

/// An answer to what was `asked`.
fn answered(world: &mut World, id: u64, asked: Asked, result: Result<Value, RpcError>) {
    match asked {
        Asked::Initialize => {
            let mut copilot = world.resource_mut::<Copilot>();
            match result {
                Ok(_) => {
                    copilot.initialized = true;
                    copilot.notify("initialized", json!({}));
                    copilot.notify("workspace/didChangeConfiguration", protocol::configuration());
                    copilot.request("checkStatus", json!({}), Asked::CheckStatus);
                }
                Err(error) => {
                    stop(&mut copilot);
                    copilot.state = CopilotState::Error(format!("The server didn't start: {error}"));
                }
            }
        }
        Asked::CheckStatus => {
            let state = match result {
                Ok(value) => signed_in_state(protocol::auth(&value)),
                Err(error) => CopilotState::Error(format!("Checking the sign-in: {error}")),
            };
            world.resource_mut::<Copilot>().state = state;
        }
        Asked::SignIn { older } => match result {
            Err(RpcError { code: METHOD_NOT_FOUND, .. }) if !older => {
                world.resource_mut::<Copilot>().request(
                    "signInInitiate",
                    json!({}),
                    Asked::SignIn { older: true },
                );
            }
            Ok(value) => signin::started(world, &value),
            Err(error) => signin::failed(world, &error.to_string()),
        },
        Asked::FinishSignIn => match result {
            Ok(value) => signin::finished(world, protocol::auth(&value)),
            Err(error) => signin::failed(world, &error.to_string()),
        },
        Asked::SignOut => {
            let mut copilot = world.resource_mut::<Copilot>();
            copilot.state = CopilotState::NotSignedIn;
            copilot.shown = None;
        }
        Asked::Inline { cycling } => inline::answered(world, id, cycling, result),
        Asked::Accepted => {}
        Asked::Chat { token } => chat::answered(world, &token, result),
        Asked::Models => chat::models(world, result),
    }
}

/// The state an account's status puts Copilot in.
pub(crate) fn signed_in_state(auth: Auth) -> CopilotState {
    match auth {
        Auth::SignedIn { user } => CopilotState::Ready { user },
        Auth::NotAuthorized { user } => CopilotState::NotAuthorized { user },
        Auth::NotSignedIn | Auth::Unknown(_) => CopilotState::NotSignedIn,
    }
}
