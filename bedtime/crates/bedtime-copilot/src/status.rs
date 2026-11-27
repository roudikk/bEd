//! Copilot in the status bar: GitHub's mark, with what's wrong beside it
//! when something is (not installed, not signed in, an error), its state
//! on hover, and a click for its menu: turn it off or on (everywhere, or
//! for the file's language), sign in or out, install, restart, chat.
//! Each entry is an action, so they're in the command palette too.
use crate::{Copilot, CopilotDisabledLanguages, CopilotEnabled, CopilotSettings, CopilotState, protocol, session, signin};
use bedtime_ui::BuiltinIcon;
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionId, ActionResult, BedtimeWorldExt as _, DocumentReference, Handler,
    persistence::{GlobalStore, StoreId},
    status::{GlobalStatus, StatusAppExt as _, Tone},
};
use bevy::prelude::*;

pub struct ToggleCopilot;
impl Action for ToggleCopilot {
    const KEY: &'static str = "copilot.toggle";
    const LABEL: &'static str = "Enable or Disable Copilot";
}

pub struct ToggleCopilotForLanguage;
impl Action for ToggleCopilotForLanguage {
    const KEY: &'static str = "copilot.toggle_language";
    const LABEL: &'static str = "Enable or Disable Copilot for This Language";
}

pub struct SignIn;
impl Action for SignIn {
    const KEY: &'static str = "copilot.sign_in";
    const LABEL: &'static str = "Sign In to GitHub Copilot";
}

pub struct SignOut;
impl Action for SignOut {
    const KEY: &'static str = "copilot.sign_out";
    const LABEL: &'static str = "Sign Out of GitHub Copilot";
}

pub struct InstallCopilot;
impl Action for InstallCopilot {
    const KEY: &'static str = "copilot.install";
    const LABEL: &'static str = "Install GitHub Copilot";
}

pub struct RestartCopilot;
impl Action for RestartCopilot {
    const KEY: &'static str = "copilot.restart";
    const LABEL: &'static str = "Restart GitHub Copilot";
}

fn state(world: &World) -> CopilotState {
    world.resource::<Copilot>().state.clone()
}

pub(crate) fn install(app: &mut App) {
    app.add_global_status(item)
        .add_action_handler::<ToggleCopilot>(Handler::new(|world, _| toggle(world)))
        .add_action_handler::<ToggleCopilotForLanguage>(
            Handler::new(|world, _| toggle_language(world))
                .available_when(|world, _| editor_language(world).is_some()),
        )
        .add_action_handler::<SignIn>(Handler::new(|world, _| signin::begin(world)).available_when(
            |world, _| matches!(state(world), CopilotState::NotSignedIn | CopilotState::NotAuthorized { .. }),
        ))
        .add_action_handler::<SignOut>(
            Handler::new(|world, _| signin::sign_out(world)).available_when(|world, _| {
                matches!(state(world), CopilotState::Ready { .. } | CopilotState::NotAuthorized { .. })
            }),
        )
        .add_action_handler::<InstallCopilot>(
            Handler::new(|world, _| signin::start_install(world))
                .available_when(|world, _| state(world) == CopilotState::NotInstalled),
        )
        .add_action_handler::<RestartCopilot>(
            Handler::new(|world, _| {
                session::restart(world);
                Ok(())
            })
            .available_when(|world, _| world.resource::<CopilotSettings>().enabled),
        );
}

/// The LSP language of the editor last focused, if Copilot has its file.
fn editor_language(world: &World) -> Option<&'static str> {
    let copilot = world.resource::<Copilot>();
    let panel = copilot.last_editor?;
    let document = world.get::<DocumentReference>(panel)?.document().entity();
    copilot.documents.get(&document).map(|synced| synced.language)
}

fn global() -> StoreId {
    StoreId::of::<GlobalStore>()
}

fn toggle(world: &mut World) -> ActionResult {
    let on = world.resource::<CopilotSettings>().enabled;
    world
        .bedtime_mut()
        .settings_mut()
        .set::<CopilotEnabled>(global(), !on)
}

