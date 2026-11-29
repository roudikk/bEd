//! Branch Changes (Zed's branch mode): every file the current branch has
//! changed since it left a base branch (`main`), committed or not; opening
//! one shows its changes against the base inline.
use super::*;
use bedtime_ui::{UiContext, egui, theme};
use bedtime_workbench::BedtimeWorldExt as _;
#[cfg(feature = "persistence")]
use bedtime_workbench::persistence::ReflectPersist;

/// The Branch Changes panel.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
#[cfg_attr(feature = "persistence", reflect(Persist))]
pub struct BranchChangesPanel {
    /// The branch compared with; empty for the repository's main one.
    #[reflect(default)]
    pub base: String,
    #[reflect(ignore)]
    view: View,
}

impl bedtime_workbench::ShowPanel for BranchChangesPanel {
    const SHOW: &'static str = "git_branch_changes.show";
    const SHOW_LABEL: &'static str = "Branch Changes";
}

#[derive(Default)]
struct View {
    /// What the list was read for: the base and the session's refresh.
    read_for: Option<(String, u64)>,
    branches: Vec<String>,
    /// The base the list is against, as chosen or found.
    base: String,
    /// Where the branch left the base.
    merge_base: Option<String>,
    files: Vec<(char, String)>,
    error: Option<String>,
    selected: Option<String>,
}

/// Run git in `root`, its output as text.
fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let canceled = Arc::new(AtomicBool::new(false));
    crate::process::git(root, args, None, &canceled)
        .and_then(|run| run.checked())
        .map(|run| String::from_utf8_lossy(&run.stdout).into_owned())
        .map_err(|error| error.to_string())
}

/// The branches to compare with, and the one to start with: `main`,
/// `master`, or the remote's default.
fn branches(root: &Path) -> (Vec<String>, String) {
    let listed = git(root, &["for-each-ref", "--format=%(refname:short)", "refs/heads", "refs/remotes"])
        .unwrap_or_default();
    let branches: Vec<String> = listed
        .lines()
        .filter(|name| !name.is_empty() && !name.ends_with("/HEAD"))
        .map(str::to_owned)
        .collect();
    let default = ["main", "master", "origin/main", "origin/master", "develop"]
        .into_iter()
        .find(|name| branches.iter().any(|branch| branch == name))
        .map(str::to_owned)
        .or_else(|| branches.first().cloned())
        .unwrap_or_default();
    (branches, default)
}

/// The files changed since the branch left `base`: committed, staged,
/// unstaged and new.
fn read(root: &Path, base: &str) -> Result<(String, Vec<(char, String)>), String> {
    if base.is_empty() || base.starts_with('-') {
        return Err("There's no branch to compare with".into());
    }
    let merge_base = git(root, &["merge-base", base, "HEAD"])?.trim().to_owned();
    let changed = git(root, &["diff", "--name-status", "-z", "--no-renames", &merge_base, "--"])?;
    let mut fields = changed.split('\0').filter(|field| !field.is_empty());
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        files.push((status.chars().next().unwrap_or('M'), path.to_owned()));
    }
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    files.extend(
        untracked
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(|path| ('A', path.to_owned())),
    );
    files.sort_by(|a, b| a.1.cmp(&b.1));
    files.dedup_by(|a, b| a.1 == b.1);
    Ok((merge_base, files))
}

impl Panel for BranchChangesPanel {
    const LABEL: &'static str = "Branch Changes";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let session = world
            .get_resource::<GitSession>()
            .map(|session| (session.root.clone(), session.view_epoch));
        let Some(mut state) = world.entity_mut(panel).take::<Self>() else {
            return;
        };
        let mut open = None;
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                let Some((root, epoch)) = session.clone() else {
                    ui.weak("Loading repository…");
                    return;
                };
                let view = &mut state.view;
                if view.read_for.as_ref().is_none_or(|(base, at)| *base != state.base || *at != epoch) {
                    let (branches, default) = branches(&root);
                    view.branches = branches;
                    view.base = if state.base.is_empty() { default } else { state.base.clone() };
                    match read(&root, &view.base) {
                        Ok((merge_base, files)) => {
                            view.merge_base = Some(merge_base);
                            view.files = files;
                            view.error = None;
                        }
                        Err(error) => {
                            view.merge_base = None;
                            view.files.clear();
                            view.error = Some(error);
                        }
                    }
                    view.read_for = Some((state.base.clone(), epoch));
                }
                ui.horizontal(|ui| {
                    ui.label("Changed since");
                    egui::ComboBox::from_id_salt(("branch-base", panel))
                        .selected_text(view.base.as_str())
                        .show_ui(ui, |ui| {
                            for branch in &view.branches {
                                if ui.selectable_label(*branch == view.base, branch).clicked() {
                                    state.base = branch.clone();
                                }
                            }
                        });
                });
                if !view.files.is_empty() {
                    ui.weak(match view.files.len() {
                        1 => "1 file changed".to_owned(),
                        count => format!("{count} files changed"),
                    });
                }
                ui.add_space(6.0);
                if let Some(error) = &view.error {
                    ui.colored_label(theme::color(context.theme.palette.error), error);
                    return;
                }
                if view.files.is_empty() {
                    ui.weak(format!("Nothing has changed since {}.", view.base));
                    return;
                }
                let palette = &context.theme.palette;
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    for (status, path) in &view.files {
                        let (folder, name) = match path.rsplit_once('/') {
                            Some((folder, name)) => (folder, name),
                            None => ("", path.as_str()),
                        };
                        let ink = theme::color(match status {
                            'A' => palette.success,
                            'D' => palette.error,
                            _ => palette.warning,
                        });
                        let mut job = egui::text::LayoutJob::default();
                        let font = egui::FontId::proportional(context.metrics.font_size);
                        job.append(&format!("{status}  "), 0.0, egui::TextFormat::simple(font.clone(), ink));
                        job.append(name, 0.0, egui::TextFormat::simple(font.clone(), ui.visuals().text_color()));
                        if !folder.is_empty() {
                            job.append(
                                &format!("  {folder}"),
                                0.0,
                                egui::TextFormat::simple(font, ui.visuals().weak_text_color()),
                            );
                        }
                        let selected = view.selected.as_deref() == Some(path.as_str());
                        let response = ui.add(egui::Button::selectable(selected, job).truncate());
                        if response.clicked() {
                            view.selected = Some(path.clone());
                            open = Some((*status, path.clone()));
                        }
                    }
                });
            });
        let base = state.view.merge_base.clone();
        let label = state.view.base.clone();
        let root = session.map(|(root, _)| root);
        world.entity_mut(panel).insert(state);
        if let (Some((status, path)), Some(base), Some(root)) = (open, base, root) {
            let result = open_against(world, &root, &path, status, &base, &label);
            world.bedtime_mut().notify_failure("Branch Changes", result);
        }
    }
}

/// Open `path` with its changes since `base` (a commit) inline.
fn open_against(
    world: &mut World,
    root: &Path,
    path: &str,
    status: char,
    base: &str,
    label: &str,
) -> Result<(), String> {
    if status == 'D' {
        return Err(format!("{path} was deleted since {label}"));
    }
    let file = bedtime_host::plain_path(&root.join(path));
    let panel = world.bedtime_mut().open_path(
        &file,
        bedtime_workbench::PathOptions {
            place: Some(bedtime_workbench::Placement::Largest),
            ..Default::default()
        },
    )?;
    world.flush();
    // A file the branch added compares with nothing.
    super::branches::compare_with(world, panel, base, status == 'A')
}
