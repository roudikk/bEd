//! What a debugger shows in the editor, and what the editor tells it, as
//! IntelliJ has them: breakpoints as red dots over the line numbers (a
//! click there sets or removes one, a right-click edits its condition), the
//! line a suspended program is at in blue, its variables' values in grey at
//! the ends of lines and over the word the pointer rests on, and a Run or
//! Debug menu on a run mark.
//!
//! The editor knows no debugger: one (bedtime-debug) fills `DebugLines`
//! and reads `BreakpointRequest` and `DebugRequest`. Without one the gutter
//! takes no breakpoints and a run mark runs at once.
use crate::runnables::{RunRequest, Runnable};
use bedtime_ui::{UiContext, egui};
use bevy::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// A breakpoint as the gutter draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineBreakpoint {
    /// From 0.
    pub line: usize,
    pub enabled: bool,
    /// Empty for none.
    pub condition: String,
    /// A logpoint's message (it prints and doesn't stop); empty for none.
    pub log: String,
    /// The debugger found no code on its line.
    pub invalid: bool,
}

/// What the debugger has for the editors.
#[derive(Resource, Default)]
pub struct DebugLines {
    /// There's a debugger: files of these extensions take breakpoints.
    pub extensions: Vec<&'static str>,
    /// Each file's breakpoints, by `file_key`.
    pub breakpoints: HashMap<PathBuf, Vec<LineBreakpoint>>,
    /// Breakpoints are muted: drawn grey, and not stopped at.
    pub muted: bool,
    /// The line a suspended program is at: its file (`file_key`) and line.
    pub execution: Option<(PathBuf, usize)>,
    /// Values to show at the ends of lines of the execution's file: by line,
    /// `name = value` text.
    pub inline: Vec<(usize, String)>,
    /// The suspended frame's variables, by name, for hovering.
    pub values: HashMap<String, String>,
}

/// What the gutter asks of the debugger.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum BreakpointRequest {
    /// Set a breakpoint on `line` (from 0), or remove the one there.
    Toggle { file: PathBuf, line: usize },
    /// The one on `line` is now this.
    Edit {
        file: PathBuf,
        line: usize,
        enabled: bool,
        condition: String,
        /// A logpoint's message; empty to stop.
        log: String,
    },
    Remove { file: PathBuf, line: usize },
}

/// Debug `runnable` of `file`: the gutter's Debug.
#[derive(Message, Clone, Debug)]
pub struct DebugRequest {
    pub file: PathBuf,
    pub runnable: Runnable,
}

/// A file's key, however it's spelled: Windows's verbatim `\\?\C:\...` and
/// plain `C:\...` (in any case) are the same file.
pub fn file_key(file: &Path) -> PathBuf {
    let text = file.to_string_lossy();
    let plain = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) {
        PathBuf::from(plain.replace('/', "\\").to_lowercase())
    } else {
        PathBuf::from(plain)
    }
}

/// What one editor shows (`EditorView::debug`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineState {
    /// The gutter takes breakpoints.
    pub gutter: bool,
    /// Sorted by line.
    pub breakpoints: Vec<LineBreakpoint>,
    pub muted: bool,
    pub execution: Option<usize>,
    pub inline: Vec<(usize, String)>,
}

impl LineState {
    fn breakpoint(&self, line: usize) -> Option<&LineBreakpoint> {
        self.breakpoints
            .binary_search_by_key(&line, |b| b.line)
            .ok()
            .map(|index| &self.breakpoints[index])
    }
}

