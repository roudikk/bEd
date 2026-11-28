//! Running the workspace's apps (bedtime's `gradle`, for a Gradle build):
//! its plugin, and the Run controls in the titlebar's tools. A dropdown of
//! the build's run targets (choosing one only selects it), and a button that
//! runs the selected one, or stops it while it runs.
use bedtime::gradle::{self, Discovery, RunTargets};
use bedtime::ui::{BuiltinIcon, Icon, UiContext, egui};
use bedtime::workbench::{Action, BedtimeWorldExt as _};
use bevy::prelude::*;

pub struct BedRunPlugin;

impl Plugin for BedRunPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(gradle::GradlePlugin)
            .init_resource::<StopIcon>();
    }
}

/// A filled square, on the button that stops a run.
#[derive(Resource)]
pub struct StopIcon(pub Handle<Icon>);

impl FromWorld for StopIcon {
    fn from_world(world: &mut World) -> Self {
        let svg = br##"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><rect x="3" y="3" width="10" height="10" rx="1.5" fill="#000"/></svg>"##;
        let icon = Icon::from_svg(svg).expect("the stop icon must be valid");
        Self(world.resource_mut::<Assets<Icon>>().add(icon))
    }
}

/// What a target runs on, as an icon.
pub fn target_icon(target: &gradle::project::RunTarget) -> BuiltinIcon {
    use gradle::project::TargetKind;
    match &target.kind {
        TargetKind::Desktop => BuiltinIcon::Monitor,
        TargetKind::HotReload => BuiltinIcon::Flame,
        TargetKind::Android { .. } => BuiltinIcon::Android,
        TargetKind::Ios { .. } => BuiltinIcon::Smartphone,
        TargetKind::Web => BuiltinIcon::Globe,
        TargetKind::Test { .. } => BuiltinIcon::Play,
        TargetKind::Jvm if target.label.to_lowercase().contains("server") => BuiltinIcon::Server,
        TargetKind::Jvm => BuiltinIcon::Terminal,
        TargetKind::Cargo { .. } => BuiltinIcon::Play,
        TargetKind::Command { .. } => BuiltinIcon::Terminal,
    }
}

/// A titlebar dropdown as IntelliJ's run widget is: on a tile like the
/// tools' (rounded, quiet at rest, brighter under the pointer, pressed while
/// open), `icon` then, 6 points on, `text`, then a chevron. Scripts find it
/// as a combo box showing `text`.
fn dropdown(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    popup: egui::Id,
    icon: Option<(BuiltinIcon, egui::Color32)>,
    text: &str,
) -> egui::Response {
    use bedtime::ui::theme::{color, mix};
    const HEIGHT: f32 = 28.0;
    const PADDING: f32 = 8.0;
    const ICON: f32 = 16.0;
    const GAP: f32 = 6.0;
    const CHEVRON: f32 = 8.0;
    let p = &context.theme.palette;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, color(p.text));
    let icon_width = if icon.is_some() { ICON + GAP } else { 0.0 };
    let width = PADDING + icon_width + galley.size().x.min(200.0) + GAP + CHEVRON + PADDING;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, HEIGHT), egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::WidgetType::ComboBox);
        info.enabled = enabled;
        info.current_text_value = Some(text.to_owned());
        info
    });
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    let (t, pressed) = {
        let frame = context.frame(ui);
        (
            frame.animate_bool(
                response.id.with("tile-hover"),
                response.hovered() || response.has_focus(),
            ),
            frame.animate_bool(
                response.id.with("tile-press"),
                open || response.is_pointer_button_down_on(),
            ),
        )
    };
    let fill = color(mix(
        mix(mix(p.background, p.text, 0.07), p.text, t * 0.1),
        p.text,
        pressed * 0.12,
    ));
    let stroke = color(mix(p.background, p.border, 0.8 + t * 0.2));
    let painter = ui.painter_at(rect.expand(1.0));
    painter.rect(rect, 6.0, fill, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let mut x = rect.left() + PADDING;
    if let Some((icon, ink)) = icon {
        let ink = if enabled { ink } else { ink.gamma_multiply(0.4) };
        context
            .frame(ui)
            .icon_tinted(icon, [x, rect.center().y - ICON / 2.0], ICON, ink);
        x += ICON + GAP;
    }
    let ink = color(mix(p.muted, p.text, if enabled { 0.85 + t * 0.15 } else { 0.3 }));
    let chevron_left = rect.right() - PADDING - CHEVRON;
    let text_rect = egui::Rect::from_x_y_ranges(x..=chevron_left - GAP, rect.y_range());
    painter
        .with_clip_rect(text_rect)
        .galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, ink);
    let c = egui::pos2(chevron_left + CHEVRON / 2.0, rect.center().y);
    painter.line(
        vec![
            c + egui::vec2(-CHEVRON / 2.0, -CHEVRON / 4.0),
            c + egui::vec2(0.0, CHEVRON / 4.0),
            c + egui::vec2(CHEVRON / 2.0, -CHEVRON / 4.0),
        ],
        egui::Stroke::new(1.4, ink),
    );
    response
}

