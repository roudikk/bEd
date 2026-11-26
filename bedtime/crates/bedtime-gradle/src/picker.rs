//! Run…: the build's targets in a picker, as the command palette lists
//! commands. One that can't run here is listed with why, and choosing it
//! says so.
use crate::{RunMemory, RunTargets, project::RunTarget};
use bedtime_ui::{
    UiContext, egui,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
};
use bedtime_workbench::{ActionResult, BedtimeWorldExt as _, Notification};
use bevy::prelude::*;

/// The Run… picker, while it's open.
#[derive(Resource, Default)]
pub struct RunPicker {
    open: Option<Open>,
}

impl RunPicker {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

struct Open {
    surface: Option<Entity>,
    state: PickerState,
    rows: Rows,
}

struct Rows {
    targets: Vec<RunTarget>,
    /// Into `targets`, best first, with the label's matched characters.
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for Rows {
    fn filter(&mut self, query: &str) {
        let mut scored: Vec<(i32, usize, Vec<usize>)> = self
            .targets
            .iter()
            .enumerate()
            .filter_map(|(index, target)| {
                picker::fuzzy(&target.label, query).map(|(score, at)| (score, index, at))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.shown = scored.into_iter().map(|(_, index, at)| (index, at)).collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        self.targets[self.shown[row].0].label.clone()
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let target = &self.targets[*index];
        let palette = &context.theme.palette;
        let muted = bedtime_ui::theme::color(palette.muted);
        let text = match target.unavailable {
            Some(_) => muted,
            None => bedtime_ui::theme::color(palette.text),
        };
        let accent = bedtime_ui::theme::color(palette.accent);
        let font = egui::FontId::proportional(context.metrics.font_size);
        // On the right: why it can't run, else its task.
        let note = target
            .unavailable
            .clone()
            .or_else(|| target.task.clone())
            .map(|note| ui.fonts_mut(|fonts| fonts.layout_no_wrap(note, font.clone(), muted)));
        let note_width = note.as_ref().map_or(0.0, |galley| galley.size().x + 16.0);
        let mut job = picker::highlighted(&target.label, matched, font, text, accent);
        job.wrap.max_width = (rect.width() - 16.0 - note_width).max(0.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let painter = ui.painter();
        painter.galley(
            egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
        if let Some(galley) = note {
            painter.galley(
                egui::pos2(
                    rect.right() - 8.0 - galley.size().x,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                muted,
            );
        }
    }
}

/// Open the picker on the focused window, the last target selected.
pub(crate) fn open(world: &mut World) -> ActionResult {
    let targets = world.resource::<RunTargets>().targets.clone();
    if targets.is_empty() {
        return Err("The build has nothing to run".into());
    }
    let last = world.resource::<RunMemory>().last.clone();
    let selected = targets
        .iter()
        .position(|target| Some(&target.id) == last.as_ref())
        .unwrap_or(0);
    let surface = world
        .query_filtered::<(Entity, &Window), With<bedtime_workbench::LayoutSurface>>()
        .iter(world)
        .find(|(_, window)| window.focused)
        .map(|(surface, _)| surface);
    world.resource_mut::<RunPicker>().open = Some(Open {
        surface,
        state: PickerState::at(selected),
        rows: Rows {
            targets,
            shown: Vec::new(),
        },
    });
    Ok(())
}

/// The modal: the picker, on its window. A chosen target runs after this
/// frame's drawing.
pub(crate) fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut picker = world.resource_mut::<RunPicker>();
    let Some(open) = picker.open.as_mut() else {
        return false;
    };
    if *open.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("run-picker", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(200.0, 600.0);
    let area = egui::Modal::default_area(id.with("area")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, screen.height() * 0.12),
    );
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            Picker::new(id, egui::Pos2::ZERO, width)
                .hint("Run a target")
                .empty("No matching targets")
                .show_inside(ui, context, &mut open.state, &mut open.rows)
        });
    let chosen = match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            let (index, _) = open.rows.shown[row];
            Some(open.rows.targets[index].id.clone())
        }
        Some(PickerEvent::Escaped | PickerEvent::ClickedOutside) => {
            picker.open = None;
            None
        }
        Some(PickerEvent::Moved(_)) | None => {
            if shown.should_close() {
                picker.open = None;
            }
            None
        }
    };
    if let Some(id) = chosen {
        picker.open = None;
        world.commands().queue(move |world: &mut World| {
            if let Err(error) = crate::run(world, &id) {
                world.bedtime_mut().notify(Notification::error(error));
            }
        });
    }
    true
}
