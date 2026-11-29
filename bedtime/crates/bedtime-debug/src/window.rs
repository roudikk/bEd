//! The Debug window, as IntelliJ's: a toolbar (Resume, Pause, Stop, the
//! steps, Run to Cursor, View and Mute Breakpoints), then the Threads &
//! Variables tab (the thread, its frames, and the frame's variables with
//! the watches above them, expanded as asked) and the Console tab (the
//! program's output). And the Breakpoints window.
use crate::{
    Debugger, MuteBreakpoints, Pause, Resume, RunToCursor, Session, State, StepInto, StepOut, StepOver,
    StopDebugging, ViewBreakpoints,
    breakpoints::Breakpoints,
    session::{Command, Output, Variable},
};
use bedtime_ui::{BuiltinIcon, Icon, UiContext, egui, theme::color};
use bedtime_workbench::persistence::ReflectPersist;
use bedtime_workbench::{Action, BedtimeWorldExt as _, Keybindings, Panel, PathOptions, Placement};
use bevy::prelude::*;

/// The toolbar's own icons (the rest are bedtime's).
#[derive(Resource)]
pub struct DebugIcons {
    resume: Handle<Icon>,
    step_over: Handle<Icon>,
    step_into: Handle<Icon>,
    step_out: Handle<Icon>,
    run_to_cursor: Handle<Icon>,
    mute: Handle<Icon>,
    breakpoints: Handle<Icon>,
}

