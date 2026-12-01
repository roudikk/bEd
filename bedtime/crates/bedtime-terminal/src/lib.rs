//! Local terminal panels. Workbench owns the runtime's lifetime; the terminal
//! worker alone owns the PTY and emulator. Drawing never starts or reaps a child.
mod blocks;
mod color;
mod input;
mod integration;
mod paste;
mod process_title;
mod tabs;
pub use tabs::{RenameTerminal, SplitTerminal};
mod shell;
pub mod shell_bridge;
mod sprites;
mod status;
pub mod terminal;
pub mod terminal_input;
pub mod terminal_links;
pub mod terminal_pty;
mod view;

use crate::{
    terminal::{Terminal, TerminalTheme},
    terminal_pty::{PtyEvent, TerminalCommand, TerminalPty},
};
use bedtime_ui::{BuiltinIcon, Theme, UiContext, egui};
use bedtime_workbench::BedtimeWorldExt as _;
use bedtime_workbench::ActionAppExt as _;
use bedtime_workbench::PanelsAppExt as _;
#[cfg(feature = "persistence")]
use bedtime_workbench::persistence::ReflectPersist;
use bedtime_workbench::{
    Keybindings, ManagedTask, ManagedWork, Panel, PanelInstance, PanelPresentation, Root,
    WorkStatus,
};
use bevy::prelude::*;
use std::{collections::VecDeque, io, process::ExitStatus, sync::Arc};
use view::{TerminalInput, TerminalView};

pub use crate::{
    blocks::{CommandBlock, command_blocks},
    terminal::TerminalSnapshot,
    terminal_pty::{PtyOptions as TerminalOptions, TerminalShell, WindowSize},
};
pub use shell::{
    ShellCommandsAppExt, ShellInvocation, ShellReply, handle_shell_command, run_shell_command,
    shell_socket_path,
};

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerminalSystems {
    Update,
}

impl bedtime_workbench::ShowPanel for TerminalPanel {
    const SHOW: &'static str = "terminal.show";
    const SHOW_KEYS: &'static [bedtime_workbench::KeyChord] = &[bedtime_workbench::KeyChord::new(
        bedtime_workbench::Modifiers::CONTROL,
        KeyCode::Backquote,
    )];
}

fn new_terminal(
    world: &mut World,
    _: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let terminal = world.bedtime_mut().open_panel(TerminalPanel::default());
    world
        .get_entity(terminal)
        .map(|_| ())
        .map_err(|_| "The terminal couldn't be placed".into())
}

/// Another terminal, in the area of the one `New` ran for.
fn new_terminal_here(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let area = invocation
        .entity
        .and_then(|panel| world.get::<bedtime_workbench::InArea>(panel))
        .map(|area| area.0)
        .ok_or("The terminal isn't in an area")?;
    world.spawn((
        TerminalPanel::default(),
        bedtime_workbench::Place::in_area(area),
    ));
    world.flush();
    Ok(())
}

/// Clear Buffer, as IntelliJ's terminal has it (Cmd+K on macOS, Ctrl+K
/// elsewhere): the scrollback and the screen are cleared, and the shell
/// draws its prompt, with what's typed at it, at the top. Ctrl+L still goes
/// to the shell, which clears its screen as it would in any terminal.
pub struct ClearBuffer;

impl bedtime_workbench::Action for ClearBuffer {
    const KEY: &'static str = "terminal.clear_buffer";
    const LABEL: &'static str = "Clear Buffer";
    const DEFAULT_KEYS: &'static [bedtime_workbench::KeyChord] =
        &[bedtime_workbench::KeyChord::primary(KeyCode::KeyK)];
}

fn clear_buffer(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let mut panel = invocation
        .entity
        .and_then(|panel| world.get_mut::<TerminalPanel>(panel))
        .ok_or("No terminal is focused")?;
    panel.clear_buffer = true;
    Ok(())
}

/// Find in the terminal (Ctrl+F): through the scrollback, Enter for the
/// older match, Shift+Enter the newer.
pub struct FindInTerminal;

impl bedtime_workbench::Action for FindInTerminal {
    const KEY: &'static str = "terminal.find";
    const LABEL: &'static str = "Find in Terminal";
    const DEFAULT_KEYS: &'static [bedtime_workbench::KeyChord] =
        &[bedtime_workbench::KeyChord::primary(KeyCode::KeyF)];
}

fn find_in_terminal(
    world: &mut World,
    invocation: bedtime_workbench::ActionInvocation,
) -> bedtime_workbench::ActionResult {
    let mut panel = invocation
        .entity
        .and_then(|panel| world.get_mut::<TerminalPanel>(panel))
        .ok_or("No terminal is focused")?;
    let query = panel.find.take().map(|(query, _)| query).unwrap_or_default();
    panel.find = Some((query, true));
    Ok(())
}

