//! Problems: every open file's diagnostics in one place, as IntelliJ's and
//! VS Code's Problems views: grouped by file (errors first), filtered by
//! severity; a click opens the file at the problem.
use crate::editor::{DiagnosticSeverity, TextBuffer};
use crate::lsp::DocumentServer;
use bedtime_ui::{UiContext, egui, theme::color};
use bedtime_workbench::PanelsAppExt as _;
use bedtime_workbench::{BedtimeWorldExt, Panel, PathOptions, Root};
use bevy::prelude::*;
use std::path::PathBuf;

impl bedtime_workbench::ShowPanel for ProblemsPanel {
    const SHOW: &'static str = "code.problems";
}

pub(crate) fn install(app: &mut App) {
    app.register_type::<ProblemsPanel>()
        .add_panel::<ProblemsPanel>()
        .add_systems(Update, open_chosen);
}

/// The Problems panel; which severities show is kept with it.
#[bedtime_ui::panel]
#[derive(Reflect)]
#[reflect(Component, Default)]
pub struct ProblemsPanel {
    pub errors: bool,
    pub warnings: bool,
    pub others: bool,
    #[reflect(ignore)]
    chosen: Option<(PathBuf, u32, u32)>,
    #[reflect(ignore)]
    folded: std::collections::HashSet<PathBuf>,
}

impl Default for ProblemsPanel {
    fn default() -> Self {
        Self {
            errors: true,
            warnings: true,
            others: false,
            chosen: None,
            folded: Default::default(),
        }
    }
}

/// A problem as listed: where, how bad, what.
struct Problem {
    line: u32,
    column: u32,
    severity: DiagnosticSeverity,
    message: String,
}

/// Each open file's problems, worst files first.
fn gather(world: &World) -> Vec<(PathBuf, Vec<Problem>)> {
    let mut files: Vec<(PathBuf, Vec<Problem>)> = Vec::new();
    let documents: Vec<(Entity, PathBuf)> = world
        .iter_entities()
        .filter_map(|entity| {
            let server = entity.get::<DocumentServer>()?;
            Some((entity.id(), server.file.clone()))
        })
        .collect();
    for (entity, file) in documents {
        let Some(diagnostics) = world
            .get::<DocumentServer>(entity)
            .and_then(|server| server.diagnostics.clone())
        else {
            continue;
        };
        if diagnostics.items().is_empty() {
            continue;
        }
        let workbench = world.bedtime();
        let text = workbench
            .document_ids()
            .into_iter()
            .find(|id| id.entity() == entity)
            .and_then(|id| workbench.cast_document::<TextBuffer>(id).ok())
            .and_then(|handle| workbench.read_document(handle).ok().cloned());
        let problems = diagnostics
            .items()
            .iter()
            .map(|d| {
                let (line, column) = text.as_ref().map_or((0, 0), |text| {
                    let at = d.range.start.min(text.len());
                    let line = text.line_of(at);
                    (line as u32, text.range_text(text.line_start(line)..at).chars().count() as u32)
                });
                Problem {
                    line,
                    column,
                    severity: d.severity,
                    message: d.message.to_string(),
                }
            })
            .collect();
        files.push((file, problems));
    }
    let worst = |problems: &[Problem]| problems.iter().map(|p| p.severity as u8).min().unwrap_or(9);
    files.sort_by(|a, b| worst(&a.1).cmp(&worst(&b.1)).then(a.0.cmp(&b.0)));
    files
}

impl Panel for ProblemsPanel {
    const LABEL: &'static str = "Problems";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let files = gather(world);
        let root = world.get_resource::<Root>().map(|root| root.0.clone());
        let Some(mut state) = world.get_mut::<ProblemsPanel>(panel) else {
            return;
        };
        let palette = &context.theme.palette;
        let ink = |severity: DiagnosticSeverity| match severity {
            DiagnosticSeverity::Error => color(palette.error),
            DiagnosticSeverity::Warning => color(palette.warning),
            _ => color(palette.muted),
        };
        let shows = |state: &ProblemsPanel, severity: DiagnosticSeverity| match severity {
            DiagnosticSeverity::Error => state.errors,
            DiagnosticSeverity::Warning => state.warnings,
            _ => state.others,
        };
        let count = |severity: DiagnosticSeverity| {
            files
                .iter()
                .flat_map(|(_, problems)| problems)
                .filter(|p| p.severity == severity)
                .count()
        };
        let (errors, warnings) = (count(DiagnosticSeverity::Error), count(DiagnosticSeverity::Warning));
        let others = files.iter().map(|(_, p)| p.len()).sum::<usize>() - errors - warnings;
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut state.errors, format!("{errors} errors"));
                    ui.toggle_value(&mut state.warnings, format!("{warnings} warnings"));
                    ui.toggle_value(&mut state.others, format!("{others} other"));
                    ui.weak("· open files");
                });
            });
        ui.separator();
        if files.is_empty() {
            ui.centered_and_justified(|ui| ui.weak("No problems in the open files"));
            return;
        }
        let mut chosen = None;
        let mut toggle = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (file, problems) in &files {
                let shown: Vec<&Problem> = problems.iter().filter(|p| shows(&state, p.severity)).collect();
                if shown.is_empty() {
                    continue;
                }
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let folder = root
                    .as_ref()
                    .and_then(|root| file.parent()?.strip_prefix(root).ok())
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let folded = state.folded.contains(file);
                let header = ui.horizontal(|ui| {
                    ui.label(if folded { "▸" } else { "▾" });
                    ui.label(egui::RichText::new(name.as_ref()).strong());
                    ui.weak(format!("{}  {folder}", shown.len()));
                });
                let header = ui.interact(header.response.rect, ui.id().with(("file", file)), egui::Sense::click());
                if header.clicked() {
                    toggle = Some(file.clone());
                }
                if folded {
                    continue;
                }
                for problem in shown {
                    let row = ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.colored_label(
                            ink(problem.severity),
                            match problem.severity {
                                DiagnosticSeverity::Error => "■",
                                DiagnosticSeverity::Warning => "▲",
                                _ => "●",
                            },
                        );
                        ui.add(
                            egui::Label::new(problem.message.lines().next().unwrap_or_default())
                                .truncate(),
                        );
                        ui.weak(format!(":{}", problem.line + 1));
                    });
                    let response = ui
                        .interact(row.response.rect, ui.id().with(("problem", file, problem.line, problem.column)), egui::Sense::click())
                        .on_hover_text(&problem.message);
                    if response.hovered() {
                        ui.painter().rect_filled(
                            row.response.rect,
                            3.0,
                            ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.4),
                        );
                    }
                    if response.clicked() {
                        chosen = Some((file.clone(), problem.line, problem.column));
                    }
                }
            }
        });
        if let Some(file) = toggle
            && !state.folded.remove(&file)
        {
            state.folded.insert(file);
        }
        if chosen.is_some() {
            state.chosen = chosen;
        }
    }
}

/// Open the problem clicked (in `Update`: opening can close panels).
fn open_chosen(world: &mut World) {
    let chosen: Vec<(PathBuf, u32, u32)> = world
        .query::<&mut ProblemsPanel>()
        .iter_mut(world)
        .filter_map(|mut panel| panel.chosen.take())
        .collect();
    for (file, line, column) in chosen {
        let options = PathOptions {
            line: Some((line, column)),
            ..default()
        };
        let _ = world.bedtime_mut().open_path(&file, options);
    }
}