/// What the editor of `file` shows of the debugger.
pub(crate) fn line_state(world: &World, file: Option<&Path>) -> LineState {
    let (Some(lines), Some(file)) = (world.get_resource::<DebugLines>(), file) else {
        return LineState::default();
    };
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if !lines.extensions.contains(&extension) {
        return LineState::default();
    }
    let key = file_key(file);
    let executing = lines.execution.as_ref().filter(|(at, _)| *at == key);
    let mut breakpoints = lines.breakpoints.get(&key).cloned().unwrap_or_default();
    breakpoints.sort_by_key(|b| b.line);
    LineState {
        gutter: true,
        breakpoints,
        muted: lines.muted,
        execution: executing.map(|(_, line)| *line),
        inline: if executing.is_some() { lines.inline.clone() } else { Vec::new() },
    }
}

/// A click on the gutter's numbers.
#[derive(Clone, Copy, Debug)]
pub struct GutterClick {
    pub row: usize,
    /// A right-click: edit the breakpoint.
    pub secondary: bool,
    pub at: egui::Pos2,
}

/// IntelliJ's breakpoint red.
fn red() -> egui::Color32 {
    egui::Color32::from_rgb(0xdb, 0x4b, 0x4b)
}

/// The execution line's blue, behind the text.
fn execution_fill(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_rgba_unmultiplied(48, 90, 160, 120)
    } else {
        egui::Color32::from_rgba_unmultiplied(150, 185, 250, 140)
    }
}

/// A row of the gutter's numbers (`rect`, the number centred at
/// `center_y`): a click there toggles a breakpoint; one there is drawn
/// over the number. Returns the click, and whether the number is hidden.
pub(crate) fn gutter_row(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    id: egui::Id,
    row: usize,
    rect: egui::Rect,
    center_y: f32,
    state: &LineState,
) -> (Option<GutterClick>, bool) {
    if !state.gutter || rect.width() <= 0.0 {
        return (None, false);
    }
    let response = ui.interact(
        rect.intersect(painter.clip_rect()),
        id.with(("breakpoint", row)),
        egui::Sense::click(),
    );
    let breakpoint = state.breakpoint(row);
    let center = egui::pos2(rect.center().x, center_y);
    let radius = (rect.height() * 0.32).clamp(4.0, 7.0);
    let mut hides = false;
    let ink = if state.muted { egui::Color32::GRAY } else { red() };
    match breakpoint {
        Some(breakpoint) if breakpoint.enabled && !breakpoint.log.is_empty() && !breakpoint.invalid => {
            // A logpoint: a diamond, as IntelliJ's non-suspending ones are
            // set apart (it prints and goes on).
            let r = radius * 1.15;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    center + egui::vec2(0.0, -r),
                    center + egui::vec2(r, 0.0),
                    center + egui::vec2(0.0, r),
                    center + egui::vec2(-r, 0.0),
                ],
                if state.muted { egui::Color32::GRAY } else { egui::Color32::from_rgb(0xE5, 0xA5, 0x4B) },
                egui::Stroke::NONE,
            ));
            hides = true;
        }
        Some(breakpoint) if breakpoint.enabled => {
            painter.circle_filled(center, radius, ink);
            if breakpoint.invalid {
                // A cross: nothing to stop at.
                let d = radius * 0.5;
                let stroke = egui::Stroke::new(1.5, egui::Color32::WHITE);
                painter.line_segment([center + egui::vec2(-d, -d), center + egui::vec2(d, d)], stroke);
                painter.line_segment([center + egui::vec2(-d, d), center + egui::vec2(d, -d)], stroke);
            } else if !breakpoint.condition.is_empty() {
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    "?",
                    egui::FontId::proportional(radius * 1.6),
                    egui::Color32::WHITE,
                );
            }
            hides = true;
        }
        Some(_) => {
            painter.circle_stroke(center, radius - 0.5, egui::Stroke::new(1.5, ink));
            hides = true;
        }
        None if response.hovered() => {
            painter.circle_filled(center, radius, red().gamma_multiply(0.35));
            hides = true;
        }
        None => {}
    }
    if state.execution == Some(row) {
        // IntelliJ's arrow at the execution point.
        let w = radius * 1.1;
        let points = vec![
            center + egui::vec2(-w, -w * 0.7),
            center + egui::vec2(w * 0.2, -w * 0.7),
            center + egui::vec2(w, 0.0),
            center + egui::vec2(w * 0.2, w * 0.7),
            center + egui::vec2(-w, w * 0.7),
        ];
        painter.add(egui::Shape::convex_polygon(
            points,
            egui::Color32::from_rgb(90, 140, 230),
            egui::Stroke::new(1.0, egui::Color32::WHITE),
        ));
        hides = true;
    }
    let label = match breakpoint {
        Some(_) => format!("Breakpoint at line {}", row + 1),
        None => format!("Set a breakpoint at line {}", row + 1),
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    let at = response.interact_pointer_pos().unwrap_or(center);
    let click = if response.clicked() {
        Some(GutterClick {
            row,
            secondary: false,
            at,
        })
    } else if response.secondary_clicked() && breakpoint.is_some() {
        Some(GutterClick {
            row,
            secondary: true,
            at,
        })
    } else {
        None
    };
    if click.is_some() {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    (click, hides)
}

/// Behind a line's text: the execution line's blue, a breakpoint's pink.
pub(crate) fn line_background(ui: &egui::Ui, painter: &egui::Painter, rect: egui::Rect, line: usize, state: &LineState) {
    if !state.gutter {
        return;
    }
    if state.execution == Some(line) {
        painter.rect_filled(rect, 0.0, execution_fill(ui));
    } else if !state.muted
        && let Some(breakpoint) = state.breakpoint(line).filter(|breakpoint| breakpoint.enabled)
    {
        // A logpoint's line in its amber: it doesn't stop.
        let ink = if breakpoint.log.is_empty() { red() } else { egui::Color32::from_rgb(0xE5, 0xA5, 0x4B) };
        painter.rect_filled(rect, 0.0, ink.gamma_multiply(if ui.visuals().dark_mode { 0.16 } else { 0.12 }));
    }
}

/// After a line's text (at `at`): its variables' values, in grey italics.
pub(crate) fn inline_values(ui: &egui::Ui, painter: &egui::Painter, at: egui::Pos2, line: usize, state: &LineState, font: &egui::FontId) {
    let Some((_, text)) = state.inline.iter().find(|(at, _)| *at == line) else {
        return;
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: ui.visuals().weak_text_color().gamma_multiply(0.9),
            italics: true,
            ..Default::default()
        },
    );
    let galley = painter.layout_job(job);
    painter.galley(at + egui::vec2(24.0, 0.0), galley, egui::Color32::GRAY);
}