/// The find bar over a terminal; what it asks of the terminal.
fn find_bar(ui: &mut egui::Ui, state: &mut TerminalPanel, found: Option<(usize, usize)>) -> Vec<TerminalInput> {
    let mut inputs = Vec::new();
    let Some((query, focus)) = &mut state.find else {
        return inputs;
    };
    let mut close = false;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(view::PADDING.x as i8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // The buttons and the count at the right; the field takes the rest.
                let mut step = None;
                let field = ui
                    .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text("Close (Esc)").clicked() {
                            close = true;
                        }
                        if ui.small_button("↓").on_hover_text("Newer (Shift+Enter)").clicked() {
                            step = Some(true);
                        }
                        if ui.small_button("↑").on_hover_text("Older (Enter)").clicked() {
                            step = Some(false);
                        }
                        let count = match found {
                            Some((at, of)) => format!("{at}/{of}"),
                            None if query.is_empty() => String::new(),
                            None => "No matches".to_owned(),
                        };
                        ui.weak(count);
                        ui.add(
                            egui::TextEdit::singleline(query)
                                .desired_width(ui.available_width().min(320.0))
                                .hint_text("Find in terminal"),
                        )
                    })
                    .inner;
                if std::mem::take(focus) {
                    field.request_focus();
                }
                let find = |forward: bool, again: bool| {
                    TerminalInput::Command(TerminalCommand::Find {
                        query: query.clone(),
                        forward,
                        again,
                    })
                };
                if field.changed() {
                    inputs.push(find(false, false));
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    step = Some(ui.input(|i| i.modifiers.shift));
                    field.request_focus();
                }
                if let Some(forward) = step {
                    inputs.push(find(forward, true));
                }
                if field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
    if close {
        state.find = None;
        inputs.push(TerminalInput::Command(TerminalCommand::Find {
            query: String::new(),
            forward: false,
            again: false,
        }));
    }
    inputs
}

/// Installs the terminal's ordinary Update system. Requires the
/// application's Workbench and UI plugins; installs no windows or renderer.
pub struct TerminalPlugin;

impl Plugin for TerminalPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<TerminalPanel>()
            .register_action::<ClearBuffer>()
            .register_action::<FindInTerminal>()
            .add_panel_opened_by::<TerminalPanel>(bedtime_workbench::Handler::new(new_terminal))
            .init_resource::<shell::ShellCommands>()
            .add_systems(Startup, shell::initialize)
            .add_systems(
                Update,
                (
                    update_terminals,
                    report_finished_commands,
                    open_links,
                    shell::poll,
                )
                    .chain()
                    .in_set(TerminalSystems::Update),
            )
            .add_systems(Last, shell::shutdown.after(bevy::app::OnAppExitSystems));
        {
            use bedtime_workbench::status::StatusAppExt;
            app.add_panel_status::<TerminalPanel>(status::item);
        }
        tabs::install(app);
    }
}

/// Child status, separate from the scoped runtime: an exited shell's emulator
/// remains available for scrolling, selection and copying until the panel closes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalStatus {
    Pending,
    Starting,
    Running,
    Stopping,
    Exited(Option<ExitStatus>),
    Failed(String),
    /// Its shell was taken to another panel (`take_session`).
    Moved,
}

/// One panel owns one local shell. Explicitly supplied launch options survive
/// panel initialization. Editing options affects the next start/restart only.
/// Saved with the layout as a panel only: a restored one starts a fresh shell.
/// Without a working directory, the shell starts in the workbench's `Root`.
#[bedtime_ui::panel]
#[derive(Reflect)]
#[reflect(Component, Default)]
#[cfg_attr(feature = "persistence", reflect(Persist))]
// New, with a terminal focused, is another terminal beside it.
#[require(
    bedtime_workbench::ActionHandler<bedtime_workbench::New> = bedtime_workbench::ActionHandler::new(bedtime_workbench::Handler::new(new_terminal_here)),
    bedtime_workbench::ActionHandler<ClearBuffer> = bedtime_workbench::ActionHandler::new(bedtime_workbench::Handler::new(clear_buffer)),
    bedtime_workbench::ActionHandler<FindInTerminal> = bedtime_workbench::ActionHandler::new(bedtime_workbench::Handler::new(find_in_terminal)),
)]
pub struct TerminalPanel {
    #[reflect(ignore)]
    pub options: TerminalOptions,
    #[reflect(ignore)]
    status: TerminalStatus,
    #[reflect(ignore)]
    runtime: Option<Runtime>,
    #[reflect(ignore)]
    snapshot: Arc<TerminalSnapshot>,
    #[reflect(ignore)]
    view: TerminalView,
    #[reflect(ignore)]
    size: Option<WindowSize>,
    #[reflect(ignore)]
    theme: Option<TerminalTheme>,
    #[reflect(ignore)]
    drawn: bool,
    #[reflect(ignore)]
    action: Option<Action>,
    #[reflect(ignore)]
    restart_after_stop: bool,
    #[reflect(ignore)]
    error: Option<String>,
    /// Commands finished since last reported (shell integration).
    #[reflect(ignore)]
    finished: Vec<(Option<i32>, Option<std::time::Duration>)>,
    /// Links clicked, opened in `Update`.
    #[reflect(ignore)]
    links: Vec<terminal_links::LinkTarget>,
    /// The tab's title, rather than what's running (`TerminalPanel::command`).
    #[reflect(ignore)]
    title: Option<String>,
    /// Ctrl+C to send, applied next update (`interrupt`).
    #[reflect(ignore)]
    interrupt: bool,
    /// Clear Buffer, applied next update.
    #[reflect(ignore)]
    clear_buffer: bool,
    /// A run's panel (`show_run_header`): a header names it and says how
    /// it's doing, with Rerun and Stop.
    #[reflect(ignore)]
    run_header: bool,
    /// Its header's Stop was pressed (`take_stop_request`).
    #[reflect(ignore)]
    stop_requested: bool,
    /// Find in the terminal (Ctrl+F): what's typed, and whether its field
    /// still needs focus.
    #[reflect(ignore)]
    find: Option<(String, bool)>,
}

