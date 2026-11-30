//! Claude Code in the status bar: how much of the 5-hour limit is used (the
//! week's on hover), when the Usage setting has it there; a click opens
//! the panel. Its actions (open, new conversation, Remote Control, log in)
//! are in the command palette.
use crate::{Claude, ClaudeSettings, OpenClaude, Usage, session};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionId, Handler,
    status::{GlobalStatus, StatusAppExt as _, Tone},
};
use bevy::prelude::*;

pub struct NewConversation;
impl Action for NewConversation {
    const KEY: &'static str = "claude.new";
    const LABEL: &'static str = "New Claude Code Conversation";
}

pub struct ToggleRemoteControl;
impl Action for ToggleRemoteControl {
    const KEY: &'static str = "claude.remote_control";
    const LABEL: &'static str = "Turn Remote Control On or Off for This Claude Code Conversation";
}

pub struct LogIn;
impl Action for LogIn {
    const KEY: &'static str = "claude.log_in";
    const LABEL: &'static str = "Log In to Claude Code";
}

pub(crate) fn install(app: &mut App) {
    app.add_global_status(item)
        .add_action_handler::<NewConversation>(Handler::new(|world, _| {
            session::new_conversation(world);
            Ok(())
        }))
        .add_action_handler::<ToggleRemoteControl>(Handler::new(|world, _| {
            let on = world.resource::<Claude>().remote.on;
            session::remote_control(world, !on);
            Ok(())
        }))
        .add_action_handler::<LogIn>(Handler::new(|world, _| {
            session::log_in(world);
            Ok(())
        }));
}

fn item(world: &World, status: &mut GlobalStatus) {
    let Some(settings) = world.get_resource::<ClaudeSettings>() else { return };
    let Some(usage) = world.get_resource::<Usage>() else { return };
    let windows = usage.current();
    if !settings.usage_in_status_bar || windows.is_empty() {
        return;
    }
    let first = &windows[0];
    status.text(format!("Claude {:.0}%", first.used * 100.0));
    if first.used >= 0.9 || usage.status == "rejected" {
        status.tone(Tone::Error);
    } else if first.used >= 0.75 {
        status.tone(Tone::Warning);
    }
    status.heading("Claude Code usage");
    for window in &windows {
        let resets = window
            .resets_at
            .map(|at| format!(", resets {}", crate::usage::resets(at)))
            .unwrap_or_default();
        status.row(window.name(), format!("{:.0}% used{resets}", window.used * 100.0));
    }
    status.on_click(ActionId::of::<OpenClaude>());
}
