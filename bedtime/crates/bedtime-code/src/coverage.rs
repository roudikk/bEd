//! Test coverage, as IntelliJ shows it after Run with Coverage: each line's
//! mark in the gutter (green covered, yellow partly, red not), and a Test
//! Coverage panel listing the files with how much of each ran. A build tool
//! (Gradle's Kover) reads its report into `Coverage`.
use bedtime_ui::{UiContext, egui, theme::color};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, Handler,
    Panel, PathOptions,
};
use bevy::prelude::*;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

/// How much of a line ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCoverage {
    Covered,
    /// Some of its branches.
    Partial,
    Missed,
}

/// A file's coverage: each counted line (from 0) and how it went.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileCoverage {
    pub lines: BTreeMap<usize, LineCoverage>,
}

impl FileCoverage {
    /// Lines that ran (partly counts), and lines counted.
    pub fn counts(&self) -> (usize, usize) {
        let covered = self
            .lines
            .values()
            .filter(|line| **line != LineCoverage::Missed)
            .count();
        (covered, self.lines.len())
    }
}

/// The last coverage run's report.
#[derive(Resource, Default)]
pub struct Coverage {
    /// What ran ("Tests in 'a.b'").
    pub title: String,
    pub files: BTreeMap<PathBuf, Arc<FileCoverage>>,
    /// Marked in the editors' gutters.
    pub shown: bool,
    /// The folder paths are shown from.
    pub root: Option<PathBuf>,
}

impl Coverage {
    /// `file`'s lines, while they're shown.
    pub fn of(&self, file: &Path) -> Option<Arc<FileCoverage>> {
        if !self.shown {
            return None;
        }
        let wanted = same_file_key(file);
        self.files
            .iter()
            .find(|(path, _)| same_file_key(path) == wanted)
            .map(|(_, file)| file.clone())
    }

    /// Take a new report and show it: in the gutters and its panel.
    pub fn show(world: &mut World, title: String, root: Option<PathBuf>, files: BTreeMap<PathBuf, FileCoverage>) {
        let mut coverage = world.get_resource_or_init::<Coverage>();
        coverage.title = title;
        coverage.root = root;
        coverage.files = files.into_iter().map(|(path, file)| (path, Arc::new(file))).collect();
        coverage.shown = true;
        let open = world
            .bedtime()
            .layouts()
            .active()
            .and_then(|layout| world.bedtime().layouts().find::<CoveragePanel>(layout));
        match open {
            Some(panel) => {
                let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
            }
            None => {
                let _ = world
                    .bedtime_mut()
                    .open_panel_at(CoveragePanel, bedtime_workbench::Placement::Largest);
            }
        }
    }
}

/// `path` as compared: without Windows' `\\?\` prefix, `/` for `\`, and
/// in lower case there (its file names don't tell case apart).
fn same_file_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
    if cfg!(windows) { text.to_lowercase() } else { text }
}

/// Hide (or show again) the coverage marks in the gutters.
pub struct ToggleCoverage;
impl Action for ToggleCoverage {
    const KEY: &'static str = "code.toggle_coverage";
    const LABEL: &'static str = "Show Coverage in Editors";
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Coverage>()
        .register_type::<CoveragePanel>()
        .add_action_handler::<ToggleCoverage>(
            Handler::new(|world: &mut World, _: ActionInvocation| -> ActionResult {
                let mut coverage = world.resource_mut::<Coverage>();
                if coverage.files.is_empty() {
                    return Err("Run tests with coverage first".into());
                }
                coverage.shown = !coverage.shown;
                Ok(())
            })
            .available_when(|world, _| world.resource::<Coverage>().files.len() > 0),
        );
}

/// The colour of a line's mark, as IntelliJ's: green, amber, red.
pub fn mark_color(line: LineCoverage) -> egui::Color32 {
    match line {
        LineCoverage::Covered => egui::Color32::from_rgb(0x5f, 0xb8, 0x6a),
        LineCoverage::Partial => egui::Color32::from_rgb(0xe0, 0xb3, 0x3a),
        LineCoverage::Missed => egui::Color32::from_rgb(0xe0, 0x5a, 0x5a),
    }
}

/// JaCoCo's XML report (Kover writes one): each source file's lines, by
/// its package's folder (`com/a/b`) and its name.
pub fn parse_jacoco(xml: &str) -> Vec<(String, String, FileCoverage)> {
    let mut files = Vec::new();
    let mut package = String::new();
    let mut current: Option<(String, FileCoverage)> = None;
    let attribute = |tag: &str, name: &str| -> Option<String> {
        let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        let end = tag[at..].find('"')? + at;
        Some(tag[at..end].to_owned())
    };
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start..].find('>') else { break };
        let tag = &rest[start..start + end + 1];
        rest = &rest[start + end + 1..];
        if tag.starts_with("<package ") {
            package = attribute(tag, "name").unwrap_or_default();
        } else if tag.starts_with("<sourcefile ") {
            current = attribute(tag, "name").map(|name| (name, FileCoverage::default()));
        } else if tag.starts_with("</sourcefile") {
            if let Some((name, file)) = current.take() {
                files.push((package.clone(), name, file));
            }
        } else if tag.starts_with("<line ")
            && let Some((_, file)) = &mut current
        {
            let number = |name| attribute(tag, name).and_then(|v| v.parse::<usize>().ok());
            let (Some(nr), Some(mi), Some(ci)) = (number("nr"), number("mi"), number("ci")) else {
                continue;
            };
            let (mb, cb) = (number("mb").unwrap_or(0), number("cb").unwrap_or(0));
            let state = if ci == 0 {
                LineCoverage::Missed
            } else if mi > 0 || mb > 0 && cb > 0 {
                LineCoverage::Partial
            } else if mb > 0 {
                LineCoverage::Partial
            } else {
                LineCoverage::Covered
            };
            file.lines.insert(nr.saturating_sub(1), state);
        }
    }
    files
}