// A saturated backend pauses new process input while this bounded, ordered
// handoff is retried. Releases/focus cleanup must not be dropped on WouldBlock.
const MAX_PENDING_INPUTS: usize = 512;
const MAX_PENDING_BYTES: usize = 4 * 1024 * 1024;

/// A running shell between panels: from `TerminalPanel::take_session` to
/// `TerminalPanel::resume`. Dropped, it stops the shell.
pub struct TerminalSession {
    options: TerminalOptions,
    status: TerminalStatus,
    runtime: Runtime,
    snapshot: Arc<TerminalSnapshot>,
    view: TerminalView,
    finished: Vec<(Option<i32>, Option<std::time::Duration>)>,
}

impl TerminalSession {
    /// The shell's task, to give it an owner while it's between panels and
    /// then to its new panel (`ManagedWork::set_owner`).
    pub fn work_id(&self) -> bedtime_workbench::WorkId {
        self.runtime.task.id
    }
}

struct Runtime {
    shell_token: Option<String>,
    pty: TerminalPty,
    pending_inputs: VecDeque<TerminalInput>,
    task: ManagedTask<Result<(), String>>,
    size: WindowSize,
    theme: Option<TerminalTheme>,
}

#[derive(Clone, Copy)]
enum Action {
    Stop,
    Restart,
}

impl Default for TerminalPanel {
    fn default() -> Self {
        Self {
            options: TerminalOptions::default(),
            status: TerminalStatus::Pending,
            runtime: None,
            snapshot: Terminal::new_text_only(80, 24).snapshot(),
            view: TerminalView::default(),
            size: None,
            theme: None,
            drawn: false,
            action: None,
            restart_after_stop: false,
            error: None,
            finished: Vec::new(),
            links: Vec::new(),
            title: None,
            interrupt: false,
            clear_buffer: false,
            run_header: false,
            stop_requested: false,
            find: None,
        }
    }
}

impl TerminalPanel {
    pub fn new(options: TerminalOptions) -> Self {
        Self {
            options,
            ..Self::default()
        }
    }

    /// A panel that runs `program` with `args` in `directory` rather than a
    /// shell, its tab titled `title`. Output, colours and Ctrl+C work as in a
    /// shell; when the program exits the panel keeps its output, and Restart
    /// runs it again.
    pub fn command(
        title: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
        directory: impl Into<std::path::PathBuf>,
    ) -> Self {
        let mut panel = Self::new(TerminalOptions {
            working_directory: Some(directory.into()),
            shell: Some(TerminalShell::new(program, args)),
            ..TerminalOptions::default()
        });
        panel.title = Some(title.into());
        panel
    }

    pub fn status(&self) -> &TerminalStatus {
        &self.status
    }

    /// The tab's own title, if it has one rather than naming what runs.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn set_title(&mut self, title: Option<String>) {
        self.title = title;
    }

    /// Whether its process is starting or running (not stopping or exited).
    pub fn is_running(&self) -> bool {
        matches!(
            self.status,
            TerminalStatus::Pending | TerminalStatus::Starting | TerminalStatus::Running
        ) && self.action.is_none()
            && !self.restart_after_stop
    }

    /// Send Ctrl+C, as if typed: the program can stop on its own terms
    /// (a build cancels, a server shuts down). Applied next update.
    pub fn interrupt(&mut self) {
        self.interrupt = true;
    }

    /// Show the header of a run, as IntelliJ's Run window has: its title and
    /// how it's doing (running, finished, failed), with Rerun and Stop.
    pub fn show_run_header(&mut self, shown: bool) {
        self.run_header = shown;
    }

    /// Whether the run header's Stop was pressed since last asked: whoever
    /// started the run stops it, as its own Stop would (Ctrl+C sent first is
    /// already on its way).
    pub fn take_stop_request(&mut self) -> bool {
        std::mem::take(&mut self.stop_requested)
    }

    /// Take the running shell out of this panel, to carry it to another
    /// (`resume`): the process, its screen, scrollback and queued input, and
    /// its shell commands (`+open` answers the panel it's in). `None` unless
    /// the shell is starting or running with nothing pending (stop, restart).
    ///
    /// This panel keeps a copy of the screen and is left `Moved`; restarting
    /// it starts a fresh shell. The shell's task still belongs to this panel:
    /// move it (`ManagedWork::set_owner` with `TerminalSession::work_id`)
    /// before despawning the panel, or the shell stops with it.
    pub fn take_session(&mut self) -> Option<TerminalSession> {
        if !matches!(
            self.status,
            TerminalStatus::Starting | TerminalStatus::Running
        ) || self.action.is_some()
            || self.restart_after_stop
        {
            return None;
        }
        let runtime = self.runtime.take()?;
        let status = std::mem::replace(&mut self.status, TerminalStatus::Moved);
        Some(TerminalSession {
            options: self.options.clone(),
            status,
            runtime,
            snapshot: self.snapshot.clone(),
            view: std::mem::take(&mut self.view),
            finished: std::mem::take(&mut self.finished),
        })
    }

    /// A panel for a shell taken from another (`take_session`). It's resized
    /// and recoloured to fit when first drawn. Make it the owner of the
    /// session's task (`ManagedWork::set_owner`).
    pub fn resume(session: TerminalSession) -> Self {
        Self {
            options: session.options,
            status: session.status,
            runtime: Some(session.runtime),
            snapshot: session.snapshot,
            view: session.view,
            finished: session.finished,
            ..Self::default()
        }
    }

    /// None until the worker has started its child. A PID is observation only,
    /// never a restoration descriptor or an authorization to signal a process.
    pub fn process_id(&self) -> Option<u32> {
        let pid = self.runtime.as_ref()?.pty.process_id();
        (pid != 0).then_some(pid)
    }

    /// Latest immutable viewport; hidden output is parsed continuously, but a
    /// hidden view may retain an older viewport until it is drawn again.
    pub fn snapshot(&self) -> &Arc<TerminalSnapshot> {
        &self.snapshot
    }

    /// The shell's name, once started.
    pub fn shell_name(&self) -> Option<&str> {
        Some(self.runtime.as_ref()?.pty.shell_name())
    }

    /// What's running in the foreground (the shell when idle), as the PTY
    /// worker last observed it: reading it never queries the OS.
    pub fn foreground_process_name(&self) -> Option<String> {
        self.runtime
            .as_ref()?
            .pty
            .foreground_process_name()
            .filter(|name| !name.is_empty())
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().or(match &self.status {
            TerminalStatus::Failed(error) => Some(error.as_str()),
            _ => None,
        })
    }

    /// Stop the child while retaining its transcript. Pending user input is
    /// discarded so backpressure cannot block termination. Applied next update.
    pub fn stop(&mut self) {
        self.action = Some(Action::Stop);
    }

    /// Cancel and finish the old runtime before starting a fresh terminal. Applied
    /// by the next update; never overlaps two child lifetimes for one panel.
    pub fn restart(&mut self) {
        self.action = Some(Action::Restart);
    }
}

