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

/// The focused editor's text against its file on a branch, inline as a Git
/// diff (IntelliJ's Compare with Branch); again to stop.
pub struct CompareWithBranch;
impl Action for CompareWithBranch {
    const KEY: &'static str = "git.compare_with_branch";
    const LABEL: &'static str = "Compare with Branch…";
}

/// On an editor comparing with a branch: which.
#[derive(Component)]
struct ComparingBranch;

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
    /// Choosing compares this editor with the branch, rather than checking
    /// it out.
    comparing: Option<Entity>,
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
        .add_action_handler::<CompareWithBranch>(
            Handler::new(compare_with_branch).available_when(|world, panel| {
                panel.is_some_and(|panel| {
                    world.get::<bedtime_code::EditorPanel>(panel).is_some()
                        && world.get::<bedtime_workbench::DocumentReference>(panel).is_some()
                })
            }),
        )
        .add_modal(draw);
}

fn compare_with_branch(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No editor is focused")?;
    if world.get::<ComparingBranch>(panel).is_some() {
        world
            .entity_mut(panel)
            .remove::<(ComparingBranch, bedtime_code::TransientComparison, bedtime_code::EditorComparison)>();
        return Ok(());
    }
    if world.get::<bedtime_code::EditorComparison>(panel).is_some() {
        return Err("This editor is already showing a comparison".into());
    }
    // Asked of Git itself: the session's status may not be read yet.
    let root = repository_root(world).ok_or("No Git repository is open")?;
    let canceled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listed = crate::process::git(
        &root,
        &["for-each-ref", "--format=%(HEAD)%(refname:short)", "refs/heads", "refs/remotes"],
        None,
        &canceled,
    )
    .and_then(|run| run.checked())
    .map_err(|error| error.to_string())?;
    let mut current = String::new();
    let mut branches = Vec::new();
    for line in String::from_utf8_lossy(&listed.stdout).lines() {
        let (head, name) = line.split_at(1.min(line.len()));
        if name.is_empty() || name.ends_with("/HEAD") {
            continue;
        }
        if head == "*" {
            current = name.to_owned();
        }
        branches.push(name.to_owned());
    }
    // The current one first (its committed text), then the others.
    branches.sort_by_key(|name| (*name != current, name.contains('/'), name.clone()));
    let mut switcher = world.resource_mut::<Switcher>();
    switcher.rows = Rows {
        current,
        branches,
        shown: Vec::new(),
    };
    switcher.rows.filter("");
    switcher.state = PickerState::at(0);
    switcher.naming = None;
    switcher.deleting = None;
    switcher.open = true;
    switcher.surface = None;
    switcher.comparing = Some(panel);
    Ok(())
}

/// The repository's folder: the session's, or the workspace's.
fn repository_root(world: &World) -> Option<std::path::PathBuf> {
    world
        .get_resource::<GitSession>()
        .map(|session| session.root.clone())
        .or_else(|| world.get_resource::<bedtime_workbench::Root>().map(|root| root.0.clone()))
}

/// Compare `panel`'s editor with its file as `branch` has it.
fn compare(world: &mut World, panel: Entity, branch: &str) -> Result<(), String> {
    compare_with(world, panel, branch, false)
}

/// Compare `panel`'s editor with its file as `reference` (a branch, a
/// commit) has it; one it doesn't have compares with nothing when
/// `missing_is_empty`, else it's an error.
pub(super) fn compare_with(
    world: &mut World,
    panel: Entity,
    branch: &str,
    missing_is_empty: bool,
) -> Result<(), String> {
    use bedtime_workbench::BedtimeWorldExt as _;
    // Already comparing (with something else): this comparison instead.
    if world.get::<ComparingBranch>(panel).is_some() {
        world
            .entity_mut(panel)
            .remove::<(ComparingBranch, bedtime_code::TransientComparison, bedtime_code::EditorComparison)>();
    }
    let root = repository_root(world).ok_or("No Git repository is open")?;
    let document = world
        .get::<bedtime_workbench::DocumentReference>(panel)
        .map(bedtime_workbench::DocumentReference::document)
        .ok_or("The editor closed")?;
    let file = world.bedtime().document_file(document).ok_or("The editor has no file")?;
    let relative = bedtime_host::plain_path(&file)
        .strip_prefix(bedtime_host::plain_path(&root))
        .map_err(|_| "It isn't in the repository's folder".to_owned())?
        .to_string_lossy()
        .replace('\\', "/");
    let canceled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bytes = match crate::history::file_at_ref(&root, branch, &relative, &canceled) {
        Ok(bytes) => bytes,
        Err(_) if missing_is_empty => Vec::new(),
        Err(_) => return Err(format!("{relative} isn't on {branch}")),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // In the document's line endings, as Git may check them out otherwise.
    let crlf = world
        .bedtime()
        .cast_document::<bedtime_document::TextBuffer>(document)
        .ok()
        .and_then(|handle| world.bedtime().read_document(handle).ok().map(|t| t.to_string().contains("\r\n")))
        // Just opened, the editor's text may not be read yet: the file's.
        .unwrap_or_else(|| std::fs::read(&file).is_ok_and(|bytes| bytes.windows(2).any(|pair| pair == b"\r\n")));
    let text = text.replace("\r\n", "\n");
    let text = if crlf { text.replace('\n', "\r\n") } else { text };
    let identity = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("branch", branch, &text).hash(&mut hasher);
        hasher.finish()
    };
    world.entity_mut(panel).insert((
        ComparingBranch,
        bedtime_code::TransientComparison,
        bedtime_code::EditorComparison {
            comparison: bedtime_code::editor::diff::Comparison::new(
                identity,
                bedtime_document::TextBuffer::from(text.as_str()),
            ),
            actions: Vec::new(),
        },
    ));
    Ok(())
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
    switcher.comparing = None;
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
            let comparing = state.comparing.is_some();
            ui.label(
                egui::RichText::new(if comparing { "Compare with Branch" } else { "Branches" }).strong(),
            );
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
                .hint(if comparing {
                    "Type to filter; Enter compares the file with it"
                } else {
                    "Type to filter; Enter checks out"
                })
                .empty("No branches")
                .show_inside(ui, context, &mut state.state, &mut state.rows);
            if comparing {
                return event;
            }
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
    let mut comparison = None;
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            if let Some((index, _)) = state.rows.shown.get(row) {
                let name = state.rows.branches[*index].clone();
                if let Some(panel) = state.comparing {
                    comparison = Some((panel, name));
                } else if name != state.rows.current {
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
        state.comparing = None;
    }
    if let Some(operation) = operation {
        world.get_resource_or_init::<Asked>().0.push(operation);
    }
    if let Some((panel, branch)) = comparison
        && let Err(error) = compare(world, panel, &branch)
    {
        use bedtime_workbench::BedtimeWorldExt as _;
        world
            .bedtime_mut()
            .notify(bedtime_workbench::Notification::warning(error));
    }
    true
}
