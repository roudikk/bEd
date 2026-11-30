//! GitHub Copilot in the editor, as IntelliJ has it: suggestions as grey
//! ghost text at the caret while typing, signing in with GitHub, a status
//! bar item with Copilot's menu, and Copilot Chat in a panel.
//!
//! It all goes through GitHub's Copilot language server
//! (`@github/copilot-language-server`, an npm package run by Node), spoken
//! to over stdio as a language server ([`rpc`]). bEd doesn't bundle it:
//! [`server`] looks for it, and when it isn't anywhere the status says
//! "Not installed" with an Install entry that runs npm in a terminal panel.
//!
//! - [`session`] starts and stops the server and takes what it sends.
//! - [`documents`] keeps it told about the files editors show.
//! - [`inline`] asks for suggestions after a pause in typing and shows them
//!   through the editor's inline hint (`EditorView::inline_hint`): Tab
//!   accepts, Ctrl+Right takes a word, Esc dismisses, Alt+] and Alt+[ go
//!   through alternatives. [`suggest`] is the logic, without the app.
//! - [`signin`] is GitHub's device flow: a code to enter on github.com.
//! - [`status`] is the status bar item, its menu, and the actions.
//! - [`chat`] is the Copilot Chat panel.
//!
//! Settings (Copilot section): on or off, the server's path, and languages
//! it's off for.
pub mod chat;
mod commands;
pub mod composer;
pub mod mentions;
pub mod tools;
pub mod documents;
pub mod inline;
pub mod protocol;
pub mod rpc;
pub mod server;
pub mod session;
pub mod signin;
pub mod status;
pub mod suggest;

use bedtime_workbench::settings::{SettingsAppExt, settings};
use bevy::prelude::*;
use std::collections::HashMap;

settings! {
    "Copilot" {
        /// GitHub Copilot's suggestions and chat.
        pub CopilotEnabled: bool {
            default: true,
            key: "copilot.enabled",
            label: "Copilot",
            description: "GitHub Copilot: suggestions as you type, and Copilot Chat",
            apply: |world, on| world.resource_mut::<CopilotSettings>().enabled = *on,
        }
        pub CopilotServerPath: String {
            default: String::new(),
            key: "copilot.server_path",
            label: "Server path",
            description: "The Copilot language server to run: its script or program, or its package's folder. Empty looks on the PATH, in npm's global packages, then in bEd's own servers folder.",
            apply: |world, path| world.resource_mut::<CopilotSettings>().server_path = path.clone(),
        }
        pub CopilotDisabledLanguages: String {
            default: String::new(),
            key: "copilot.disabled_languages",
            label: "Off for languages",
            description: "Languages Copilot doesn't suggest in, separated by commas (markdown, plaintext)",
            apply: |world, languages| {
                world.resource_mut::<CopilotSettings>().disabled_languages = languages
                    .split(',')
                    .map(|language| language.trim().to_ascii_lowercase())
                    .filter(|language| !language.is_empty())
                    .collect();
            },
        }
    }
}

/// The settings, as they are.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct CopilotSettings {
    pub enabled: bool,
    pub server_path: String,
    /// LSP language ids (`rust`, `plaintext`).
    pub disabled_languages: Vec<String>,
}

impl Default for CopilotSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            server_path: String::new(),
            disabled_languages: Vec::new(),
        }
    }
}

impl CopilotSettings {
    /// Whether Copilot suggests in `language` (an LSP id).
    pub fn suggests_in(&self, language: &str) -> bool {
        self.enabled && !self.disabled_languages.iter().any(|off| off == language)
    }
}

/// Where Copilot is at, as the status bar says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CopilotState {
    /// Turned off in settings.
    Disabled,
    /// No server found.
    #[default]
    NotInstalled,
    /// npm is installing it, in a terminal panel.
    Installing,
    Starting,
    NotSignedIn,
    /// Waiting for the code to be entered on github.com.
    SigningIn,
    Ready {
        user: String,
    },
    /// Signed in, but the account has no Copilot.
    NotAuthorized {
        user: String,
    },
    Error(String),
}

impl CopilotState {
    /// What the status bar and its tooltip call it.
    pub fn label(&self) -> String {
        match self {
            CopilotState::Disabled => "Disabled".into(),
            CopilotState::NotInstalled => "Not installed".into(),
            CopilotState::Installing => "Installing".into(),
            CopilotState::Starting => "Starting".into(),
            CopilotState::NotSignedIn => "Not signed in".into(),
            CopilotState::SigningIn => "Signing in".into(),
            CopilotState::Ready { .. } => "Ready".into(),
            CopilotState::NotAuthorized { .. } => "No Copilot for this account".into(),
            CopilotState::Error(_) => "Error".into(),
        }
    }
}

/// What a request to the server was for, so its answer goes the right way.
#[derive(Clone, Debug)]
pub(crate) enum Asked {
    Initialize,
    CheckStatus,
    /// `signIn` (or, for an older server, `signInInitiate`).
    SignIn { older: bool },
    /// The device flow's end: its command, or `signInConfirm`.
    FinishSignIn,
    SignOut,
    Inline { cycling: bool },
    /// An item's command, run on accepting it.
    Accepted,
    Chat { token: String },
    /// `copilot/models`, for the chat's model picker.
    Models,
}