/// A run's header: a coloured mark and its title, how it's doing, and at the
/// right Rerun (green) and Stop (red), on tiles.
fn run_header(ui: &mut egui::Ui, context: &UiContext<'_>, state: &mut TerminalPanel) {
    let palette = &context.theme.palette;
    let color = bedtime_ui::theme::color;
    let running = matches!(
        state.status,
        TerminalStatus::Pending | TerminalStatus::Starting | TerminalStatus::Running
    );
    let (mark, status, ink) = match &state.status {
        TerminalStatus::Pending | TerminalStatus::Starting => {
            (BuiltinIcon::Play, "Starting…".to_owned(), palette.success)
        }
        TerminalStatus::Running => (BuiltinIcon::Play, "Running".to_owned(), palette.success),
        TerminalStatus::Stopping => (BuiltinIcon::Pause, "Stopping…".to_owned(), palette.warning),
        TerminalStatus::Exited(Some(exit)) if exit.success() => {
            (BuiltinIcon::Info, "Finished".to_owned(), palette.success)
        }
        TerminalStatus::Exited(Some(exit)) => (
            BuiltinIcon::CircleAlert,
            format!("Failed ({exit})"),
            palette.error,
        ),
        TerminalStatus::Exited(None) => (BuiltinIcon::Info, "Stopped".to_owned(), palette.muted),
        TerminalStatus::Failed(error) => (
            BuiltinIcon::CircleAlert,
            format!("Couldn't start: {}", error.lines().next().unwrap_or_default()),
            palette.error,
        ),
        TerminalStatus::Moved => (BuiltinIcon::Info, "Moved".to_owned(), palette.muted),
    };
    let fill = bedtime_ui::theme::mix(palette.panel_background, ink, 0.08);
    egui::Frame::new()
        .fill(color(fill))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The buttons first (from the right), then what's left for the
            // mark, how it's doing and its title.
            let row = egui::vec2(ui.available_width(), 26.0);
            ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let stop = ui
                    .add_enabled_ui(running, |ui| {
                        context.frame(ui).icon_tile_button(
                            BuiltinIcon::Stop,
                            14.0,
                            Some(color(palette.error)),
                        )
                    })
                    .inner;
                context.frame(ui).tooltip(&stop, "Stop".to_owned());
                if stop.clicked() {
                    state.interrupt();
                    state.stop_requested = true;
                }
                let rerun = context.frame(ui).icon_tile_button(
                    BuiltinIcon::RotateCcw,
                    14.0,
                    Some(color(palette.success)),
                );
                context.frame(ui).tooltip(&rerun, "Rerun".to_owned());
                if rerun.clicked() {
                    state.restart();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    context.frame(ui).icon(mark, 16.0, color(ink));
                    ui.label(egui::RichText::new(&status).strong().color(color(ink)));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(state.title.as_deref().unwrap_or("Run"))
                                .color(color(palette.text)),
                        )
                        .truncate(),
                    );
                });
            });
        });
    if let Some(error) = state.error() {
        ui.colored_label(color(palette.error), error);
    }
}