/// The Run controls, right to left (the button, then the dropdown), in a
/// Gradle build's workspace; nothing elsewhere.
pub fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) {
    let Some(targets) = world.get_resource::<RunTargets>() else {
        return;
    };
    if !targets.has_targets() {
        return;
    }
    let status = targets.status.clone();
    let preparing = targets.is_preparing();
    let listed = targets.targets.clone();
    let selected = gradle::last_target(world)
        .or_else(|| listed.iter().find(|target| target.unavailable.is_none()))
        .cloned();
    let running = gradle::running(world)
        .next()
        .map(|(id, _)| id.to_owned());

    ui.add_space(10.0);
    let mut chosen = None;
    let mut debug = None;
    let mut picked = None;
    let mut stop = false;
    let mut refresh = false;
    let mut edit_targets = false;
    // Stop (rightmost, as IntelliJ's) while anything runs: the selected
    // target if it's running, else all of them.
    let selected_running = selected.as_ref().is_some_and(|target| {
        gradle::running(world).any(|(id, _)| id == target.id)
    });
    if running.is_some() {
        let icon = world.resource::<StopIcon>().0.clone();
        let red = bedtime::ui::theme::color(context.theme.palette.error);
        let response = context.frame(ui).icon_tile_button(icon, 16.0, Some(red));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Stop"));
        let label = match (&selected, selected_running) {
            (Some(target), true) => format!("Stop {}", target.label),
            _ => "Stop all runs".to_owned(),
        };
        context.frame(ui).tooltip(&response, label);
        stop = response.clicked();
    }
    // Debug, between Run and Stop as IntelliJ has it: a JVM run or test,
    // its JVM waiting for bEd's debugger.
    let debuggable = selected.as_ref().is_some_and(|target| {
        matches!(
            target.kind,
            gradle::project::TargetKind::Desktop | gradle::project::TargetKind::Jvm
        )
    });
    ui.add_enabled_ui(debuggable && !preparing, |ui| {
        let green = bedtime::ui::theme::color(context.theme.palette.success);
        let response = context.frame(ui).icon_tile_button(BuiltinIcon::Debug, 16.0, Some(green));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Debug"));
        let tip = match &selected {
            Some(target) if debuggable => format!("Debug {}", target.label),
            Some(target) => format!("{} can't be debugged", target.label),
            None => "Nothing to debug".to_owned(),
        };
        context.frame(ui).tooltip(&response, tip);
        if response.clicked() {
            debug = selected.clone();
        }
    });
    // Run, always: another target runs beside what's running; the selected
    // one, running, runs again.
    let enabled = selected.is_some() && !preparing;
    ui.add_enabled_ui(enabled, |ui| {
        let green = bedtime::ui::theme::color(context.theme.palette.success);
        let icon = if selected_running {
            BuiltinIcon::RotateCcw
        } else {
            BuiltinIcon::Play
        };
        let response = context.frame(ui).icon_tile_button(icon, 16.0, Some(green));
        let tip = match (&selected, preparing, selected_running) {
            (_, true, _) => "Getting the Android device ready…".to_owned(),
            (Some(target), _, true) => format!("Rerun {}", target.label),
            (Some(target), _, false) => format!("Run {}", target.label),
            (None, _, _) => "Nothing to run".to_owned(),
        };
        context.frame(ui).tooltip(&response, tip);
        if response.clicked() {
            chosen = selected.as_ref().map(|target| target.id.clone());
        }
    });

    // An Android target's device, between it and Run, as Android Studio has
    // it: what's online, then the virtual devices (started when run on).
    let android = selected
        .as_ref()
        .is_some_and(|target| matches!(target.kind, gradle::project::TargetKind::Android { .. }));
    let mut list_devices = false;
    let mut device_picked = None;
    if android {
        let devices = world.resource::<gradle::AndroidDevices>();
        let list = devices.list.clone();
        let listing = devices.is_listing();
        let current = gradle::selected_device(world).cloned();
        if list.is_empty() && !listing {
            list_devices = true;
        }
        let text = match (&current, listing) {
            (Some(device), _) => device.label.clone(),
            (None, true) => "Looking for devices…".to_owned(),
            (None, false) => "No devices".to_owned(),
        };
        let popup = egui::Id::new(("run-device", context.surface));
        let icon = current.as_ref().map(|device| {
            let icon = if device.is_emulator() {
                BuiltinIcon::Monitor
            } else {
                BuiltinIcon::Smartphone
            };
            (icon, ui.visuals().text_color())
        });
        let response = dropdown(ui, context, popup, icon, &text);
        egui::Popup::menu(&response)
            .id(popup)
            .show(|ui| {
                // Opened: what's connected may have changed.
                list_devices = true;
                ui.set_min_width(240.0);
                let row = |ui: &mut egui::Ui, device: &gradle::devices::Device, note: &str| {
                    ui.horizontal(|ui| {
                        let icon = if device.is_emulator() {
                            BuiltinIcon::Monitor
                        } else {
                            BuiltinIcon::Smartphone
                        };
                        let ink = if device.is_online() {
                            bedtime::ui::theme::color(context.theme.palette.success)
                        } else {
                            ui.visuals().weak_text_color()
                        };
                        context.frame(ui).icon(icon, 16.0, ink);
                        let current = current.as_ref().is_some_and(|c| c.id == device.id);
                        let clicked = ui
                            .add(egui::Button::selectable(current, &device.label))
                            .clicked();
                        if !note.is_empty() {
                            ui.weak(note);
                        }
                        clicked
                    })
                    .inner
                };
                let online: Vec<_> = list.iter().filter(|device| device.is_online()).collect();
                let offline: Vec<_> = list.iter().filter(|device| !device.is_online()).collect();
                if !online.is_empty() {
                    ui.weak("Running devices");
                    for device in online {
                        if row(ui, device, "") {
                            device_picked = Some(device.id.clone());
                        }
                    }
                }
                if !offline.is_empty() {
                    ui.weak("Virtual devices");
                    for device in offline {
                        if row(ui, device, "starts when run") {
                            device_picked = Some(device.id.clone());
                        }
                    }
                }
                if listing {
                    ui.weak("Looking for devices…");
                } else if list.is_empty() {
                    ui.weak("No devices: connect one, or make a virtual device in Android Studio");
                }
            });
    }

    let text = match (&selected, &status) {
        (Some(target), _) => target.label.clone(),
        (None, Discovery::Discovering) => "Listing run targets…".to_owned(),
        (None, _) => "No run targets".to_owned(),
    };
    // IntelliJ's run widget: what it runs on and its name on one button,
    // the icon a little apart from the name, a chevron after it.
    let icon = selected.as_ref().map(|target| {
        let icon = target_icon(target);
        let ink = bedtime::ui::icon_tint(icon)
            .map(|rgb| bedtime::ui::theme::color(bedtime::ui::tint(&context.theme.palette, rgb)))
            .unwrap_or_else(|| ui.visuals().text_color());
        (icon, ink)
    });
    let popup = egui::Id::new(("run-targets", context.surface));
    let response = dropdown(ui, context, popup, icon, &text);
    egui::Popup::menu(&response)
        .id(popup)
        .show(|ui| {
            ui.set_min_width(response.rect.width().max(240.0));
            for target in &listed {
                let current = selected.as_ref().is_some_and(|s| s.id == target.id);
                let enabled = target.unavailable.is_none();
                let response = ui
                    .horizontal(|ui| {
                        let mut ink = ui.visuals().text_color();
                        if !enabled {
                            ink = ink.gamma_multiply(0.45);
                        }
                        context.frame(ui).icon(target_icon(target), 16.0, ink);
                        ui.add_enabled(enabled, egui::Button::selectable(current, &target.label))
                    })
                    .inner;
                let response = match &target.unavailable {
                    Some(reason) => response.on_disabled_hover_text(format!("Can't run: {reason}")),
                    None => response.on_hover_text(target.task.clone().unwrap_or_default()),
                };
                if response.clicked() {
                    picked = Some(target.id.clone());
                }
            }
            match &status {
                Discovery::Discovering => {
                    ui.weak("Listing run targets…");
                }
                Discovery::Failed(error) => {
                    ui.weak(error.lines().next().unwrap_or_default());
                }
                _ if listed.is_empty() => {
                    ui.weak("The build has nothing to run");
                }
                _ => {}
            }
            ui.separator();
            if ui.button(<gradle::RefreshRunTargets as Action>::LABEL).clicked() {
                refresh = true;
            }
            if ui
                .button(<gradle::EditRunTargets as Action>::LABEL)
                .on_hover_text("The project's own targets, in .bed/run.toml: a name and a command each, checked in for everyone")
                .clicked()
            {
                edit_targets = true;
            }
        });

    if chosen.is_none()
        && picked.is_none()
        && !stop
        && !refresh
        && !edit_targets
        && !list_devices
        && device_picked.is_none()
        && debug.is_none()
    {
        return;
    }
    // After this frame's drawing.
    world.commands().queue(move |world: &mut World| {
        if stop {
            gradle::stop(world);
        }
        if edit_targets {
            if let Err(error) = gradle::open_run_targets(world) {
                world.bedtime_mut().notify(bedtime::workbench::Notification::error(format!("Edit Run Targets: {error}")));
            }
        }
        if refresh {
            gradle::refresh(world);
        }
        if list_devices {
            gradle::refresh_devices(world);
        }
        if let Some(id) = device_picked {
            gradle::select_device(world, &id);
        }
        if let Some(id) = picked {
            gradle::select(world, &id);
        }
        if let Some(id) = chosen {
            let result = gradle::run(world, &id);
            world.bedtime_mut().notify_failure("Couldn't run it", result);
        }
        if let Some(target) = debug {
            gradle::select(world, &target.id);
            let result = bedtime::debug::start(world, bedtime::debug::Target::Gradle(target));
            world.bedtime_mut().notify_failure("Couldn't debug it", result);
        }
    });
}