/// A popup over an editor: a run mark's menu, or a breakpoint's settings.
#[derive(Resource, Default)]
pub(crate) struct GutterPopup(Option<Popup>);

pub(crate) struct Popup {
    panel: Entity,
    at: egui::Pos2,
    /// The pass it opened in: the click that opened it doesn't close it.
    opened: u64,
    kind: PopupKind,
}

enum PopupKind {
    Run { file: PathBuf, runnable: Runnable },
    Breakpoint {
        file: PathBuf,
        line: usize,
        enabled: bool,
        condition: String,
        log: String,
    },
}

/// A run mark clicked: with a debugger, IntelliJ's menu (Run, Debug);
/// without, run it.
pub(crate) fn run_mark_clicked(world: &mut World, ui: &egui::Ui, panel: Entity, file: PathBuf, runnable: Runnable) {
    let debugger = world
        .get_resource::<DebugLines>()
        .is_some_and(|lines| {
            let extension = file.extension().and_then(|e| e.to_str()).unwrap_or_default();
            lines.extensions.contains(&extension)
        });
    if !debugger {
        world.write_message(RunRequest { file, runnable, coverage: false });
        return;
    }
    let at = ui.input(|i| i.pointer.interact_pos()).unwrap_or_default();
    let opened = ui.ctx().cumulative_frame_nr();
    world.get_resource_or_init::<GutterPopup>().0 = Some(Popup {
        panel,
        at,
        opened,
        kind: PopupKind::Run { file, runnable },
    });
}

