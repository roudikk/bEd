//! Low latency, for an app whose frames are light (a desktop app's, not a
//! game's): each choice here trades one of Bevy's defaults for a key or a
//! click showing sooner, and has an environment variable to compare. An
//! app opts in, where it adds Bevy's plugins:
//!
//! ```rust,ignore
//! App::new().add_plugins((
//!     bedtime_ui::low_latency(DefaultPlugins.build()),
//!     // …
//!     bedtime_ui::LowLatencyPlugin,
//! ))
//! ```
//!
//! An app that runs something heavy in the same world (a game in an editor)
//! leaves it out.
use bevy::{
    app::PluginGroupBuilder, ecs::schedule::SingleThreadedExecutor, prelude::*,
    render::pipelined_rendering::PipelinedRenderingPlugin,
};

/// Update next when egui asks to be drawn, not sooner.
///
/// bevy_egui turns any repaint request into an immediate redraw, so a caret
/// blinking every 250 ms (or a terminal polling every 50 ms) had bEd
/// drawing every frame, a CPU core's worth in a debug build. Here a request
/// for later becomes a timer that wakes winit then ([`WakeTimer`]), and an
/// immediate one stays immediate. While the app updates continuously
/// (effects on, a script driving it) there's nothing to pace. Raw device
/// events (the mouse moving over other windows) don't wake it either: the
/// window's own events do.
///
/// The app's `WinitSettings` are left as they are but for device events:
/// winit redraws at once whenever the update mode changes, so writing each
/// frame's remaining delay into `UpdateMode::Reactive`'s `wait` (as this
/// once did) had a focused editor, whose caret blinks, drawing back to back
/// at the display's rate: a whole core, idle (tools/perf.py `cpu`).
fn wake_when_egui_asks(
    mut contexts: Query<&mut bevy_egui::EguiContext>,
    mut redraws: ResMut<Messages<bevy::window::RequestRedraw>>,
    winit: Option<ResMut<bevy::winit::WinitSettings>>,
    proxy: Option<Res<bevy::winit::EventLoopProxyWrapper>>,
    mut timer: Local<Option<WakeTimer>>,
    mut log_causes: Local<Option<bool>>,
) {
    use bevy::winit::{UpdateMode, WinitSettings};
    use std::time::{Duration, Instant};
    let Some(mut winit) = winit else {
        return;
    };
    if winit.focused_mode == UpdateMode::Continuous {
        return;
    }
    let delay = contexts
        .iter_mut()
        .map(|mut context| context.get_mut().repaint_delay_for(&egui::ViewportId::ROOT))
        .min()
        .unwrap_or(Duration::MAX);
    if delay > Duration::ZERO {
        // Nothing wants drawing at once: what bevy_egui asked for was later.
        redraws.clear();
        if delay < Duration::MAX
            && let Some(proxy) = &proxy
        {
            timer
                .get_or_insert_with(|| WakeTimer::new((**proxy).clone()))
                .wake_at(Instant::now() + delay);
        }
    } else if *log_causes.get_or_insert_with(|| std::env::var_os("BED_REPAINT_CAUSES").is_some()) {
        // What keeps it drawing: `BED_REPAINT_CAUSES=1`.
        for mut context in &mut contexts {
            let causes = context.get_mut().repaint_causes();
            if !causes.is_empty() {
                info!("repaint asked for by {causes:?}");
            }
        }
    }
    let quiet = |mode: UpdateMode| match mode {
        UpdateMode::Reactive { wait, .. } => UpdateMode::Reactive {
            wait,
            react_to_device_events: false,
            react_to_user_events: true,
            react_to_window_events: true,
        },
        continuous => continuous,
    };
    let written = WinitSettings {
        focused_mode: quiet(winit.focused_mode),
        unfocused_mode: quiet(winit.unfocused_mode),
    };
    if winit.focused_mode != written.focused_mode || winit.unfocused_mode != written.unfocused_mode {
        *winit = written;
    }
}

/// How close to its deadline the wake timer stops waiting on its condition
/// variable (coarse on Windows) and sleeps out the rest.
const NEAR: std::time::Duration = std::time::Duration::from_millis(20);

/// A thread that wakes the event loop at the earliest instant asked for.
/// A wake asked for later than one already set changes nothing: the frame
/// that one wakes asks again.
struct WakeTimer {
    shared: std::sync::Arc<(std::sync::Mutex<Option<std::time::Instant>>, std::sync::Condvar)>,
}

impl WakeTimer {
    fn new(proxy: bevy::winit::EventLoopProxy<bevy::winit::WinitUserEvent>) -> Self {
        let shared = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let theirs = shared.clone();
        std::thread::Builder::new()
            .name("bedtime wake timer".into())
            .spawn(move || {
                let (deadline, changed) = &*theirs;
                let mut next = deadline.lock().unwrap();
                loop {
                    match *next {
                        None => next = changed.wait(next).unwrap(),
                        Some(at) => {
                            let now = std::time::Instant::now();
                            if now >= at {
                                *next = None;
                                if proxy.send_event(bevy::winit::WinitUserEvent::WakeUp).is_err() {
                                    return;
                                }
                            } else if at - now > NEAR {
                                // Woken early for a sooner one, or near it.
                                next = changed.wait_timeout(next, at - now - NEAR).unwrap().0;
                            } else {
                                // The rest precisely: a condition variable's wait
                                // ends on Windows' 15.6 ms timer tick, so a
                                // spinner asking every 33 ms drew every 47.
                                // `sleep` uses a high-resolution timer there.
                                drop(next);
                                std::thread::sleep(at - now);
                                next = deadline.lock().unwrap();
                            }
                        }
                    }
                }
            })
            .expect("a thread for waking the window");
        Self { shared }
    }

