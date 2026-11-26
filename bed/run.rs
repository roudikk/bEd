//! Running the workspace's apps (bedtime's `gradle`, for a Gradle build):
//! its plugin, and the Run controls in the titlebar's tools. A dropdown of
//! the build's run targets (choosing one runs it), and a button that runs
//! the last one again, or stops it while it runs.
use bedtime::gradle::{self, Discovery, RunTargets};
use bedtime::ui::{BuiltinIcon, Icon, UiContext, egui};
use bedtime::workbench::{Action, BedtimeWorldExt as _};
use bevy::prelude::*;

pub struct BedRunPlugin;

impl Plugin for BedRunPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(gradle::GradlePlugin)
            .init_resource::<StopIcon>();
    }
}

/// A filled square, on the button that stops a run.
#[derive(Resource)]
pub struct StopIcon(pub Handle<Icon>);

impl FromWorld for StopIcon {
    fn from_world(world: &mut World) -> Self {
        let svg = br##"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><rect x="3" y="3" width="10" height="10" rx="1.5" fill="#000"/></svg>"##;
        let icon = Icon::from_svg(svg).expect("the stop icon must be valid");
        Self(world.resource_mut::<Assets<Icon>>().add(icon))
    }
}

/// The Run controls, right to left (the button, then the dropdown), in a
/// Gradle build's workspace; nothing elsewhere.
pub fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) {
    let Some(targets) = world.get_resource::<RunTargets>() else {
        return;
    };
    if !targets.is_gradle() {
        return;
    }
    let status = targets.status.clone();
    let preparing = targets.is_preparing();
    let listed = targets.targets.clone();
    let selected = gradle::last_target(world)
        .or_else(|| listed.iter().find(|target| target.unavailable.is_none()))
        .cloned();
    let running = gradle::running(world)
        .next()
        .map(|(id, _)| id.to_owned());

    ui.add_space(6.0);
    let mut chosen = None;
    let mut stop = false;
    let mut refresh = false;
    if running.is_some() {
        let icon = world.resource::<StopIcon>().0.clone();
        let response = context.frame(ui).icon_ink_button(icon, 16.0);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Stop"));
        let label = running
            .as_deref()
            .and_then(|id| listed.iter().find(|target| target.id == id))
            .map_or_else(|| "Stop".to_owned(), |target| format!("Stop {}", target.label));
        context.frame(ui).tooltip(&response, label);
        stop = response.clicked();
    } else {
        let enabled = selected.is_some() && !preparing;
        ui.add_enabled_ui(enabled, |ui| {
            let response = context.frame(ui).icon_ink_button(BuiltinIcon::Play, 16.0);
            let tip = match (&selected, preparing) {
                (_, true) => "Looking for an Android device…".to_owned(),
                (Some(target), _) => format!("Run {}", target.label),
                (None, _) => "Nothing to run".to_owned(),
            };
            context.frame(ui).tooltip(&response, tip);
            if response.clicked() {
                chosen = selected.as_ref().map(|target| target.id.clone());
            }
        });
    }

    let text = match (&selected, &status) {
        (Some(target), _) => target.label.clone(),
        (None, Discovery::Discovering) => "Listing run targets…".to_owned(),
        (None, _) => "No run targets".to_owned(),
    };
    egui::ComboBox::from_id_salt(("run-targets", context.surface))
        .selected_text(text)
        .width(180.0)
        .height(400.0)
        .show_ui(ui, |ui| {
            ui.set_min_width(240.0);
            for target in &listed {
                let current = selected.as_ref().is_some_and(|s| s.id == target.id);
                let response = ui.add_enabled(
                    target.unavailable.is_none(),
                    egui::Button::selectable(current, &target.label),
                );
                let response = match &target.unavailable {
                    Some(reason) => response.on_disabled_hover_text(format!("Can't run: {reason}")),
                    None => response.on_hover_text(target.task.clone().unwrap_or_default()),
                };
                if response.clicked() {
                    chosen = Some(target.id.clone());
                }
            }
            match &status {
                Discovery::Discovering => {
                    ui.weak("Listing run targets…");
                }
                Discovery::Failed(error) => {
                    ui.weak(error.lines().next().unwrap_or_default());
                }
                _ if listed.is_empty() => {
                    ui.weak("The build has nothing to run");
                }
                _ => {}
            }
            ui.separator();
            if ui.button(<gradle::RefreshRunTargets as Action>::LABEL).clicked() {
                refresh = true;
            }
        });

    if chosen.is_none() && !stop && !refresh {
        return;
    }
    // After this frame's drawing.
    world.commands().queue(move |world: &mut World| {
        if stop {
            gradle::stop(world);
        }
        if refresh {
            gradle::refresh(world);
        }
        if let Some(id) = chosen {
            let result = gradle::run(world, &id);
            world.bedtime_mut().notify_failure("Couldn't run it", result);
        }
    });
}