impl Panel for TerminalPanel {
    const LABEL: &'static str = "Terminal";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let focused = world
            .get::<PanelPresentation>(panel)
            .is_some_and(|p| p.focused);
        let window_focused = world
            .get::<Window>(context.surface)
            .is_some_and(|w| w.focused);
        let prior_capture = world.get::<bedtime_ui::UiCapture>(context.surface);
        let allow_interaction = window_focused
            && ui.is_enabled()
            // Not while a modal is up; a text field focused elsewhere (an
            // editor) keeps its keys, but a click here (a Ctrl-click on a
            // link, say) is this terminal's, as it is in IntelliJ.
            && !prior_capture.is_some_and(|capture| capture.modal)
            && !ui.ctx().any_popup_open()
            && ui.ctx().memory(|m| m.top_modal_layer().is_none());
        let reserved = reserved_shortcuts(world, panel);
        let mut clipboard = world
            .get_resource::<bedtime_clipboard::Clipboard>()
            .cloned();
        let mut paste_error = None;
        let mut panel_state = world.get_mut::<Self>(panel).unwrap();
        let state = &mut *panel_state;
        state.drawn = true;
        // The newest output: the worker may have published since Update
        // (which runs after drawing) last looked.
        if let Some(runtime) = &state.runtime {
            state.snapshot = runtime.pty.snapshot();
        }
        state.theme = Some(terminal_theme(context.theme));
        state.view.motion = context.motion;
        // Relative paths in the output are the shell's (OSC 7), else where
        // it started.
        state.view.directory = state
            .snapshot
            .current_directory
            .clone()
            .or_else(|| state.options.working_directory.clone());

        let snapshot = state.snapshot.clone();
        let accepts_input = matches!(state.status, TerminalStatus::Running)
            && state
                .runtime
                .as_ref()
                .is_none_or(|runtime| runtime.pending_inputs.is_empty());
        if state.run_header {
            run_header(ui, context, state);
        }
        // A healthy shell needs no second header beneath the workbench tab.
        // Keep lifecycle/recovery information visible only when it is useful.
        if !state.run_header && (!accepts_input || state.error().is_some()) {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: view::PADDING.x as i8,
                    right: view::PADDING.x as i8,
                    top: view::PADDING.y as i8,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    if !accepts_input {
                        // A command panel names its program, not a shell.
                        let what = if state.title.is_some() { "Process" } else { "Shell" };
                        ui.horizontal(|ui| {
                            match &state.status {
                                TerminalStatus::Pending | TerminalStatus::Starting => {
                                    ui.weak(format!("Starting {}…", what.to_lowercase()));
                                }
                                TerminalStatus::Running => {
                                    ui.weak("Input paused: waiting for the terminal worker…");
                                }
                                TerminalStatus::Stopping => {
                                    ui.weak("Stopping…");
                                }
                                TerminalStatus::Exited(Some(exit)) => {
                                    ui.weak(format!("{what} exited: {exit}"));
                                }
                                TerminalStatus::Exited(None) => {
                                    ui.weak(format!("{what} stopped"));
                                }
                                TerminalStatus::Failed(_) => {
                                    ui.weak("Terminal unavailable");
                                }
                                TerminalStatus::Moved => {
                                    ui.weak("Shell moved to another terminal");
                                }
                            }
                            if matches!(
                                state.status,
                                TerminalStatus::Exited(_)
                                    | TerminalStatus::Failed(_)
                                    | TerminalStatus::Moved
                            ) && ui.small_button("Restart").clicked()
                            {
                                state.restart();
                            }
                        });
                    }
                    if let Some(error) = state.error() {
                        ui.colored_label(
                            bedtime_ui::theme::color(context.theme.palette.error),
                            error,
                        );
                    }
                });
        }
        let find_inputs = find_bar(ui, state, snapshot.found);
        let output = ui
            .scope(|ui| {
                // Not interactive behind a menu or modal, but drawn as it
                // is: a disabled Ui fades, and the text went grey whenever
                // a dropdown opened.
                if !allow_interaction {
                    ui.style_mut().visuals.disabled_alpha = 1.0;
                    ui.disable();
                }
                state.view.show(
                    ui,
                    &snapshot,
                    context.theme,
                    context.metrics.font_size,
                    focused,
                    accepts_input,
                    &reserved,
                )
            })
            .inner;
        state.size = Some(output.size);
        if let Some(link) = output.link {
            state.links.push(link);
        }
        let inputs = output
            .inputs
            .into_iter()
            .filter_map(|input| match input {
                TerminalInput::PasteClipboard(bridged) => {
                    match paste::clipboard_paste(clipboard.as_mut(), bridged) {
                        Ok(text) => {
                            text.map(|text| TerminalInput::Command(TerminalCommand::Paste(text)))
                        }
                        Err(error) => {
                            paste_error = Some(format!("Couldn't paste: {error}"));
                            None
                        }
                    }
                }
                input => Some(input),
            })
            .chain(find_inputs)
            .collect();
        send_inputs(state, inputs);
        if let Some(error) = paste_error {
            world.write_message(bedtime_ui::UiError(error));
        }
    }
}

