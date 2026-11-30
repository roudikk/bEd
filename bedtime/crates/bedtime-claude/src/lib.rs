//! Claude Code in bEd: a panel to work with Claude as Claude Code's desktop
//! app does, on the `claude` program you have installed (your login, your
//! settings, your CLAUDE.md, skills and MCP servers).
//!
//! - The conversation streams in: what Claude writes (Markdown), what it
//!   thinks (folded), and each tool it uses with what came back.
//! - Claude asks before a tool runs (`can_use_tool`): Allow, Always Allow
//!   (Claude Code's own suggestion of a rule), or Deny; questions it asks
//!   (`AskUserQuestion`) and plans (`ExitPlanMode`) are answered there.
//! - The permission mode, the model and the effort are picked under the
//!   message box, as in Claude Code.
//! - Remote Control: continue the conversation from claude.ai or the
//!   Claude app on your phone (`remote_control`), on for each conversation
//!   from the panel's header, or for every one by a setting.
//! - Past conversations in this folder are listed and continued
//!   (`--resume`).
//! - Usage: how much of the 5-hour and weekly limits is used, from what
//!   Claude Code reports with each reply (`rate_limit_event`), in Settings
//!   and the status bar; and your account, with Log In when it's needed.
mod cli;
mod history;
mod message;
mod panel;
mod session;
mod status;
mod transcript;
mod usage;

pub use panel::{ClaudePanel, OpenClaude};
pub use session::{Claude, Model};
pub use usage::Usage;

use bedtime_workbench::settings::{SettingsAppExt, settings};
use bevy::prelude::*;

settings! {
    "Claude Code" {
        /// Where `claude` is.
        pub ClaudePath: String {
            default: String::new(),
            key: "claude.path",
            label: "Program",
            description: "The claude program to run. Empty looks on the PATH, then in ~/.local/bin.",
            apply: |world, path| world.resource_mut::<ClaudeSettings>().path = path.clone(),
        }
        /// Remote Control for each new conversation.
        pub ClaudeRemoteControl: bool {
            default: false,
            key: "claude.remote_control",
            label: "Remote Control",
            description: "Each new conversation can be continued from claude.ai or the Claude app on your phone. Needs a claude.ai login.",
            apply: |world, on| world.resource_mut::<ClaudeSettings>().remote_control = *on,
        }
        /// Usage in the status bar, and the usage itself.
        pub ClaudeUsageInStatusBar: bool {
            default: true,
            key: "claude.usage_in_status_bar",
            label: "Usage",
            description: "How much of your plan's limits is used, as Claude Code reports it with each reply. Shown in the status bar when on.",
            ui: custom(usage::usage_row),
            apply: |world, on| world.resource_mut::<ClaudeSettings>().usage_in_status_bar = *on,
        }
        pub ClaudeAccountRow: bool {
            default: true,
            key: "claude.account",
            label: "Account",
            description: "The account Claude Code uses",
            ui: custom(usage::account_row),
            apply: |_world, _on| {},
        }
    }
}

/// The settings, as they are.
#[derive(Resource, Default)]
pub struct ClaudeSettings {
    pub path: String,
    pub remote_control: bool,
    pub usage_in_status_bar: bool,
}

/// What the panel shows, for scripts (tests/automation, over the
/// automation port; the panel's text isn't in its widget tree): each item
/// of the conversation as a line, the questions waiting, the usage line.
#[derive(Resource, Reflect, Default, Clone, Debug)]
#[reflect(Resource)]
pub struct ClaudeReport {
    pub items: Vec<String>,
    pub permissions: Vec<String>,
    pub busy: bool,
    pub remote_url: Option<String>,
    /// Each open session: its title and state (`Working`, `NeedsYou`…),
    /// and which is shown.
    pub sessions: Vec<String>,
    pub active: usize,
    pub listing: bool,
    pub commands: usize,
}

fn report(claude: Res<Claude>, mut report: ResMut<ClaudeReport>) {
    if !claude.is_changed() {
        return;
    }
    use transcript::Item;
    report.items = claude
        .transcript
        .items
        .iter()
        .map(|item| match item {
            Item::User(text) => format!("you: {text}"),
            Item::Text(text) => format!("claude: {text}"),
            Item::Thinking(text) => format!("thinking: {text}"),
            Item::Tool(tool) => format!(
                "tool: {} {} -> {}",
                tool.name,
                tool.summary(),
                tool.result.as_deref().unwrap_or("…")
            ),
            Item::Note { text, .. } => format!("note: {text}"),
        })
        .collect();
    report.permissions = claude.permissions.iter().map(|permission| permission.tool.clone()).collect();
    report.busy = claude.busy;
    report.remote_url = claude.remote.url.clone();
    report.sessions = claude
        .sessions
        .iter()
        .map(|session| format!("{}: {:?}", session.title(), session.state()))
        .collect();
    report.active = claude.active;
    report.listing = claude.listing;
    report.commands = claude.commands.len();
}

/// The usage kept in bEd's config directory (none without one: in memory).
fn load_usage(world: &mut World) {
    let directory = world
        .get_resource::<bedtime_workbench::persistence::PersistenceDirectory>()
        .and_then(|directory| directory.path().map(std::path::Path::to_path_buf));
    world.insert_resource(Usage::load(directory.as_deref()));
}

pub struct ClaudePlugin;

impl Plugin for ClaudePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ClaudeSettings>()
            .init_resource::<Claude>()
            .init_resource::<Usage>()
            .add_systems(Startup, load_usage)
            .register_setting::<ClaudePath>()
            .register_setting::<ClaudeRemoteControl>()
            .register_setting::<ClaudeAccountRow>()
            .register_setting::<ClaudeUsageInStatusBar>()
            .add_plugins((panel::install, status::install))
            .init_resource::<ClaudeReport>()
            .register_type::<ClaudeReport>()
            .add_systems(Update, (session::receive, report).chain());
    }
}