/// A click on the numbers of `file`'s gutter: toggle a breakpoint, or edit
/// the one there.
pub(crate) fn gutter_clicked(world: &mut World, ui: &egui::Ui, panel: Entity, file: PathBuf, click: GutterClick) {
    if !click.secondary {
        world.write_message(BreakpointRequest::Toggle { file, line: click.row });
        return;
    }
    let key = file_key(&file);
    let Some(breakpoint) = world
        .get_resource::<DebugLines>()
        .and_then(|lines| lines.breakpoints.get(&key))
        .and_then(|list| list.iter().find(|b| b.line == click.row))
        .cloned()
    else {
        return;
    };
    let opened = ui.ctx().cumulative_frame_nr();
    world.get_resource_or_init::<GutterPopup>().0 = Some(Popup {
        panel,
        at: click.at,
        opened,
        kind: PopupKind::Breakpoint {
            file,
            line: click.row,
            enabled: breakpoint.enabled,
            condition: breakpoint.condition,
            log: breakpoint.log,
        },
    });
}

/// One of the gutter popup's items: its icon and label across the popup,
/// lit under the pointer as a menu's items are.
fn popup_row(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    icon: bedtime_ui::BuiltinIcon,
    tint: egui::Color32,
    label: &str,
) -> egui::Response {
    let background = ui.painter().add(egui::Shape::Noop);
    let row = ui.horizontal(|ui| {
        ui.set_min_width(ui.available_width());
        ui.add_space(4.0);
        context.frame(ui).icon(icon, 14.0, tint);
        ui.add(egui::Label::new(label).selectable(false));
        ui.add_space(4.0);
    });
    let rect = row.response.rect.expand2(egui::vec2(2.0, 2.0));
    let response = ui
        .interact(rect, ui.id().with(("gutter-popup-row", label)), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if response.hovered() || response.has_focus() {
        let fill = ui.visuals().widgets.hovered.weak_bg_fill;
        ui.painter().set(background, egui::Shape::rect_filled(rect, 4.0, fill));
    }
    response
}

/// Draw `panel`'s popup, if it has one open.
pub(crate) fn draw_popup(ui: &egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
    let Some(mut popup) = world.get_resource_mut::<GutterPopup>().and_then(|mut p| p.0.take()) else {
        return;
    };
    if popup.panel != panel {
        world.resource_mut::<GutterPopup>().0 = Some(popup);
        return;
    }
    let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let mut send: Vec<Box<dyn FnOnce(&mut World) + Send>> = Vec::new();
    let area = egui::Area::new(egui::Id::new(("bedtime.gutter_popup", panel)))
        .order(egui::Order::Foreground)
        .fixed_pos(popup.at + egui::vec2(4.0, 4.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| match &mut popup.kind {
                PopupKind::Run { file, runnable } => {
                    ui.set_min_width(160.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let green = bedtime_ui::theme::color(context.theme.palette.success);
                    let title = runnable.title();
                    let debug_title = title.replacen("Run", "Debug", 1);
                    let run = popup_row(ui, context, bedtime_ui::BuiltinIcon::Play, green, &title);
                    let debug = popup_row(ui, context, bedtime_ui::BuiltinIcon::Debug, green, &debug_title);
                    // Tests in a JVM build run with coverage (Kover), as the
                    // tree's Run with Coverage does.
                    let jvm = file
                        .extension()
                        .is_some_and(|e| e == "kt" || e == "java");
                    let covered = (runnable.is_test() && jvm).then(|| {
                        popup_row(
                            ui,
                            context,
                            bedtime_ui::BuiltinIcon::Play,
                            green,
                            &format!("{title} with Coverage"),
                        )
                    });
                    for (response, coverage) in [(Some(run), false), (covered, true)] {
                        if response.is_some_and(|response| response.clicked()) {
                            let (file, runnable) = (file.clone(), runnable.clone());
                            send.push(Box::new(move |world| {
                                world.write_message(RunRequest { file, runnable, coverage });
                            }));
                            close = true;
                        }
                    }
                    if debug.clicked() {
                        let (file, runnable) = (file.clone(), runnable.clone());
                        send.push(Box::new(move |world| {
                            world.write_message(DebugRequest { file, runnable });
                        }));
                        close = true;
                    }
                }
                PopupKind::Breakpoint {
                    file,
                    line,
                    enabled,
                    condition,
                    log,
                } => {
                    ui.set_min_width(280.0);
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    ui.strong(format!("{name}:{}", *line + 1));
                    ui.checkbox(enabled, "Enabled");
                    ui.label("Condition:");
                    let field = ui.add(
                        egui::TextEdit::singleline(condition)
                            .hint_text("an expression that's true, e.g. count > 3")
                            .desired_width(260.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    if popup.opened + 1 >= ui.ctx().cumulative_frame_nr() {
                        field.request_focus();
                    }
                    let mut entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.label("Log message (prints, doesn't stop):");
                    let logged = ui.add(
                        egui::TextEdit::singleline(log)
                            .hint_text("e.g. count = {count}")
                            .desired_width(260.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    entered |= logged.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Remove").clicked() {
                            let (file, line) = (file.clone(), *line);
                            send.push(Box::new(move |world| {
                                world.write_message(BreakpointRequest::Remove { file, line });
                            }));
                            close = true;
                        }
                        if ui.button("Done").clicked() || entered {
                            let (file, line, enabled, condition, log) =
                                (file.clone(), *line, *enabled, condition.trim().to_owned(), log.trim().to_owned());
                            send.push(Box::new(move |world| {
                                world.write_message(BreakpointRequest::Edit {
                                    file,
                                    line,
                                    enabled,
                                    condition,
                                    log,
                                });
                            }));
                            close = true;
                        }
                    });
                }
            });
        });
    // A click elsewhere closes it (applying a breakpoint's changes).
    let elsewhere = ui.input(|i| i.pointer.any_pressed())
        && ui.ctx().cumulative_frame_nr() > popup.opened + 1
        && !ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pointer| area.response.rect.contains(pointer));
    if elsewhere && !close {
        if let PopupKind::Breakpoint {
            file,
            line,
            enabled,
            condition,
            log,
        } = &popup.kind
        {
            let request = BreakpointRequest::Edit {
                file: file.clone(),
                line: *line,
                enabled: *enabled,
                condition: condition.trim().to_owned(),
                log: log.trim().to_owned(),
            };
            send.push(Box::new(move |world| {
                world.write_message(request);
            }));
        }
        close = true;
    }
    for action in send {
        action(world);
    }
    if !close {
        world.resource_mut::<GutterPopup>().0 = Some(popup);
    }
}

/// Over the word the pointer rests on, in the execution's file: its value,
/// as IntelliJ shows it while suspended.
pub(crate) fn draw_hover(ui: &egui::Ui, world: &World, word: Option<(&str, egui::Rect)>, state: &LineState) {
    let (Some((word, rect)), Some(lines)) = (word, world.get_resource::<DebugLines>()) else {
        return;
    };
    if state.execution.is_none() {
        return;
    }
    let Some(value) = lines.values.get(word) else {
        return;
    };
    egui::Area::new(egui::Id::new("bedtime.debug_hover"))
        .order(egui::Order::Tooltip)
        .fixed_pos(rect.left_top() - egui::vec2(0.0, 30.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{word} = ")).monospace().strong());
                    ui.label(egui::RichText::new(value).monospace());
                });
            });
        });
}