/// The Test Coverage panel (IntelliJ's): every file of the report with how
/// much of it ran, most covered first; a click opens one.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
pub struct CoveragePanel;

impl Panel for CoveragePanel {
    const LABEL: &'static str = "Test Coverage";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _: Entity) {
        let palette = &context.theme.palette;
        let coverage = world.resource::<Coverage>();
        let (covered, total) = coverage.files.values().fold((0, 0), |(c, t), file| {
            let (fc, ft) = file.counts();
            (c + fc, t + ft)
        });
        let percent = |c: usize, t: usize| if t == 0 { 0.0 } else { c as f32 * 100.0 / t as f32 };
        let mut rows: Vec<(PathBuf, usize, usize)> = coverage
            .files
            .iter()
            .map(|(path, file)| {
                let (c, t) = file.counts();
                (path.clone(), c, t)
            })
            .collect();
        // What the run reached first, most covered first; then the rest.
        rows.sort_by(|a, b| {
            percent(b.1, b.2)
                .total_cmp(&percent(a.1, a.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        let root = coverage.root.clone();
        let title = coverage.title.clone();
        let mut shown = coverage.shown;
        let mut open = None;
        egui::Frame::NONE.inner_margin(10.0).show(ui, |ui| {
            if rows.is_empty() {
                ui.weak("No coverage yet: run tests with coverage (a test folder's menu in the tree).");
                return;
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&title).strong());
                ui.weak(format!(
                    "{:.1}% of lines ({covered} of {total}) in {} files",
                    percent(covered, total),
                    rows.len()
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    context.frame(ui).toggle(&mut shown, "In editors");
                });
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (path, c, t) in &rows {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let folder = path
                        .parent()
                        .map(|p| root.as_deref().and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p))
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    let share = percent(*c, *t);
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 4.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{name} {share:.0}%"))
                    });
                    // The bar: how much ran, at the left.
                    let bar = egui::Rect::from_min_size(
                        egui::pos2(rect.left() + 6.0, rect.center().y - 4.0),
                        egui::vec2(70.0, 8.0),
                    );
                    ui.painter().rect_filled(bar, 3.0, mark_color(LineCoverage::Missed).gamma_multiply(0.45));
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * share / 100.0, bar.height())),
                        3.0,
                        mark_color(LineCoverage::Covered),
                    );
                    let text_x = bar.right() + 10.0;
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let percent_text = ui.painter().layout_no_wrap(
                        format!("{share:>5.1}%"),
                        font.clone(),
                        color(palette.text),
                    );
                    ui.painter().galley(
                        egui::pos2(text_x, rect.center().y - percent_text.size().y / 2.0),
                        percent_text.clone(),
                        color(palette.text),
                    );
                    let mut job = egui::text::LayoutJob::default();
                    job.append(&name, 0.0, egui::TextFormat::simple(font.clone(), color(palette.text)));
                    job.append(
                        &format!("  {folder}  {c}/{t} lines"),
                        0.0,
                        egui::TextFormat::simple(font.clone(), color(palette.muted)),
                    );
                    let galley = ui.painter().layout_job(job);
                    ui.painter().with_clip_rect(rect).galley(
                        egui::pos2(text_x + percent_text.size().x + 14.0, rect.center().y - galley.size().y / 2.0),
                        galley,
                        color(palette.text),
                    );
                    if response.clicked() {
                        open = Some(path.clone());
                    }
                }
            });
        });
        world.resource_mut::<Coverage>().shown = shown;
        if let Some(path) = open {
            let _ = world.bedtime_mut().open_path(&path, PathOptions::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jacoco_lines_by_file() {
        let xml = r#"<report name="x"><package name="com/a"><class name="com/a/B"/>
            <sourcefile name="B.kt"><line nr="3" mi="0" ci="4" mb="0" cb="0"/><line nr="4" mi="2" ci="0" mb="0" cb="0"/>
            <line nr="5" mi="0" ci="3" mb="1" cb="1"/><counter type="LINE" missed="1" covered="2"/></sourcefile></package></report>"#;
        let files = parse_jacoco(xml);
        assert_eq!(files.len(), 1);
        let (package, name, file) = &files[0];
        assert_eq!((package.as_str(), name.as_str()), ("com/a", "B.kt"));
        assert_eq!(file.lines.get(&2), Some(&LineCoverage::Covered));
        assert_eq!(file.lines.get(&3), Some(&LineCoverage::Missed));
        assert_eq!(file.lines.get(&4), Some(&LineCoverage::Partial));
        assert_eq!(file.counts(), (2, 3));
    }
}