fn toggle_language(world: &mut World) -> ActionResult {
    let language = editor_language(world).ok_or("No file is being edited")?;
    let mut off = world.resource::<CopilotSettings>().disabled_languages.clone();
    if let Some(at) = off.iter().position(|l| l == language) {
        off.remove(at);
    } else {
        off.push(language.to_owned());
    }
    world
        .bedtime_mut()
        .settings_mut()
        .set::<CopilotDisabledLanguages>(global(), off.join(", "))
}

/// The status bar item.
fn item(world: &World, status: &mut GlobalStatus) {
    let Some(copilot) = world.get_resource::<Copilot>() else {
        return;
    };
    let settings = world.resource::<CopilotSettings>();
    let state = &copilot.state;
    status.icon(BuiltinIcon::Github);
    // Beside the mark, only what needs doing.
    match state {
        CopilotState::NotInstalled => {
            status.text("Not installed").tone(Tone::Warning);
        }
        CopilotState::NotSignedIn => {
            status.text("Sign in").tone(Tone::Warning);
        }
        CopilotState::Error(_) => {
            status.text("Copilot").tone(Tone::Error);
        }
        CopilotState::Disabled => {
            status.tone(Tone::Weak);
        }
        _ => {}
    }
    status.heading("GitHub Copilot");
    let row = status.row("Status", state.label());
    match state {
        CopilotState::Starting | CopilotState::SigningIn | CopilotState::Installing => {
            row.tone(Tone::Weak).busy();
            status.refresh_after(std::time::Duration::from_millis(250));
        }
        CopilotState::Error(_) => {
            row.tone(Tone::Error);
        }
        CopilotState::NotInstalled | CopilotState::NotSignedIn | CopilotState::NotAuthorized { .. } => {
            row.tone(Tone::Warning);
        }
        _ => {}
    }
    if let CopilotState::Error(error) = state {
        status.row("Error", error.clone()).tone(Tone::Error);
    }
    if let CopilotState::Ready { user } | CopilotState::NotAuthorized { user } = state
        && !user.is_empty()
    {
        status.row("Account", user.clone());
    }
    if let Some(health) = &copilot.health
        && !health.message.is_empty()
        && health.kind != protocol::HealthKind::Normal
    {
        status.row("Server says", health.message.clone()).tone(match health.kind {
            protocol::HealthKind::Error => Tone::Error,
            protocol::HealthKind::Warning => Tone::Warning,
            _ => Tone::Weak,
        });
    }
    match &copilot.located {
        Some(located) => {
            status.row("Server", located.program.display().to_string()).tone(Tone::Weak);
        }
        None if *state == CopilotState::NotInstalled => {
            status
                .row("Install runs", crate::server::install_line(&crate::server::install_folder()))
                .tone(Tone::Weak);
        }
        None => {}
    }
    let language = editor_language(world);
    if let Some(language) = language
        && !settings.suggests_in(language)
        && settings.enabled
    {
        status.row("Off for", language).tone(Tone::Weak);
    }

    // The menu.
    let id = ActionId::of::<ToggleCopilot>;
    status.menu_item(if settings.enabled { "Disable Copilot" } else { "Enable Copilot" }, id());
    if let Some(language) = language {
        let label = if settings.disabled_languages.iter().any(|l| l == language) {
            format!("Enable Copilot for {language}")
        } else {
            format!("Disable Copilot for {language}")
        };
        status
            .menu_item(label, ActionId::of::<ToggleCopilotForLanguage>())
            .enabled(settings.enabled);
    }
    match state {
        CopilotState::NotInstalled => {
            status.menu_item("Install Copilot…", ActionId::of::<InstallCopilot>());
        }
        CopilotState::NotSignedIn | CopilotState::NotAuthorized { .. } => {
            status.menu_item("Sign In to GitHub…", ActionId::of::<SignIn>());
        }
        _ => {}
    }
    if matches!(state, CopilotState::Ready { .. } | CopilotState::NotAuthorized { .. }) {
        status.menu_item("Sign Out", ActionId::of::<SignOut>());
    }
    if matches!(state, CopilotState::Ready { .. }) {
        status.menu_item("Open Copilot Chat", ActionId::of::<crate::chat::OpenChat>());
    }
    if settings.enabled {
        status.menu_item("Restart Copilot", ActionId::of::<RestartCopilot>());
    }
}
