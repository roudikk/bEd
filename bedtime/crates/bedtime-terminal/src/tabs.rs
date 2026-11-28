//! A terminal's tab: Rename Terminal (its own title instead of what's
//! running) and Split Terminal (another shell beside it, in the same
//! folder), from the tab's context menu or the actions.
use crate::TerminalPanel;
use bedtime_ui::{
    UiContext, egui,
    layouts::{ModalAppExt as _, TabMenu, TabMenuItem},
};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, Handler,
};
use bevy::prelude::*;

pub struct RenameTerminal;
impl Action for RenameTerminal {
    const KEY: &'static str = "terminal.rename";
    const LABEL: &'static str = "Rename Terminal…";
}

pub struct SplitTerminal;
impl Action for SplitTerminal {
    const KEY: &'static str = "terminal.split";
    const LABEL: &'static str = "Split Terminal";
}

/// The terminal being renamed, and what's typed.
#[derive(Resource, Default)]
struct Renaming {
    panel: Option<Entity>,
    text: String,
    surface: Option<Entity>,
    focused: bool,
}

pub(crate) fn install(app: &mut App) {
    let terminal = |world: &World, panel: Option<Entity>| {
        panel.is_some_and(|panel| world.get::<TerminalPanel>(panel).is_some())
    };
    app.init_resource::<Renaming>()
        .add_action_handler::<RenameTerminal>(
            Handler::new(|world, invocation: ActionInvocation| {
                start_rename(world, invocation.entity.ok_or("No terminal is focused")?);
                Ok(())
            })
            .available_when(terminal),
        )
        .add_action_handler::<SplitTerminal>(
            Handler::new(|world, invocation: ActionInvocation| {
                split(world, invocation.entity.ok_or("No terminal is focused")?)
            })
            .available_when(terminal),
        )
        .add_modal(draw);
    let mut menu = app.world_mut().get_resource_or_init::<TabMenu>();
    menu.0.push(TabMenuItem {
        label: |world, panel| world.get::<TerminalPanel>(panel).map(|_| "Rename Terminal…".to_owned()),
        run: start_rename,
    });
    menu.0.push(TabMenuItem {
        label: |world, panel| world.get::<TerminalPanel>(panel).map(|_| "Split Terminal".to_owned()),
        run: |world, panel| {
            if let Err(error) = split(world, panel) {
                world
                    .bedtime_mut()
                    .notify(bedtime_workbench::Notification::warning(error));
            }
        },
    });
}

fn start_rename(world: &mut World, panel: Entity) {
    let Some(current) = world.get::<bedtime_ui::layouts::PanelInstance>(panel).map(|p| p.title.clone())
    else {
        return;
    };
    *world.resource_mut::<Renaming>() = Renaming {
        panel: Some(panel),
        text: current,
        surface: None,
        focused: false,
    };
}

/// Another terminal beside `panel` (its area split in two), in its folder.
fn split(world: &mut World, panel: Entity) -> ActionResult {
    let terminal = world.get::<TerminalPanel>(panel).ok_or("No terminal is focused")?;
    let folder = terminal.options.working_directory.clone();
    let area = world
        .get::<bedtime_workbench::InArea>(panel)
        .map(|area| area.0)
        .ok_or("The terminal isn't in an area")?;
    let beside = world
        .bedtime_mut()
        .layouts_mut()
        .split_in_two(area)
        .unwrap_or(area);
    let mut new = TerminalPanel::default();
    new.options.working_directory = folder;
    world.spawn((new, bedtime_workbench::Place::in_area(beside)));
    world.flush();
    Ok(())
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let Some(panel) = world.resource::<Renaming>().panel else {
        return false;
    };
    {
        let mut state = world.resource_mut::<Renaming>();
        if *state.surface.get_or_insert(context.surface) != context.surface {
            return false;
        }
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("rename-terminal", context.surface));
    let mut done = None;
    let mut cancel = false;
    let shown = egui::Modal::new(id).show(&ctx, |ui| {
        ui.set_width(320.0);
        ui.label(egui::RichText::new("Rename Terminal").strong());
        let mut state = world.resource_mut::<Renaming>();
        let field = ui.add(
            egui::TextEdit::singleline(&mut state.text)
                .desired_width(f32::INFINITY)
                .hint_text("Its tab's title (empty: what's running)"),
        );
        if !state.focused {
            state.focused = true;
            field.request_focus();
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            if ui.button("Rename").clicked() || enter {
                done = Some(state.text.trim().to_owned());
            }
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
    });
    if shown.should_close() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        cancel = true;
    }
    if let Some(title) = done {
        if let Some(mut terminal) = world.get_mut::<TerminalPanel>(panel) {
            terminal.set_title((!title.is_empty()).then_some(title));
        }
        cancel = true;
    }
    if cancel {
        world.resource_mut::<Renaming>().panel = None;
    }
    true
}