/// After an editor is drawn: its breakpoint clicks, its popup, and the
/// value of the word under the pointer.
pub(crate) fn after_show(
    ui: &egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    panel: Entity,
    document: bedtime_workbench::DocumentId,
    output: &crate::editor::EditorOutput,
) {
    use bedtime_workbench::BedtimeWorldExt as _;
    let Some(state) = world.get::<crate::EditorPanel>(panel).map(|e| e.view.debug.clone()) else {
        return;
    };
    if !state.gutter {
        return;
    }
    let file = world.bedtime().document_file(document);
    if let (Some(click), Some(file)) = (output.breakpoint_clicked, file.clone()) {
        gutter_clicked(world, ui, panel, file, click);
    }
    draw_popup(ui, world, context, panel);
    if state.execution.is_some() {
        let hit = output.hovered_symbol.as_ref().or(output.hovered_text.as_ref());
        let word = hit.and_then(|hit| {
            let workbench = world.bedtime();
            let handle = workbench.cast_document::<bedtime_document::TextBuffer>(document).ok()?;
            let text = workbench.read_document(handle).ok()?;
            let range = crate::editor::word_at(text, hit.byte.min(text.len()));
            Some((text.range_text(range), hit.rect))
        });
        draw_hover(ui, world, word.as_ref().map(|(w, r)| (w.as_str(), *r)), &state);
    }
}