impl FromWorld for DebugIcons {
    fn from_world(world: &mut World) -> Self {
        let mut add = |body: &str| {
            let svg = format!(r##"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg" fill="#000" stroke="#000">{body}</svg>"##);
            let icon = Icon::from_svg(svg.as_bytes()).expect("a debugger icon must be valid");
            world.resource_mut::<Assets<Icon>>().add(icon)
        };
        Self {
            resume: add(r#"<rect x="2" y="2.5" width="2.2" height="11" rx="0.8" stroke="none"/><path d="M6.5 2.5v11l7.5-5.5z" stroke="none"/>"#),
            step_over: add(r#"<path d="M2.5 9.5a5.5 5.5 0 0 1 10-3" fill="none" stroke-width="1.6"/><path d="M14.5 3v5h-5z" stroke="none"/><circle cx="8" cy="13" r="1.8" stroke="none"/>"#),
            step_into: add(r#"<path d="M8 1.5v6" fill="none" stroke-width="1.6"/><path d="M4.5 6.5h7L8 10.5z" stroke="none"/><circle cx="8" cy="13.5" r="1.8" stroke="none"/>"#),
            step_out: add(r#"<path d="M8 11v-6" fill="none" stroke-width="1.6"/><path d="M4.5 6h7L8 2z" stroke="none"/><circle cx="8" cy="13.5" r="1.8" stroke="none"/>"#),
            run_to_cursor: add(r#"<path d="M1.5 8h7" fill="none" stroke-width="1.6"/><path d="M8 4.5l4 3.5-4 3.5z" stroke="none"/><rect x="13" y="2" width="1.6" height="12" stroke="none"/>"#),
            mute: add(r#"<circle cx="8" cy="8" r="5.2" fill="none" stroke-width="1.6"/><path d="M3.5 12.5l9-9" fill="none" stroke-width="1.6"/>"#),
            breakpoints: add(r#"<circle cx="5.5" cy="8" r="3.6" stroke="none"/><circle cx="11" cy="8" r="3.2" fill="none" stroke-width="1.4"/>"#),
        }
    }
}

/// The Debug window's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Variables,
    Console,
}

/// The Debug tool window: kept in its place with the layout, as IntelliJ's
/// tool windows are.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
pub struct DebugPanel {
    #[reflect(ignore)]
    tab: Tab,
    /// The watch being typed.
    #[reflect(ignore)]
    watch: String,
    /// Console lines seen, to follow new output.
    #[reflect(ignore)]
    seen: usize,
}

/// Where a tool window of the debugger's opens: below the largest area
/// (the editors'), as IntelliJ's tool windows are, under half its height.
/// An area left empty (its panels closed) is used first.
fn below_editors(world: &mut World) -> Placement {
    let layouts = world.bedtime().layouts();
    let active = layouts.active();
    let largest = active.and_then(|layout| layouts.destination_area(layout).ok());
    // Not the editors' own area, though, even when it's empty: code opens
    // there.
    let empty = active.and_then(|layout| {
        let areas = world.get::<bedtime_ui::layouts::LayoutAreas>(layout)?.entities().to_vec();
        areas.into_iter().filter(|area| Some(*area) != largest).find(|area| {
            world
                .get::<bedtime_ui::layouts::AreaPanels>(*area)
                .is_none_or(|panels| panels.entities().is_empty())
        })
    });
    if let Some(area) = empty {
        return Placement::In(area);
    }
    let area = largest.and_then(|largest| {
        let rect = world.get::<bedtime_ui::layouts::Area>(largest)?.rect();
        let at = rect.min[1] + (rect.max[1] - rect.min[1]) * 55 / 100;
        world
            .bedtime_mut()
            .layouts_mut()
            .split_area(largest, bedtime_ui::layouts::SplitAxis::Vertical, at, [1000, 1000])
            .ok()
            .or_else(|| world.bedtime_mut().layouts_mut().split_in_two(largest))
    });
    area.map_or(Placement::Largest, Placement::In)
}

/// Show the Debug window: the one open, else a new one below the editors.
pub(crate) fn show(world: &mut World) {
    let existing = {
        let mut query = world.query_filtered::<Entity, With<DebugPanel>>();
        query.iter(world).next()
    };
    let panel = match existing {
        Some(panel) => {
            let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
            Some(panel)
        }
        None => {
            let at = below_editors(world);
            world.bedtime_mut().open_panel_at(DebugPanel::default(), at).ok()
        }
    };
    if let Some(panel) = panel {
        if let Some(mut state) = world.get_mut::<DebugPanel>(panel) {
            state.tab = Tab::Variables;
        }
        let title = world
            .resource::<Debugger>()
            .session
            .as_ref()
            .map(|s| format!("Debug: {}", s.title))
            .unwrap_or_else(|| "Debug".into());
        if let Some(mut instance) = world.get_mut::<bedtime_ui::layouts::PanelInstance>(panel) {
            instance.title = title;
        }
        if let Some(session) = world.resource_mut::<Debugger>().session.as_mut() {
            session.panel = Some(panel);
        }
    }
}

/// An action's keys, for a tooltip: "Step Over (F8)".
fn tip<A: Action>(world: &World) -> String {
    let keys = world
        .get_resource::<Keybindings>()
        .and_then(|keys| keys.keys(&bedtime_workbench::ActionId::of::<A>()).first().map(|chord| chord.label()));
    match keys {
        Some(keys) => format!("{} ({keys})", A::LABEL),
        None => A::LABEL.to_owned(),
    }
}

/// What a click in the window asks for, done after drawing.
enum Ask {
    Command(Command),
    Stop,
    Mute,
    ViewBreakpoints,
    RunToCursor,
    Tab(Tab),
    Thread(u64),
    Frame(usize),
    Toggle(Vec<String>, u64),
    AddWatch(String),
    RemoveWatch(usize),
    Go(std::path::PathBuf, usize),
    Restart,
}

impl Panel for DebugPanel {
    const LABEL: &'static str = "Debug";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let palette = &context.theme.palette;
        let mut asks: Vec<Ask> = Vec::new();
        let state = world.get::<DebugPanel>(panel).map(|p| (p.tab, p.watch.clone(), p.seen)).unwrap_or_default();
        let (tab, mut watch, seen) = state;
        let icons = world.resource::<DebugIcons>();
        let icons = (
            icons.resume.clone(),
            icons.step_over.clone(),
            icons.step_into.clone(),
            icons.step_out.clone(),
            icons.run_to_cursor.clone(),
            icons.mute.clone(),
            icons.breakpoints.clone(),
        );
        let tips = [
            tip::<Resume>(world),
            tip::<Pause>(world),
            tip::<StopDebugging>(world),
            tip::<StepOver>(world),
            tip::<StepInto>(world),
            tip::<StepOut>(world),
            tip::<RunToCursor>(world),
            tip::<ViewBreakpoints>(world),
            tip::<MuteBreakpoints>(world),
        ];
        let muted = world.resource::<Breakpoints>().muted;
        let debugger = world.resource::<Debugger>();
        let watches = debugger.watches.clone();
        let Some(session) = debugger.session.as_ref() else {
            // Inset as the panel's other text is, off its edges.
            egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.weak("Nothing is being debugged. Debug a main or a test from the gutter, or press Shift+F9.");
            });
            return;
        };
        let suspended = session.is_suspended();
        let running = session.state == State::Running;
        let live = session.is_live();
        let (green, red, muted_ink, text_ink) = (
            color(palette.success),
            color(palette.error),
            color(palette.muted),
            color(palette.text),
        );
        // The toolbar.
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let button = |ui: &mut egui::Ui, icon: bedtime_ui::IconSource, ink, enabled: bool, tip: &str, label: &str| {
                    ui.add_enabled_ui(enabled, |ui| {
                        let response = context.frame(ui).icon_tile_button(icon, 16.0, Some(ink));
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
                        context.frame(ui).tooltip(&response, tip.to_owned());
                        response.clicked()
                    })
                    .inner
                };
                if !live {
                    if button(ui, BuiltinIcon::RotateCcw.into(), green, true, "Rerun", "Rerun") {
                        asks.push(Ask::Restart);
                    }
                }
                if button(ui, icons.0.clone().into(), green, suspended, &tips[0], "Resume Program") {
                    asks.push(Ask::Command(Command::Resume));
                }
                if button(ui, BuiltinIcon::Pause.into(), text_ink, running, &tips[1], "Pause Program") {
                    asks.push(Ask::Command(Command::Pause));
                }
                if button(ui, BuiltinIcon::Stop.into(), red, live, &tips[2], "Stop") {
                    asks.push(Ask::Stop);
                }
                ui.separator();
                let blue = color(palette.accent);
                if button(ui, icons.1.clone().into(), blue, suspended, &tips[3], "Step Over") {
                    asks.push(Ask::Command(Command::StepOver));
                }
                if button(ui, icons.2.clone().into(), blue, suspended, &tips[4], "Step Into") {
                    asks.push(Ask::Command(Command::StepInto));
                }
                if button(ui, icons.3.clone().into(), blue, suspended, &tips[5], "Step Out") {
                    asks.push(Ask::Command(Command::StepOut));
                }
                if button(ui, icons.4.clone().into(), blue, suspended, &tips[6], "Run to Cursor") {
                    asks.push(Ask::RunToCursor);
                }
                ui.separator();
                if button(ui, icons.6.clone().into(), red, true, &tips[7], "View Breakpoints") {
                    asks.push(Ask::ViewBreakpoints);
                }
                let mute_ink = if muted { red } else { muted_ink };
                if button(ui, icons.5.clone().into(), mute_ink, true, &tips[8], "Mute Breakpoints") {
                    asks.push(Ask::Mute);
                }
            });
            ui.horizontal(|ui| {
                for (shown, label) in [(Tab::Variables, "Threads & Variables"), (Tab::Console, "Console")] {
                    if ui.add(egui::Button::selectable(tab == shown, label)).clicked() {
                        asks.push(Ask::Tab(shown));
                    }
                }
                ui.separator();
                let (status, ink) = match &session.state {
                    State::Starting => ("Starting…".to_owned(), muted_ink),
                    State::Running => ("Running".to_owned(), green),
                    State::Suspended { reason } => (format!("Suspended: {reason}"), color(palette.warning)),
                    State::Finished { error: Some(_), .. } => ("Failed".to_owned(), red),
                    State::Finished { code, .. } => (
                        match code {
                            Some(code) => format!("Finished (exit code {code})"),
                            None => "Finished".to_owned(),
                        },
                        muted_ink,
                    ),
                };
                ui.label(egui::RichText::new(status).color(ink).strong());
                ui.add(egui::Label::new(egui::RichText::new(&session.title).color(text_ink)).truncate());
            });
        });
        ui.separator();
        let mut new_seen = seen;
        match tab {
            Tab::Console => {
                new_seen = session.console.len();
                let follow = new_seen != seen;
                // The output as one text, coloured by where it came from
                // (the program's, its errors, the debugger's word).
                let mut job = egui::text::LayoutJob::default();
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let shown = session.console.len().saturating_sub(5000);
                for (kind, text) in &session.console[shown..] {
                    let ink = match kind {
                        Output::Stdout => text_ink,
                        Output::Stderr => red,
                        Output::Debugger => muted_ink,
                    };
                    job.append(
                        text,
                        0.0,
                        egui::TextFormat {
                            font_id: font.clone(),
                            color: ink,
                            ..default()
                        },
                    );
                }
                let mut area = egui::ScrollArea::both()
                    .id_salt((panel, "console"))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true);
                if follow {
                    area = area.vertical_scroll_offset(f32::MAX);
                }
                area.show(ui, |ui| {
                    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                        ui.add(egui::Label::new(job).extend().selectable(true));
                    });
                });
            }
            Tab::Variables => {
                let width = ui.available_width();
                let height = ui.available_height();
                let down = egui::Layout::top_down(egui::Align::Min);
                if width >= 560.0 {
                    // Side by side: the frames, then the variables.
                    ui.horizontal_top(|ui| {
                        let frames_width = (width * 0.36).max(200.0);
                        ui.allocate_ui_with_layout(egui::vec2(frames_width, height), down, |ui| {
                            ui.set_min_size(egui::vec2(frames_width, height));
                            frames(ui, session, &mut asks, context, panel);
                        });
                        ui.separator();
                        let rest = ui.available_width();
                        ui.allocate_ui_with_layout(egui::vec2(rest, height), down, |ui| {
                            ui.set_min_size(egui::vec2(rest, height));
                            variables(ui, session, &watches, &mut watch, &mut asks, context, panel);
                        });
                    });
                } else {
                    // Narrow: the frames above the variables.
                    let frames_height = (height * 0.35).max(90.0);
                    ui.allocate_ui_with_layout(egui::vec2(width, frames_height), down, |ui| {
                        ui.set_min_size(egui::vec2(width, frames_height));
                        frames(ui, session, &mut asks, context, panel);
                    });
                    ui.separator();
                    ui.allocate_ui_with_layout(egui::vec2(width, ui.available_height()), down, |ui| {
                        variables(ui, session, &watches, &mut watch, &mut asks, context, panel);
                    });
                }
            }
        }
        if let Some(mut state) = world.get_mut::<DebugPanel>(panel) {
            state.watch = watch;
            state.seen = new_seen;
        }
        if !asks.is_empty() {
            world.commands().queue(move |world: &mut World| answer(world, panel, asks));
        }
    }
}