    fn wake_at(&self, at: std::time::Instant) {
        let (deadline, changed) = &*self.shared;
        let mut next = deadline.lock().unwrap();
        if next.is_none_or(|next| at < next) {
            *next = Some(at);
            changed.notify_one();
        }
    }
}

/// Bevy's plugins without pipelined rendering.
///
/// Pipelined rendering (Bevy's default) draws a frame while the next update
/// runs: more frames when both are heavy, but a key shows a frame later.
/// With light frames, drawing each in its own update is sooner: in
/// tools/latency.swift's timing of bEd, typing to screen went from 27 ms to
/// 16 ms (median, 120 Hz). `BEDTIME_PIPELINED=1` turns pipelining back on,
/// to compare.
pub fn low_latency(plugins: PluginGroupBuilder) -> PluginGroupBuilder {
    let pipelined = std::env::var("BEDTIME_PIPELINED").is_ok_and(|value| value == "1");
    if pipelined || !plugins.contains::<PipelinedRenderingPlugin>() {
        plugins
    } else {
        plugins.disable::<PipelinedRenderingPlugin>()
    }
}

/// Frame pacing, and the single-threaded executor for every schedule.
///
/// Bevy's multi-threaded executor hands a schedule's systems to worker
/// threads and waits on them at each sync point. With small systems that
/// buys nothing, and when other processes keep every core busy (a cargo
/// build) each hand-off waits for a worker to get a turn: in bEd's
/// tests/automation timing with every core busy, an update went from 4.6 ms
/// to 9.5 ms (18 ms worst) on the multi-threaded executor, and stayed at
/// 4.2 ms (6.5 ms worst) on the single-threaded one, which was also a little
/// faster idle. Task pools (async tasks) are unaffected.
/// `BEDTIME_EXECUTOR=multi` turns the multi-threaded executor back on, to
/// compare.
pub struct LowLatencyPlugin;

impl Plugin for LowLatencyPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(bevy_framepace::FramepacePlugin).add_systems(
            PostUpdate,
            wake_when_egui_asks.after(bevy_egui::EguiPostUpdateSet::ProcessOutput),
        );
        // `BEDTIME_UNCAPPED=1`: no frame pacing and no vsync, to measure how
        // many frames a second the app could draw (tools/perf.py `fps`).
        if std::env::var("BEDTIME_UNCAPPED").is_ok_and(|value| value == "1") {
            app.insert_resource(bevy_framepace::FramepaceSettings {
                limiter: bevy_framepace::Limiter::Off,
            })
            .add_systems(Update, |mut windows: Query<&mut Window>| {
                for mut window in &mut windows {
                    if window.present_mode != bevy::window::PresentMode::AutoNoVsync {
                        window.present_mode = bevy::window::PresentMode::AutoNoVsync;
                    }
                }
            });
        }
        // To compare presenting (tools/latency.py): `BEDTIME_PRESENT` =
        // fifo, relaxed, mailbox, immediate or novsync, and
        // `BEDTIME_FRAME_LATENCY` = how many frames may queue (wgpu's
        // default is 2).
        let present = std::env::var("BEDTIME_PRESENT").ok().and_then(|mode| {
            use bevy::window::PresentMode;
            Some(match mode.as_str() {
                "fifo" => PresentMode::Fifo,
                "relaxed" => PresentMode::FifoRelaxed,
                "mailbox" => PresentMode::Mailbox,
                "immediate" => PresentMode::Immediate,
                "novsync" => PresentMode::AutoNoVsync,
                _ => return None,
            })
        });
        let queued = std::env::var("BEDTIME_FRAME_LATENCY")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .and_then(std::num::NonZero::new);
        if present.is_some() || queued.is_some() {
            app.add_systems(Update, move |mut windows: Query<&mut Window>| {
                for mut window in &mut windows {
                    if let Some(present) = present
                        && window.present_mode != present
                    {
                        window.present_mode = present;
                    }
                    if queued.is_some() && window.desired_maximum_frame_latency != queued {
                        window.desired_maximum_frame_latency = queued;
                    }
                }
            });
        }
    }

    /// After every plugin has built and finished, so every schedule exists,
    /// in the main world and the render world alike.
    fn cleanup(&self, app: &mut App) {
        if std::env::var("BEDTIME_EXECUTOR").is_ok_and(|value| value == "multi") {
            return;
        }
        for sub_app in app.sub_apps_mut().iter_mut() {
            if let Some(mut schedules) = sub_app.world_mut().get_resource_mut::<Schedules>() {
                for (_, schedule) in schedules.iter_mut() {
                    schedule.set_executor(SingleThreadedExecutor::new());
                }
            }
        }
    }
}