/// Map byte positions of `document` at `revision` through the edits made
/// since: where they are now, or `None` when that history is gone.
pub fn map_positions(
    world: &World,
    document: bedtime_workbench::DocumentId,
    revision: u64,
    positions: &[usize],
) -> Option<Vec<usize>> {
    use bedtime_workbench::BedtimeWorldExt as _;
    let workbench = world.bedtime();
    let handle = workbench.cast_document::<bedtime_document::TextBuffer>(document).ok()?;
    let commits = workbench.document_changes_since(handle, revision).ok()??;
    let mut positions = positions.to_vec();
    for commit in commits {
        for change in commit.changes? {
            let (range, inserted) = (change.range(), change.replacement().len());
            for position in &mut positions {
                // As the editor's own marks move: one in what was replaced
                // goes after the new text.
                *position = if *position < range.start {
                    *position
                } else if *position <= range.end {
                    range.start + inserted
                } else {
                    *position - range.len() + inserted
                };
            }
        }
    }
    Some(positions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_the_same_however_it_is_spelled() {
        if cfg!(windows) {
            assert_eq!(file_key(Path::new(r"\\?\C:\P\Main.kt")), file_key(Path::new("c:/p/main.kt")));
        }
    }

    #[test]
    fn an_editor_shows_its_own_files_breakpoints_and_execution() {
        let mut world = World::new();
        let file = Path::new("/p/src/main.rs");
        let mut lines = DebugLines {
            extensions: vec!["rs"],
            ..default()
        };
        lines.breakpoints.insert(
            file_key(file),
            vec![
                LineBreakpoint { line: 9, enabled: true, condition: String::new(), log: String::new(), invalid: false },
                LineBreakpoint { line: 2, enabled: false, condition: "x > 1".into(), log: String::new(), invalid: false },
            ],
        );
        lines.execution = Some((file_key(file), 9));
        lines.inline = vec![(9, "sum = 10".into())];
        world.insert_resource(lines);
        let state = line_state(&world, Some(file));
        assert!(state.gutter);
        assert_eq!(state.breakpoints.iter().map(|b| b.line).collect::<Vec<_>>(), [2, 9]);
        assert_eq!(state.execution, Some(9));
        assert_eq!(state.inline.len(), 1);
        // Another file: its gutter takes breakpoints, but nothing's there.
        let other = line_state(&world, Some(Path::new("/p/src/lib.rs")));
        assert!(other.gutter && other.breakpoints.is_empty() && other.execution.is_none());
        // A Markdown file takes none.
        assert!(!line_state(&world, Some(Path::new("/p/README.md"))).gutter);
    }
}