fn send_inputs(state: &mut TerminalPanel, inputs: Vec<TerminalInput>) {
    let Some(runtime) = &mut state.runtime else {
        return;
    };
    if !matches!(runtime.task.status(), WorkStatus::Running) {
        return;
    }
    let count = runtime.pending_inputs.len().saturating_add(inputs.len());
    let bytes = runtime
        .pending_inputs
        .iter()
        .chain(&inputs)
        .fold(0usize, |total, input| {
            total.saturating_add(match input {
                TerminalInput::Bytes(bytes) => bytes.len(),
                TerminalInput::Command(
                    TerminalCommand::Text(text) | TerminalCommand::Paste(text),
                ) => text.len(),
                TerminalInput::Command(TerminalCommand::Key(event)) => {
                    event.text.as_ref().map_or(0, String::len)
                }
                _ => 0,
            })
        });
    if count > MAX_PENDING_INPUTS || bytes > MAX_PENDING_BYTES {
        // Do not discard an arbitrary release and leave the child believing a
        // key/button is held. Overflow stops this runtime explicitly instead.
        runtime.pending_inputs.clear();
        runtime.task.cancel();
        state.view.suspend();
        state.status =
            TerminalStatus::Failed("Terminal input backlog limit exceeded; runtime stopped".into());
        return;
    }
    runtime.pending_inputs.extend(inputs);
    while let Some(input) = runtime.pending_inputs.pop_front() {
        let result = match input {
            TerminalInput::Command(command) => {
                if !runtime.pty.is_alive()
                    && matches!(
                        command,
                        TerminalCommand::Key(_)
                            | TerminalCommand::Text(_)
                            | TerminalCommand::Paste(_)
                            | TerminalCommand::Focus(_)
                    )
                {
                    continue;
                }
                runtime
                    .pty
                    .try_command(command)
                    .map_err(|(command, error)| (TerminalInput::Command(command), error))
            }
            TerminalInput::Bytes(bytes) if runtime.pty.is_alive() => runtime
                .pty
                .write(&bytes)
                .map_err(|error| (TerminalInput::Bytes(bytes), error)),
            TerminalInput::Bytes(_) => continue,
            // Resolved by `draw` before inputs are sent.
            TerminalInput::PasteClipboard(_) => continue,
        };
        if let Err((input, error)) = result {
            if error.kind() == io::ErrorKind::WouldBlock {
                runtime.pending_inputs.push_front(input);
            } else {
                // A permanently rejected input must not let a later Enter run
                // an unintended partial line or strand earlier held input.
                runtime.pending_inputs.clear();
                runtime.task.cancel();
                state.view.suspend();
                state.status = TerminalStatus::Failed(format!(
                    "Terminal input rejected; runtime stopped: {error}"
                ));
            }
            break;
        }
    }
}

/// Commands that ran a while (10 s) and finished while you weren't looking
/// at their terminal are reported as notifications.
pub const NOTIFY_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

fn report_finished_commands(world: &mut World) {
    let window_focused = world
        .query::<&Window>()
        .iter(world)
        .any(|window| window.focused);
    let mut reports = Vec::new();
    for (mut panel, instance, presentation) in world
        .query::<(
            &mut TerminalPanel,
            &PanelInstance,
            Option<&PanelPresentation>,
        )>()
        .iter_mut(world)
    {
        let watching = window_focused && presentation.is_some_and(|p| p.focused);
        for (status, duration) in panel.finished.drain(..) {
            let Some(duration) = duration.filter(|d| *d >= NOTIFY_AFTER && !watching) else {
                continue;
            };
            let took = format_duration(duration);
            reports.push(match status {
                Some(status) if status != 0 => bedtime_workbench::Notification::error(format!(
                    "{}: a command failed (exit {status}) after {took}",
                    instance.title
                )),
                _ => bedtime_workbench::Notification::info(format!(
                    "{}: a command finished after {took}",
                    instance.title
                )),
            });
        }
    }
    for report in reports {
        world.bedtime_mut().notify(report);
    }
}

/// Open clicked links: files in the app (`open_path`, relative to the
/// shell's directory), web and mail links as the app opens those
/// (`open_externally`: the system's browser, unless the app has its own way).
fn open_links(world: &mut World) {
    use bedtime_workbench::{BedtimeWorldExt, Notification, PathOptions};
    let mut clicked = Vec::new();
    for (entity, mut panel) in world
        .query::<(Entity, &mut TerminalPanel)>()
        .iter_mut(world)
    {
        let directory = panel
            .snapshot
            .current_directory
            .clone()
            .or_else(|| panel.options.working_directory.clone());
        clicked.extend(
            panel
                .links
                .drain(..)
                .map(|link| (entity, link, directory.clone())),
        );
    }
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    // Opened from the terminal: somewhere else than on it.
    for (panel, link, directory) in clicked {
        let found = match link {
            terminal_links::LinkTarget::External(url) => {
                Err(world.bedtime_mut().open_externally_from(&url, panel))
            }
            terminal_links::LinkTarget::File {
                host: Some(host), ..
            } => Err(Err(format!("That file is on another computer ({host})"))),
            terminal_links::LinkTarget::File {
                host: None,
                path,
                position,
            } => terminal_links::resolve_file(&path, directory.as_deref(), root.as_deref())
                .map(|path| (path, position))
                .ok_or_else(|| format!("{}: there's no such file", path.display()))
                .map_err(Err),
            terminal_links::LinkTarget::Source {
                file,
                package,
                position,
            } => root
                .as_deref()
                .and_then(|root| terminal_links::find_source(root, &file, &package))
                .map(|path| (path, position))
                .ok_or_else(|| format!("{file} isn't in the project"))
                .map_err(Err),
        };
        let result = match found {
            Err(result) => result,
            Ok((path, position)) => {
                let options = PathOptions {
                    line: position.map(|(line, column)| (line.max(0) as u32, column.max(0) as u32)),
                    place: Some(bedtime_workbench::Placement::From(panel)),
                    ..Default::default()
                };
                world
                    .bedtime_mut()
                    .open_path(&path, options)
                    .map(|_| ())
                    .map_err(|error| format!("{}: {error}", path.display()))
            }
        };
        if let Err(error) = result {
            world.bedtime_mut().notify(Notification::warning(error));
        }
    }
}