/// A thread as IntelliJ lists it: `"main"@1: RUNNING`.
fn thread_label(thread: &crate::session::Thread) -> String {
    match thread.state.is_empty() {
        true => format!("\"{}\"@{}", thread.name, thread.id),
        false => format!("\"{}\"@{}: {}", thread.name, thread.id, thread.state),
    }
}

fn frames(ui: &mut egui::Ui, session: &Session, asks: &mut Vec<Ask>, context: &UiContext<'_>, panel: Entity) {
    let palette = &context.theme.palette;
    if session.threads.is_empty() && session.frames.is_empty() {
        ui.add_space(8.0);
        ui.weak(match session.state {
            State::Running => "The program is running.",
            State::Starting => "Starting…",
            _ => "Frames are shown when the program is suspended.",
        });
        return;
    }
    let current = session
        .threads
        .iter()
        .find(|t| Some(t.id) == session.thread)
        .map(thread_label)
        .unwrap_or_else(|| "Thread".into());
    egui::ComboBox::from_id_salt((panel, "thread"))
        .selected_text(current)
        .width(ui.available_width() - 8.0)
        .show_ui(ui, |ui| {
            for thread in &session.threads {
                let label = thread_label(thread);
                if ui.add(egui::Button::selectable(Some(thread.id) == session.thread, label)).clicked() {
                    asks.push(Ask::Thread(thread.id));
                }
            }
        });
    egui::ScrollArea::vertical()
        .id_salt((panel, "frames"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, frame) in session.frames.iter().enumerate() {
                let ink = if frame.file.is_some() { color(palette.text) } else { color(palette.muted) };
                let mut text = egui::text::LayoutJob::default();
                text.append(&frame.name, 0.0, egui::TextFormat { color: ink, ..default() });
                if !frame.location.is_empty() {
                    text.append(
                        &format!(", {}", frame.location),
                        0.0,
                        egui::TextFormat {
                            color: color(palette.muted),
                            italics: frame.file.is_none(),
                            ..default()
                        },
                    );
                }
                let response = ui.add(egui::Button::selectable(index == session.frame, text).truncate());
                if response.clicked() {
                    asks.push(Ask::Frame(index));
                    if let (Some(file), Some(line)) = (frame.file.clone(), frame.line) {
                        asks.push(Ask::Go(file, line));
                    }
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn variables(
    ui: &mut egui::Ui,
    session: &Session,
    watches: &[String],
    watch: &mut String,
    asks: &mut Vec<Ask>,
    context: &UiContext<'_>,
    panel: Entity,
) {
    let field = ui.add(
        egui::TextEdit::singleline(watch)
            .hint_text("Add a watch: a variable or a path (point.x), then Enter")
            .desired_width(ui.available_width() - 8.0),
    );
    field.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Add a watch"));
    if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !watch.trim().is_empty() {
        asks.push(Ask::AddWatch(watch.trim().to_owned()));
        watch.clear();
    }
    egui::ScrollArea::both()
        .id_salt((panel, "variables"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Rows close together, as a tree's are.
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.spacing_mut().interact_size.y = 18.0;
            for (index, expression) in watches.iter().enumerate() {
                let value = session.watched.get(expression);
                let mut path = vec![format!("watch:{expression}")];
                ui.horizontal(|ui| {
                    if ui.small_button("✕").on_hover_text("Remove the watch").clicked() {
                        asks.push(Ask::RemoveWatch(index));
                    }
                    match value {
                        Some(Ok(variable)) if session.is_suspended() => {
                            line(ui, session, variable, &path, 0, asks, context);
                        }
                        Some(Err(error)) if session.is_suspended() => {
                            ui.label(egui::RichText::new(expression).monospace().strong());
                            ui.label(egui::RichText::new(format!("= {error}")).color(color(context.theme.palette.error)));
                        }
                        _ => {
                            ui.label(egui::RichText::new(expression).monospace().strong());
                            ui.weak("= Cannot evaluate: not suspended");
                        }
                    }
                });
                if let Some(Ok(variable)) = value.filter(|_| session.is_suspended()) {
                    members(ui, session, variable, &mut path, 0, asks, context);
                }
            }
            if !session.is_suspended() {
                if watches.is_empty() {
                    ui.weak("Variables are shown when the program is suspended.");
                }
                return;
            }
            if session.locals.is_empty() {
                ui.weak("Collecting data…");
            }
            for variable in &session.locals {
                let mut path = vec![variable.name.clone()];
                row(ui, session, variable, &mut path, 0, asks, context);
            }
        });
}

/// A variable's row, and its members' rows when it's expanded.
fn row(
    ui: &mut egui::Ui,
    session: &Session,
    variable: &Variable,
    path: &mut Vec<String>,
    depth: usize,
    asks: &mut Vec<Ask>,
    context: &UiContext<'_>,
) {
    ui.horizontal(|ui| line(ui, session, variable, path, depth, asks, context));
    members(ui, session, variable, path, depth, asks, context);
}

/// A variable's line: its chevron, name, value and type.
fn line(
    ui: &mut egui::Ui,
    session: &Session,
    variable: &Variable,
    path: &[String],
    depth: usize,
    asks: &mut Vec<Ask>,
    context: &UiContext<'_>,
) {
    let palette = &context.theme.palette;
    let expanded = session.expanded.contains(path);
    ui.add_space(depth as f32 * 16.0);
    if variable.reference > 0 {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::click());
        bedtime_ui::paint_chevron(ui.painter(), rect.center(), if expanded { 1.0 } else { 0.0 }, ui.visuals().weak_text_color());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Expand {}", variable.name))
        });
        if response.clicked() {
            asks.push(Ask::Toggle(path.to_vec(), variable.reference));
        }
    } else {
        ui.add_space(14.0);
    }
    let value_ink = if variable.value.starts_with('"') {
        color(palette.syntax.string)
    } else if variable.value.parse::<f64>().is_ok() {
        color(palette.syntax.number)
    } else {
        color(palette.text)
    };
    let mut text = egui::text::LayoutJob::default();
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let format = |ink| egui::TextFormat {
        font_id: mono.clone(),
        color: ink,
        ..default()
    };
    if !variable.name.is_empty() {
        text.append(&variable.name, 0.0, format(color(palette.syntax.variable)));
        text.append(" = ", 0.0, format(color(palette.muted)));
    }
    text.append(&variable.value, 0.0, format(value_ink));
    if !variable.kind.is_empty() {
        text.append(&format!("  {}", variable.kind), 0.0, format(color(palette.muted)));
    }
    let label = ui.add(egui::Label::new(text).truncate().sense(egui::Sense::click()));
    if label.double_clicked() && variable.reference > 0 {
        asks.push(Ask::Toggle(path.to_vec(), variable.reference));
    }
}

/// An expanded variable's members (asked for when not come yet).
fn members(
    ui: &mut egui::Ui,
    session: &Session,
    variable: &Variable,
    path: &mut Vec<String>,
    depth: usize,
    asks: &mut Vec<Ask>,
    context: &UiContext<'_>,
) {
    if variable.reference == 0 || !session.expanded.contains(path) {
        return;
    }
    match session.children.get(&variable.reference) {
        Some(children) => {
            for child in children {
                path.push(child.name.clone());
                row(ui, session, child, path, depth + 1, asks, context);
                path.pop();
            }
        }
        None => {
            asks.push(Ask::Toggle(Vec::new(), variable.reference));
            ui.horizontal(|ui| {
                ui.add_space((depth + 1) as f32 * 16.0 + 14.0);
                ui.weak("Collecting data…");
            });
        }
    }
}

/// Do what was asked in the window.
fn answer(world: &mut World, panel: Entity, asks: Vec<Ask>) {
    for ask in asks {
        match ask {
            Ask::Command(command) => {
                if let Some(session) = world.resource::<Debugger>().live() {
                    session.send(command);
                }
            }
            Ask::Stop => crate::stop(world),
            Ask::Restart => {
                if let Some(target) = world.resource::<Debugger>().last.clone() {
                    let result = crate::start(world, target);
                    world.bedtime_mut().notify_failure("Couldn't debug it", result);
                }
            }
            Ask::Mute => {
                let mut breakpoints = world.resource_mut::<Breakpoints>();
                breakpoints.muted = !breakpoints.muted;
            }
            Ask::ViewBreakpoints => show_breakpoints(world),
            Ask::RunToCursor => {
                let _ = crate::run_to_cursor(
                    world,
                    bedtime_workbench::ActionInvocation {
                        action: bedtime_workbench::ActionId::of::<RunToCursor>(),
                        entity: None,
                        source: None,
                    },
                );
            }
            Ask::Tab(tab) => {
                if let Some(mut state) = world.get_mut::<DebugPanel>(panel) {
                    state.tab = tab;
                }
            }
            Ask::Thread(thread) => {
                if let Some(session) = world.resource_mut::<Debugger>().session.as_mut() {
                    session.select_thread(thread);
                }
            }
            Ask::Frame(index) => {
                let mut debugger = world.resource_mut::<Debugger>();
                let watches = debugger.watches.clone();
                if let Some(session) = debugger.session.as_mut() {
                    session.select_frame(index, &watches);
                }
            }
            Ask::Toggle(path, reference) => {
                let mut debugger = world.resource_mut::<Debugger>();
                if let Some(session) = debugger.session.as_mut() {
                    if path.is_empty() {
                        // Members of an expanded variable, still to come.
                        session.request_children(reference);
                    } else if !session.expanded.remove(&path) {
                        session.expanded.insert(path);
                        session.request_children(reference);
                    }
                }
            }
            Ask::AddWatch(expression) => {
                let mut debugger = world.resource_mut::<Debugger>();
                if !debugger.watches.contains(&expression) {
                    debugger.watches.push(expression.clone());
                }
                let watches = vec![expression];
                if let Some(session) = debugger.session.as_mut().filter(|s| s.is_suspended()) {
                    session.evaluate(&watches);
                }
            }
            Ask::RemoveWatch(index) => {
                let mut debugger = world.resource_mut::<Debugger>();
                if index < debugger.watches.len() {
                    debugger.watches.remove(index);
                }
            }
            Ask::Go(file, line) => crate::show_line(world, &file, line),
        }
    }
}

/// Every breakpoint, as IntelliJ's Breakpoints window lists them: by file,
/// each with its enabled box and condition; a click goes to it.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
pub struct BreakpointsPanel;

pub(crate) fn show_breakpoints(world: &mut World) {
    let existing = {
        let mut query = world.query_filtered::<Entity, With<BreakpointsPanel>>();
        query.iter(world).next()
    };
    match existing {
        Some(panel) => {
            let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
        }
        None => {
            let area = {
                let mut query = world.query_filtered::<&bedtime_ui::layouts::InArea, With<DebugPanel>>();
                query.iter(world).next().map(|a| a.0)
            };
            let at = match area {
                Some(area) => Placement::In(area),
                None => below_editors(world),
            };
            let _ = world.bedtime_mut().open_panel_at(BreakpointsPanel, at);
        }
    }
}

impl Panel for BreakpointsPanel {
    const LABEL: &'static str = "Breakpoints";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _panel: Entity) {
        let mut breakpoints = world.resource::<Breakpoints>().clone();
        let before = breakpoints.clone();
        let mut go = None;
        let mut remove = None;
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.checkbox(&mut breakpoints.muted, "Mute breakpoints");
            ui.separator();
            if breakpoints.list.is_empty() {
                ui.weak("No breakpoints. Click the gutter by a line's number, or press Ctrl+F8, to set one.");
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (index, breakpoint) in breakpoints.list.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut breakpoint.enabled, "");
                        let name = breakpoint.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        let label = format!("{name}:{}", breakpoint.line + 1);
                        if ui.add(egui::Button::new(label).frame(false)).clicked() {
                            go = Some((breakpoint.file.clone(), breakpoint.line));
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut breakpoint.condition)
                                .hint_text("condition")
                                .desired_width(180.0)
                                .font(egui::TextStyle::Monospace),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut breakpoint.log)
                                .hint_text("log message (doesn't stop)")
                                .desired_width(200.0)
                                .font(egui::TextStyle::Monospace),
                        );
                        if ui.small_button("✕").on_hover_text("Remove").clicked() {
                            remove = Some(index);
                        }
                        let folder = breakpoint.file.parent().map(bedtime_host::plain_path).unwrap_or_default();
                        ui.weak(folder.display().to_string());
                    });
                }
            });
        });
        let _ = context;
        if let Some(index) = remove {
            breakpoints.list.remove(index);
        }
        if breakpoints != before {
            *world.resource_mut::<Breakpoints>() = breakpoints;
        }
        if let Some((file, line)) = go {
            let options = PathOptions {
                line: Some((line as u32, 0)),
                place: Some(Placement::Largest),
                ..default()
            };
            let _ = world.bedtime_mut().open_path(&file, options);
        }
    }
}
