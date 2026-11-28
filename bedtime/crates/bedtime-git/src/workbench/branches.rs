//! The branch switcher (IntelliJ's, from the status bar's branch): the
//! local branches, the current one marked; type to filter, Enter checks one
//! out; New Branch, Rename and Delete for the one selected.
use super::{Asked, GitSession};
use crate::Operation;
use bedtime_ui::{
    UiContext, egui,
    layouts::ModalAppExt as _,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
    theme::color,
};
use bedtime_workbench::{Action, ActionAppExt as _, ActionInvocation, ActionResult, Handler};
use bevy::prelude::*;

pub struct ShowBranches;
impl Action for ShowBranches {
    const KEY: &'static str = "git.branches";
    const LABEL: &'static str = "Branches…";
}

#[derive(Resource, Default)]
struct Switcher {
    open: bool,
    state: PickerState,
    rows: Rows,
    /// Typing a name: for a new branch (from the current), or renaming.
    naming: Option<Naming>,
    /// Asked to delete this one: shown again to confirm.
    deleting: Option<String>,
    surface: Option<Entity>,
}

#[derive(Clone)]
enum Naming {
    New(String),
    Rename { from: String, to: String },
}

#[derive(Default)]
struct Rows {
    current: String,
    branches: Vec<String>,
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for Rows {
    fn filter(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.shown = (0..self.branches.len()).map(|i| (i, Vec::new())).collect();
            return;
        }
        let query = picker::FuzzyQuery::new(query);
        let mut scored: Vec<(i32, usize, Vec<usize>)> = self
            .branches
            .iter()
            .enumerate()
            .filter_map(|(index, name)| query.score(name).map(|(score, at)| (score, index, at)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.shown = scored.into_iter().map(|(_, index, at)| (index, at)).collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        self.branches[self.shown[row].0].clone()
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let name = &self.branches[*index];
        let palette = &context.theme.palette;
        let (text, accent, muted) = (color(palette.text), color(palette.accent), color(palette.muted));
        let current = *name == self.current;
        let side = 16.0;
        context.frame(ui).icon_tinted(
            bedtime_ui::BuiltinIcon::GitBranch,
            [rect.left() + 8.0, rect.center().y - side / 2.0],
            side,
            if current { accent } else { muted },
        );
        let font = egui::FontId::proportional(context.metrics.font_size);
        let mut job = picker::highlighted(name, matched, font.clone(), text, accent);
        if current {
            job.append("  current", 0.0, egui::TextFormat::simple(font, muted));
        }
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        ui.painter().galley(
            egui::pos2(rect.left() + 8.0 + side + 8.0, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<Switcher>()
        .add_action_handler::<ShowBranches>(Handler::new(open))
        .add_modal(draw);
}

fn open(world: &mut World, _: ActionInvocation) -> ActionResult {
    let view = world
        .get_resource::<GitSession>()
        .and_then(|session| session.view.clone())
        .ok_or("No Git repository is open")?;
    let mut branches = view.status.branches.clone();
    // The current one first, as IntelliJ lists them.
    branches.sort_by_key(|name| (*name != view.status.branch, name.clone()));
    let mut switcher = world.resource_mut::<Switcher>();
    switcher.rows = Rows {
        current: view.status.branch.clone(),
        branches,
        shown: Vec::new(),
    };
    switcher.rows.filter("");
    switcher.state = PickerState::at(usize::from(switcher.rows.len() > 1));
    switcher.naming = None;
    switcher.deleting = None;
    switcher.open = true;
    switcher.surface = None;
    Ok(())
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut switcher = world.resource_mut::<Switcher>();
    if !switcher.open {
        return false;
    }
    if *switcher.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("git-branches", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(260.0, 520.0);
    let area = egui::Modal::default_area(id.with("area"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.1));
    let state = &mut *switcher;
    let selected = state
        .rows
        .shown
        .get(state.state.selected)
        .map(|(index, _)| state.rows.branches[*index].clone());
    let mut operation = None;
    let mut close = false;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.label(egui::RichText::new("Branches").strong());
            ui.add_space(4.0);
            if let Some(naming) = &mut state.naming {
                let (title, name) = match naming {
                    Naming::New(name) => ("New branch from the current one".to_owned(), name),
                    Naming::Rename { from, to } => (format!("Rename {from}"), to),
                };
                ui.weak(title);
                let field = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                field.request_focus();
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ok = !name.trim().is_empty() && !name.contains(char::is_whitespace);
                let (confirmed, cancelled) = ui
                    .horizontal(|ui| {
                        let confirmed = ui.add_enabled(ok, egui::Button::new("OK")).clicked() || ok && enter;
                        (confirmed, ui.button("Cancel").clicked())
                    })
                    .inner;
                if confirmed {
                    operation = Some(match naming.clone() {
                        Naming::New(name) => Operation::CreateBranch { name: name.trim().to_owned() },
                        Naming::Rename { from, to } => Operation::RenameBranch { from, to: to.trim().to_owned() },
                    });
                    close = true;
                }
                if cancelled {
                    state.naming = None;
                }
                return None;
            }
            if let Some(name) = state.deleting.clone() {
                ui.label(format!("Delete branch {name}?"));
                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        operation = Some(Operation::DeleteBranch { name: name.clone(), force: false });
                        close = true;
                    }
                    if ui.button("Force Delete (not merged)").clicked() {
                        operation = Some(Operation::DeleteBranch { name: name.clone(), force: true });
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        state.deleting = None;
                    }
                });
                return None;
            }
            let event = Picker::new(id, egui::Pos2::ZERO, width)
                .hint("Type to filter; Enter checks out")
                .empty("No branches")
                .show_inside(ui, context, &mut state.state, &mut state.rows);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("New Branch…").clicked() {
                    state.naming = Some(Naming::New(String::new()));
                }
                if let Some(name) = &selected {
                    if ui.button("Rename…").clicked() {
                        state.naming = Some(Naming::Rename { from: name.clone(), to: name.clone() });
                    }
                    if ui
                        .add_enabled(*name != state.rows.current, egui::Button::new("Delete…"))
                        .clicked()
                    {
                        state.deleting = Some(name.clone());
                    }
                }
            });
            event
        });
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            if let Some((index, _)) = state.rows.shown.get(row) {
                let name = state.rows.branches[*index].clone();
                if name != state.rows.current {
                    operation = Some(Operation::SwitchBranch { name });
                }
            }
            close = true;
        }
        Some(PickerEvent::Escaped | PickerEvent::ClickedOutside) => close = true,
        _ => {
            if state.naming.is_some() || state.deleting.is_some() {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    state.naming = None;
                    state.deleting = None;
                }
            } else {
                close |= shown.should_close();
            }
        }
    }
    if close {
        state.open = false;
    }
    if let Some(operation) = operation {
        world.get_resource_or_init::<Asked>().0.push(operation);
    }
    true
}