/// Copilot: the server, what it knows, and what's showing.
#[derive(Resource, Default)]
pub struct Copilot {
    pub(crate) state: CopilotState,
    pub(crate) connection: Option<rpc::Connection>,
    /// It has answered `initialize`.
    pub(crate) initialized: bool,
    pub(crate) asked: HashMap<u64, Asked>,
    pub(crate) documents: HashMap<Entity, documents::Synced>,
    /// The document last said to be focused (`didFocus`).
    pub(crate) focused: Option<Entity>,
    /// The editor panel last focused: where chat inserts code.
    pub(crate) last_editor: Option<Entity>,
    pub(crate) debounce: suggest::Debounce,
    pub(crate) shown: Option<suggest::Shown>,
    /// Where a suggestion was dismissed: not asked again until the caret
    /// or text moves on.
    pub(crate) dismissed: Option<suggest::Spot>,
    pub(crate) next_tag: u64,
    /// When the app's been asked to wake for the pause in typing to end.
    pub(crate) wake_at: Option<std::time::Instant>,
    /// The server's word on how it's doing.
    pub(crate) health: Option<protocol::Health>,
    pub(crate) sign_in: Option<signin::Prompt>,
    /// The terminal panel installing it.
    pub(crate) installing: Option<Entity>,
    /// What it was started (or failed to start) for: the root and the
    /// server path setting. Something else restarts it.
    pub(crate) started_for: Option<session::StartedFor>,
    pub(crate) located: Option<server::Located>,
    /// Commands Agent mode is running (`run_in_terminal`).
    pub(crate) commands: Vec<commands::Running>,
}

impl Copilot {
    pub fn state(&self) -> &CopilotState {
        &self.state
    }

    /// The suggestion showing now, if one is.
    pub fn suggestion(&self) -> Option<&str> {
        self.shown.as_ref().map(|shown| shown.current().1.as_str())
    }

    /// The server found, and where.
    pub fn located(&self) -> Option<&server::Located> {
        self.located.as_ref()
    }

    pub(crate) fn request(&mut self, method: &str, params: serde_json::Value, asked: Asked) -> Option<u64> {
        let connection = self.connection.as_mut()?;
        let id = connection.request(method, params);
        self.asked.insert(id, asked);
        Some(id)
    }

    pub(crate) fn notify(&mut self, method: &str, params: serde_json::Value) {
        if let Some(connection) = &mut self.connection {
            connection.notify(method, params);
        }
    }

    pub(crate) fn cancel(&mut self, id: u64) {
        self.asked.remove(&id);
        if let Some(connection) = &mut self.connection {
            connection.cancel(id);
        }
    }

    /// The server's up and signed in: suggestions can be asked for.
    pub(crate) fn ready(&self) -> bool {
        self.initialized && matches!(self.state, CopilotState::Ready { .. })
    }
}

/// Copilot's state for scripts (bEd's automation reads resources, and
/// the editor's view isn't one): what the status says, and the suggestion
/// showing.
#[derive(Resource, Reflect, Default, Clone, Debug)]
#[reflect(Resource)]
pub struct CopilotReport {
    pub state: String,
    pub user: String,
    pub server: String,
    pub suggestion: Option<String>,
    /// The line Install runs.
    pub install_command: String,
}

pub struct CopilotPlugin;

impl Plugin for CopilotPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CopilotSettings>()
            .init_resource::<Copilot>()
            .init_resource::<CopilotReport>()
            .register_type::<CopilotReport>()
            .register_setting::<CopilotEnabled>()
            .register_setting::<CopilotServerPath>()
            .register_setting::<CopilotDisabledLanguages>()
            .add_plugins((status::install, signin::install, chat::install))
            .add_systems(Update, update);
    }
}

/// Each frame: keep the server running as settings want, take what it
/// sent, keep it told about documents, and ask for and show suggestions.
fn update(world: &mut World) {
    session::run(world);
    session::receive(world);
    commands::finish(world);
    documents::sync(world);
    inline::follow_editors(world);
    inline::suggest(world);
    report(world);
}

/// Fill in `CopilotReport`.
fn report(world: &mut World) {
    let copilot = world.resource::<Copilot>();
    let user = match &copilot.state {
        CopilotState::Ready { user } | CopilotState::NotAuthorized { user } => user.clone(),
        _ => String::new(),
    };
    let state = match &copilot.state {
        CopilotState::Error(error) => format!("Error: {error}"),
        other => other.label(),
    };
    let report = CopilotReport {
        state,
        user,
        server: copilot
            .located
            .as_ref()
            .map(|located| located.program.display().to_string())
            .unwrap_or_default(),
        suggestion: copilot.suggestion().map(str::to_owned),
        install_command: server::install_line(&server::install_folder()),
    };
    let current = world.resource::<CopilotReport>();
    if current.state != report.state
        || current.user != report.user
        || current.server != report.server
        || current.suggestion != report.suggestion
        || current.install_command != report.install_command
    {
        *world.resource_mut::<CopilotReport>() = report;
    }
}

/// Wake the app in `after`, so a frame runs then (a pause in typing has
/// gone by) even with no input.
pub(crate) fn wake_after(world: &World, after: std::time::Duration) {
    if let Some(waker) = world.get_resource::<bedtime_ui::UiWaker>() {
        let waker = waker.clone();
        let _ = std::thread::Builder::new()
            .name("copilot-wake".into())
            .spawn(move || {
                std::thread::sleep(after);
                waker.wake();
            });
    }
}