fn format_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

/// One visible execution point for startup, restart, status and snapshot handoff.
/// Polls world-owned PTY work regardless of selected layout.
fn update_terminals(
    mut panels: Query<(Entity, &mut TerminalPanel, &mut PanelInstance)>,
    mut scope: ResMut<ManagedWork>,
    shell: Res<shell::ShellCommands>,
    root: Option<Res<Root>>,
    waker: Option<Res<bedtime_ui::UiWaker>>,
) {
    let waker = waker.map(|waker| waker.clone()).unwrap_or_default();
    // Once a terminal is shown, one not drawn yet (a tab behind it,
    // restored with the workspace) starts its shell too, at the shown one's
    // size, and is resized when it's shown: else it waited, and showed
    // nothing but a cursor for as long as the shell took to start once its
    // tab was clicked. With none shown, none starts.
    let shown_size = panels.iter().find_map(|(_, state, _)| state.size);
    for (panel, mut state, mut instance) in &mut panels {
        if state.size.is_none() && matches!(state.status, TerminalStatus::Pending) {
            state.size = shown_size;
        }
        // A shell without a folder of its own starts in the workbench's.
        if state.options.working_directory.is_none()
            && let Some(root) = &root
        {
            state.options.working_directory = Some(root.0.clone());
        }
        update_terminal(panel, &mut state, &mut scope, &shell, &waker);

        // The PTY worker owns OS process queries, including quiet/hidden jobs.
        // This reads its cached observation; OSC titles do not rename the tab.
        let name = state.runtime.as_ref().map(|runtime| {
            runtime
                .pty
                .foreground_process_name()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| runtime.pty.shell_name().to_owned())
        });
        let title: String = state
            .title
            .as_deref()
            .or(name.as_deref())
            .unwrap_or(TerminalPanel::LABEL)
            .chars()
            .filter(|ch| !ch.is_control())
            .take(64)
            .collect();
        let title = if title.is_empty() {
            TerminalPanel::LABEL.into()
        } else {
            title
        };
        if instance.title != title {
            instance.title = title;
        }
    }
}

fn update_terminal(
    panel: Entity,
    state: &mut TerminalPanel,
    scope: &mut ManagedWork,
    shell: &shell::ShellCommands,
    waker: &bedtime_ui::UiWaker,
) {
    if !state.drawn {
        let cleanup = state.view.suspend();
        send_inputs(state, cleanup);
    }
    send_inputs(state, Vec::new());
    if std::mem::take(&mut state.interrupt)
        && matches!(state.status, TerminalStatus::Running)
    {
        send_inputs(state, vec![TerminalInput::Bytes(vec![0x03])]);
    }
    if std::mem::take(&mut state.clear_buffer) {
        send_inputs(
            state,
            vec![TerminalInput::Command(TerminalCommand::ClearBuffer)],
        );
    }
    if let Some(action) = state.action.take() {
        state.error = None;
        match action {
            Action::Restart => {
                state.restart_after_stop = true;
                if let Some(runtime) = &mut state.runtime {
                    runtime.pending_inputs.clear();
                    runtime.task.cancel();
                    state.status = TerminalStatus::Stopping;
                }
            }
            Action::Stop => {
                // The retained exited emulator ignores Stop and emits no second
                // exit event. Repeated/application Stop is deliberately a no-op.
                if matches!(
                    state.status,
                    TerminalStatus::Running | TerminalStatus::Starting
                ) && state
                    .runtime
                    .as_ref()
                    .is_some_and(|runtime| runtime.pty.is_alive())
                {
                    // Termination bypasses a pending write whose byte budget is
                    // exhausted. Backend Stop needs no input reservation and
                    // clears its accepted write backlog on the owner thread.
                    state.runtime.as_mut().unwrap().pending_inputs.clear();
                    state.view.suspend();
                    send_inputs(state, vec![TerminalInput::Command(TerminalCommand::Stop)]);
                    if !matches!(state.status, TerminalStatus::Failed(_)) {
                        state.status = TerminalStatus::Stopping;
                    }
                }
            }
        }
    }

    if let Some(runtime) = &mut state.runtime {
        let pty = &mut runtime.pty;
        for event in pty.poll() {
            match event {
                PtyEvent::Exited(exit) => state.status = TerminalStatus::Exited(exit),
                PtyEvent::Error(error) => state.status = TerminalStatus::Failed(error),
                PtyEvent::CommandFinished { status, duration } => {
                    state.finished.push((status, duration));
                }
            }
        }
        if matches!(state.status, TerminalStatus::Starting)
            && pty.process_id() != 0
            && pty.is_alive()
        {
            state.status = TerminalStatus::Running;
        }
        state.snapshot = pty.snapshot();
        if state.drawn {
            if let Some(size) = state.size.filter(|size| *size != runtime.size) {
                match pty.resize(size) {
                    Ok(()) => runtime.size = size,
                    Err(error) => state.error = Some(error.to_string()),
                }
            }
            if state.theme != runtime.theme
                && let Some(theme) = &state.theme
            {
                match pty.command(TerminalCommand::Theme(theme.clone())) {
                    Ok(()) => runtime.theme = state.theme.clone(),
                    Err(error) => state.error = Some(error.to_string()),
                }
            }
            pty.request_snapshot();
        }
        match runtime.task.status() {
            WorkStatus::Failed(error) => state.status = TerminalStatus::Failed(error),
            WorkStatus::Finished => {
                if let Ok(Err(error)) = runtime.task.try_recv() {
                    state.status = TerminalStatus::Failed(error);
                }
            }
            WorkStatus::Cancelling | WorkStatus::Cancelled
                if !state.restart_after_stop
                    && !matches!(state.status, TerminalStatus::Failed(_)) =>
            {
                state.status = TerminalStatus::Stopping;
            }
            _ => {}
        }
    }

    if state.restart_after_stop
        && state.runtime.as_ref().is_none_or(|runtime| {
            !matches!(
                runtime.task.status(),
                WorkStatus::Running | WorkStatus::Cancelling
            )
        })
    {
        // Cancellation discards ManagedTask's return value. Re-read the
        // terminal mailbox after completion and require positive cleanup proof.
        // WorkStatus::Cancelled alone must never admit an overlapping child.
        let cleanup_confirmed = state.runtime.as_mut().is_none_or(|runtime| {
            for event in runtime.pty.poll() {
                if let PtyEvent::Error(error) = event {
                    state.error = Some(error);
                }
            }
            runtime.pty.cleanup_confirmed()
        });
        state.restart_after_stop = false;
        if cleanup_confirmed {
            state.runtime = None;
            state.status = TerminalStatus::Pending;
            state.error = None;
            state.snapshot = Terminal::new_text_only(80, 24).snapshot();
            state.view = TerminalView::default();
        } else {
            state.status = TerminalStatus::Failed(
                "Terminal cleanup could not be confirmed; restart refused".into(),
            );
        }
    }

    if matches!(state.status, TerminalStatus::Pending)
        && let Some(size) = state.size
    {
        let result = start_terminal(panel, state, size, scope, shell, waker);
        if let Err(error) = result {
            state.status = TerminalStatus::Failed(error);
        }
    }
    state.drawn = false;
}

