//! Signing in to GitHub, and installing the server. Signing in is GitHub's
//! device flow, as every editor's Copilot does it: the server hands out a
//! code, you enter it at github.com/login/device in your browser, and the
//! server learns you have. bEd never sees a password or token: it shows
//! the code (with Copy, and Open GitHub to go there) and waits.
//!
//! Servers of different ages do it differently: a newer one answers
//! `signIn` with the code and a command that finishes when you've entered
//! it; an older one answers `signInInitiate`, and `signInConfirm` finishes.
//! Both are waited on the same way.
//!
//! Install runs npm in a terminal panel (`server::install_command`), into
//! bEd's own servers folder; when it's done, the server is looked for again.
use crate::{
    Asked, Copilot, CopilotState,
    protocol::{self, Auth, SignIn},
    server, session,
};
use bedtime_terminal::TerminalPanel;
use bedtime_ui::{LinksWorldExt as _, UiContext, egui, layouts::ModalAppExt as _};
use bedtime_workbench::{ActionResult, BedtimeWorldExt as _, Notification, Placement};
use bevy::prelude::*;
use serde_json::{Value, json};

/// The code to enter, while waiting for it to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub user_code: String,
    pub verification_uri: String,
    /// Copy was pressed (it says so).
    pub copied: bool,
}

pub(crate) fn install(app: &mut App) {
    app.add_modal(draw);
}

/// Start signing in.
pub fn begin(world: &mut World) -> ActionResult {
    let mut copilot = world.resource_mut::<Copilot>();
    if !copilot.initialized {
        return Err("Copilot isn't running".into());
    }
    copilot.request("signIn", json!({}), Asked::SignIn { older: false });
    Ok(())
}

/// The server answered starting to sign in.
pub(crate) fn started(world: &mut World, answer: &Value) {
    match protocol::sign_in(answer) {
        SignIn::AlreadySignedIn { user } => finished(world, Auth::SignedIn { user }),
        SignIn::DeviceFlow {
            user_code,
            verification_uri,
            command,
        } => {
            let mut copilot = world.resource_mut::<Copilot>();
            copilot.state = CopilotState::SigningIn;
            copilot.sign_in = Some(Prompt {
                user_code: user_code.clone(),
                verification_uri,
                copied: false,
            });
            // Both wait until the code's been entered (or it expires).
            match command {
                Some(command) => copilot.request(
                    "workspace/executeCommand",
                    protocol::execute(&command),
                    Asked::FinishSignIn,
                ),
                None => copilot.request(
                    "signInConfirm",
                    json!({ "userCode": user_code }),
                    Asked::FinishSignIn,
                ),
            };
        }
        SignIn::Failed(message) => failed(world, &message),
    }
}

/// Signing in ended: how the account stands now.
pub(crate) fn finished(world: &mut World, auth: Auth) {
    let state = session::signed_in_state(auth);
    let message = match &state {
        CopilotState::Ready { user } if !user.is_empty() => Some(format!("Signed in to GitHub as {user}")),
        CopilotState::Ready { .. } => Some("Signed in to GitHub".to_owned()),
        CopilotState::NotAuthorized { user } => {
            Some(format!("{user} is signed in, but has no GitHub Copilot"))
        }
        _ => None,
    };
    let mut copilot = world.resource_mut::<Copilot>();
    copilot.sign_in = None;
    copilot.state = state;
    if let Some(message) = message {
        world.bedtime_mut().notify(Notification::info(message));
    }
}

pub(crate) fn failed(world: &mut World, message: &str) {
    let mut copilot = world.resource_mut::<Copilot>();
    copilot.sign_in = None;
    if copilot.initialized {
        copilot.state = CopilotState::NotSignedIn;
    }
    world
        .bedtime_mut()
        .notify(Notification::warning(format!("Copilot sign-in: {message}")));
}

pub fn sign_out(world: &mut World) -> ActionResult {
    let mut copilot = world.resource_mut::<Copilot>();
    if !copilot.initialized {
        return Err("Copilot isn't running".into());
    }
    copilot.request("signOut", json!({}), Asked::SignOut);
    Ok(())
}

/// Install the server with npm, in a terminal panel.
pub fn start_install(world: &mut World) -> ActionResult {
    let folder = server::install_folder();
    std::fs::create_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let (program, args) = server::install_command(&folder);
    let terminal = TerminalPanel::command("Install Copilot", program, args, folder);
    let panel = world.bedtime_mut().open_panel_at(terminal, Placement::Largest)?;
    let mut copilot = world.resource_mut::<Copilot>();
    copilot.installing = Some(panel);
    copilot.state = CopilotState::Installing;
    Ok(())
}

/// Whether the install's terminal is still at it.
pub(crate) fn install_running(world: &World) -> bool {
    world
        .resource::<Copilot>()
        .installing
        .and_then(|panel| world.get::<TerminalPanel>(panel))
        .is_some_and(TerminalPanel::is_running)
}

/// The code, while signing in: a modal with Copy and Open GitHub.
fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let Some(prompt) = world.resource::<Copilot>().sign_in.clone() else {
        return false;
    };
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("copilot-sign-in", context.surface));
    let mut copy = false;
    let mut open = false;
    let mut close = false;
    egui::Modal::new(id).show(&ctx, |ui| {
        let width = (ctx.content_rect().width() - 48.0).clamp(0.0, 420.0);
        ui.set_width(width);
        ui.heading("Sign in to GitHub Copilot");
        ui.add_space(4.0);
        ui.label(format!(
            "Enter this code at {} to sign in:",
            prompt.verification_uri
        ));
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&prompt.user_code)
                        .monospace()
                        .size(context.metrics.font_size * 2.0)
                        .strong(),
                )
                .selectable(true),
            );
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            copy = ui
                .button(if prompt.copied { "Copied" } else { "Copy" })
                .clicked();
            open = ui.button("Open GitHub").clicked();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Cancel").clicked();
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.weak("Waiting for GitHub…");
        });
    });
    if copy {
        ctx.copy_text(prompt.user_code.clone());
        if let Some(prompt) = &mut world.resource_mut::<Copilot>().sign_in {
            prompt.copied = true;
        }
    }
    if open {
        // Copied too, so it's ready to paste there.
        ctx.copy_text(prompt.user_code.clone());
        if let Err(error) = world.open_externally(&prompt.verification_uri) {
            world.bedtime_mut().notify(Notification::warning(error));
        }
    }
    let escape = ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if close || escape {
        let mut copilot = world.resource_mut::<Copilot>();
        copilot.sign_in = None;
        if copilot.state == CopilotState::SigningIn {
            copilot.state = CopilotState::NotSignedIn;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_flow_shows_its_code_and_waits() {
        let mut world = World::new();
        world.init_resource::<Copilot>();
        world.resource_mut::<Copilot>().initialized = true;
        started(
            &mut world,
            &json!({"userCode": "ABCD-1234", "verificationUri": "https://github.com/login/device"}),
        );
        let copilot = world.resource::<Copilot>();
        assert_eq!(copilot.state, CopilotState::SigningIn);
        assert_eq!(copilot.sign_in.as_ref().unwrap().user_code, "ABCD-1234");
    }
}