fn start_terminal(
    panel: Entity,
    state: &mut TerminalPanel,
    size: WindowSize,
    scope: &mut ManagedWork,
    shell: &shell::ShellCommands,
    waker: &bedtime_ui::UiWaker,
) -> Result<(), String> {
    let mut terminal = Terminal::new_text_only(size.num_cols as usize, size.num_lines as usize);
    if let Some(theme) = &state.theme {
        terminal.set_theme(theme);
    }
    let mut options = state.options.clone();
    integration::apply(&mut options);
    let shell_token = shell.configure(&mut options, panel)?;
    if !options.env_remove.iter().any(|name| name == "TERM_PROGRAM") {
        options
            .env
            .entry("TERM_PROGRAM".into())
            .or_insert_with(|| "bed".into());
    }
    let (pty, worker) =
        TerminalPty::prepare_terminal(options, size, terminal).map_err(|e| e.to_string())?;
    let waker = waker.clone();
    let worker = worker.with_waker(move || waker.wake());
    let task = scope.spawn_task(Some(panel), "Terminal", move |cancel| {
        worker
            .run(|| cancel.is_cancelled())
            .map_err(|e| e.to_string())
    })?;
    state.snapshot = pty.snapshot();
    state.runtime = Some(Runtime {
        shell_token,
        pty,
        pending_inputs: VecDeque::new(),
        task,
        size,
        theme: state.theme.clone(),
    });
    state.status = TerminalStatus::Starting;
    Ok(())
}

/// The chords that run an app action with the terminal focused (a global
/// one, or the terminal's own) are left for it (resolved after drawing);
/// the terminal owns its other raw control and navigation keys, so an
/// editor's Ctrl+L (Select Line) doesn't take the shell's Ctrl+L.
fn reserved_shortcuts(world: &mut World, panel: Entity) -> Vec<egui::KeyboardShortcut> {
    use bedtime_workbench::Modifiers;
    let Some(bindings) = world.get_resource::<Keybindings>() else {
        return Vec::new();
    };
    let actions = world.bedtime().actions();
    let mut chords: Vec<_> = bindings
        .chords()
        .filter(|chord| actions.claims_chord(*chord, Some(panel)))
        .collect();
    chords.dedup();
    chords
        .into_iter()
        .filter_map(|chord| {
            let key = bevy_egui::helpers::bevy_to_egui_physical_key(&chord.key)?;
            let flags = chord.modifiers.resolved();
            let ctrl = flags.contains(Modifiers::CONTROL);
            let meta = flags.contains(Modifiers::META);
            Some(egui::KeyboardShortcut::new(
                egui::Modifiers {
                    alt: flags.contains(Modifiers::ALT),
                    ctrl,
                    shift: flags.contains(Modifiers::SHIFT),
                    mac_cmd: meta,
                    command: if cfg!(target_os = "macos") {
                        meta
                    } else {
                        ctrl
                    },
                },
                key,
            ))
        })
        .collect()
}

fn terminal_theme(theme: &Theme) -> TerminalTheme {
    // The shared core ensures theme contrast while retaining shell OSC overrides
    // independently of host updates. Explicit xterm/truecolor output stays intact.
    TerminalTheme::new(
        theme.palette.panel_background,
        theme.palette.text,
        theme.palette.terminal,
    )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn test_layout(world: &mut bevy::prelude::World) -> bevy::prelude::Entity {
    let layout = world.bedtime_mut().layouts_mut().create("Test").unwrap();
    if world.bedtime().layouts().active().is_none() {
        world.bedtime_mut().layouts_mut().activate(layout).unwrap();
    }
    layout
}
