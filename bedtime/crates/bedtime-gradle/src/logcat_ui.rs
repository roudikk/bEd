//! The Logcat panel, as Android Studio's: the device at the left of its
//! toolbar, the filter (Logcat's query: `package:mine level:warn tag:Foo
//! -tag:chatty text`), Pause and Clear; under it the lines, each its time,
//! app, tag, level (a coloured letter) and message, a message continuing
//! the one before (the same time, process and tag) without them again.
//!
//! Click a line to select it, Shift+click for a range; Ctrl+C copies them
//! as adb wrote them. A right click copies, or filters by the line's tag
//! or app. The list follows new lines while it's at the bottom.
use crate::logcat::{Entry, Level, Logcat};
use bedtime_ui::{BuiltinIcon, UiContext, egui};
use bedtime_workbench::{Panel, PanelsAppExt as _, ShowPanel};
use bevy::prelude::*;

#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default)]
pub struct LogcatPanel;

impl ShowPanel for LogcatPanel {
    const SHOW: &'static str = "android.logcat";
    const SHOW_LABEL: &'static str = "Logcat";
}

/// Opens Logcat.
pub type OpenLogcat = bedtime_workbench::Show<LogcatPanel>;

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Logcat>()
        .init_resource::<crate::logcat::LogcatReport>()
        .register_type::<crate::logcat::LogcatReport>()
        .add_panel::<LogcatPanel>()
        .add_systems(Update, (crate::logcat::update, crate::logcat::report).chain());
}

enum Intent {
    Device(Option<String>),
    Query(String),
    Pause(bool),
    Clear,
    Select(u64, bool),
    Copy,
    CopyMessage(u64),
    AddFilter(String),
}

impl Panel for LogcatPanel {
    const LABEL: &'static str = "Logcat";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _panel: Entity) {
        let mut intents = Vec::new();
        let logcat = world.resource::<Logcat>();
        let margin = context.metrics.spacing[0] * 1.5;
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            toolbar(ui, context, logcat, &mut intents);
            ui.add_space(4.0);
            if logcat.serial().is_none()
                && let Some(problem) = &logcat.problem
            {
                ui.add_space(8.0);
                ui.weak(problem);
                if logcat.shown.is_empty() {
                    return;
                }
            }
            lines(ui, context, logcat, &mut intents);
        });
        let mut logcat = world.resource_mut::<Logcat>();
        for intent in intents {
            match intent {
                Intent::Device(serial) => logcat.chosen = serial,
                Intent::Query(query) => logcat.set_query(query),
                Intent::Pause(paused) => {
                    logcat.paused = paused;
                    if !paused {
                        logcat.refilter();
                    }
                }
                Intent::Clear => logcat.clear(),
                Intent::Select(number, extend) => {
                    logcat.selection = match (extend, logcat.selection) {
                        (true, Some((anchor, _))) => Some((anchor, number)),
                        _ => Some((number, number)),
                    };
                }
                Intent::Copy => {
                    if let Some(text) = logcat.selected_text() {
                        ui.ctx().copy_text(text);
                    }
                }
                Intent::CopyMessage(number) => {
                    if let Some(entry) = logcat.entry(number) {
                        ui.ctx().copy_text(entry.message.clone());
                    }
                }
                Intent::AddFilter(term) => {
                    let query = if logcat.query.trim().is_empty() {
                        term
                    } else {
                        format!("{} {term}", logcat.query.trim())
                    };
                    logcat.set_query(query);
                }
            }
        }
    }
}

/// The device, the filter, Pause and Clear.
fn toolbar(ui: &mut egui::Ui, context: &UiContext<'_>, logcat: &Logcat, intents: &mut Vec<Intent>) {
    let side = context.metrics.font_size;
    let width = ui.available_width();
    let narrow = width < 520.0;
    let height = ui.spacing().interact_size.y.max(side + 8.0);
    ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_max_width(width);
        // The device.
        let current = logcat
            .serial()
            .and_then(|serial| logcat.devices.iter().find(|(online, _)| online == serial))
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| "No device".into());
        egui::ComboBox::from_id_salt("logcat-device")
            .selected_text(egui::RichText::new(current).small())
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(logcat.chosen.is_none(), "The device runs go to")
                    .on_hover_text("The device chosen for Run, else the first connected")
                    .clicked()
                {
                    intents.push(Intent::Device(None));
                }
                for (serial, label) in &logcat.devices {
                    let text = if label == serial { serial.clone() } else { format!("{label}  ({serial})") };
                    if ui.selectable_label(logcat.chosen.as_deref() == Some(serial.as_str()), text).clicked() {
                        intents.push(Intent::Device(Some(serial.clone())));
                    }
                }
                if logcat.devices.is_empty() {
                    ui.weak("No device connected");
                }
            });
        // Pause and Clear at the right; the filter has the room between.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if context
                .frame(ui)
                .icon_button_sized(BuiltinIcon::Trash, side)
                .on_hover_text("Clear Logcat")
                .clicked()
            {
                intents.push(Intent::Clear);
            }
            let (icon, hint) = if logcat.paused {
                (BuiltinIcon::Play, "Resume: show new lines")
            } else {
                (BuiltinIcon::Pause, "Pause: stop showing new lines (they're kept)")
            };
            let pause = context.frame(ui).icon_button_sized(icon, side).on_hover_text(hint);
            if logcat.paused {
                ui.painter().rect_stroke(
                    pause.rect,
                    context.metrics.rounding.max(4.0),
                    egui::Stroke::new(1.5, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            if pause.clicked() {
                intents.push(Intent::Pause(!logcat.paused));
            }
            if !narrow {
                let room = ui.available_width().max(60.0);
                filter(ui, logcat, room, intents);
            }
        });
    });
    // Narrow: the filter on a row of its own, as wide as the panel.
    if narrow {
        ui.add_space(4.0);
        filter(ui, logcat, width, intents);
    }
}

/// The filter: Logcat's query.
fn filter(ui: &mut egui::Ui, logcat: &Logcat, width: f32, intents: &mut Vec<Intent>) {
    let mut query = logcat.query.clone();
    let edit = ui.add(
        egui::TextEdit::singleline(&mut query)
            .id(egui::Id::new("logcat-filter"))
            .hint_text("package:mine level:warn tag:… text (- leaves out)")
            .desired_width(width),
    );
    if edit.changed() {
        intents.push(Intent::Query(query));
    }
}

/// The level's letter on its colour, as Android Studio's.
fn level_colours(level: Level, visuals: &egui::Visuals) -> (egui::Color32, egui::Color32) {
    let dark = visuals.dark_mode;
    let fill = match level {
        Level::Verbose => visuals.weak_text_color().gamma_multiply(0.5),
        Level::Debug => egui::Color32::from_rgb(0x30, 0x6d, 0xb5),
        Level::Info => egui::Color32::from_rgb(0x3c, 0x8a, 0x4e),
        Level::Warn => egui::Color32::from_rgb(0xbf, 0x8a, 0x1f),
        Level::Error => egui::Color32::from_rgb(0xc4, 0x3b, 0x36),
        Level::Assert => egui::Color32::from_rgb(0x8e, 0x4f, 0xb3),
    };
    let ink = if dark { egui::Color32::from_gray(245) } else { egui::Color32::WHITE };
    (fill, ink)
}

/// A tag's colour: the same tag always the same, as Android Studio's.
fn tag_colour(tag: &str, visuals: &egui::Visuals) -> egui::Color32 {
    let palette = if visuals.dark_mode {
        [
            (0x8a, 0xb4, 0xf8),
            (0x81, 0xc9, 0x95),
            (0xf2, 0x8b, 0x82),
            (0xfd, 0xd6, 0x63),
            (0xc5, 0x8a, 0xf9),
            (0x78, 0xd9, 0xec),
            (0xff, 0xab, 0x70),
            (0xa8, 0xc7, 0xfa),
        ]
    } else {
        [
            (0x1a, 0x5f, 0xb4),
            (0x18, 0x80, 0x38),
            (0xc5, 0x22, 0x1f),
            (0x9a, 0x67, 0x00),
            (0x82, 0x2c, 0xc9),
            (0x00, 0x7b, 0x83),
            (0xb0, 0x4a, 0x00),
            (0x3c, 0x4f, 0xa8),
        ]
    };
    let hash = tag.bytes().fold(0u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte as u32));
    let (r, g, b) = palette[hash as usize % palette.len()];
    egui::Color32::from_rgb(r, g, b)
}

/// `text` cut to `cells` characters (an ellipsis at the end), padded to it.
fn column(text: &str, cells: usize) -> String {
    let count = text.chars().count();
    if count > cells {
        let mut cut: String = text.chars().take(cells.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        format!("{text:<cells$}")
    }
}

/// Whether `entry` continues `before`: the same time, process, thread and
/// tag (a message adb split over lines).
fn continues(entry: &Entry, before: Option<&Entry>) -> bool {
    before.is_some_and(|before| {
        before.time == entry.time && before.pid == entry.pid && before.tid == entry.tid && before.tag == entry.tag
    })
}

fn lines(ui: &mut egui::Ui, context: &UiContext<'_>, logcat: &Logcat, intents: &mut Vec<Intent>) {
    let visuals = ui.visuals().clone();
    let font = egui::FontId::monospace(context.metrics.font_size * 0.9);
    let cell = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'm'));
    let row = ui.fonts_mut(|fonts| fonts.row_height(&font)) + 4.0;
    // Columns, in cells: time, app, tag, then the level letter's badge.
    // Narrow (a side panel): the time without its date, no app, a shorter
    // tag, so the message is in view.
    // Very narrow: the tag goes before the message, not in a column.
    let cells = ui.available_width() / cell;
    let narrow = cells < 90.0;
    let tiny = cells < 60.0;
    let (time_cells, app_cells, tag_cells) = match (narrow, tiny) {
        (_, true) => (12, 0, 0),
        (true, false) => (12, 0, 14),
        _ => (18, 24, 22),
    };
    let app_at = (time_cells + 1) as f32 * cell;
    let tag_at = app_at + if app_cells > 0 { (app_cells + 1) as f32 * cell } else { 0.0 };
    let badge_at = if tag_cells > 0 { tag_at + (tag_cells + 1) as f32 * cell } else { tag_at };
    let message_at = badge_at + 3.0 * cell;
    if logcat.shown.is_empty() {
        ui.weak(if logcat.entries.is_empty() {
            "No log lines yet."
        } else {
            "No lines match the filter."
        });
        return;
    }
    let filter_focused = ui.memory(|memory| memory.has_focus(egui::Id::new("logcat-filter")));
    // Ctrl+C copies the selected lines (the filter's own text otherwise).
    if !filter_focused
        && logcat.selection.is_some()
        && ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::Copy)))
    {
        intents.push(Intent::Copy);
    }
    let selected = logcat.selection.map(|(a, b)| (a.min(b), a.max(b)));
    egui::ScrollArea::both()
        .id_salt("logcat-lines")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show_rows(ui, row, logcat.shown.len(), |ui, range| {
            let mut widest = ui.available_width();
            for index in range {
                let number = logcat.shown[index];
                let Some(entry) = logcat.entry(number) else { continue };
                let before = index.checked_sub(1).and_then(|at| logcat.entry(logcat.shown[at]));
                let continuing = continues(entry, before);
                let width = message_at + entry.message.chars().count() as f32 * cell + cell;
                widest = widest.max(width);
                let (rect, response) = ui.allocate_exact_size(egui::vec2(widest, row), egui::Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let painter = ui.painter();
                let is_selected = selected.is_some_and(|(from, to)| (from..=to).contains(&number));
                if is_selected {
                    painter.rect_filled(rect, 0.0, visuals.selection.bg_fill.gamma_multiply(0.55));
                } else if response.hovered() {
                    painter.rect_filled(rect, 0.0, visuals.widgets.hovered.weak_bg_fill.gamma_multiply(0.6));
                }
                let y = rect.center().y;
                let at = |cells: f32| egui::pos2(rect.left() + cells, y);
                let weak = visuals.weak_text_color();
                if !continuing {
                    let time = if narrow { entry.time.split_once(' ').map_or(entry.time.as_str(), |(_, clock)| clock) } else { &entry.time };
                    painter.text(at(0.0), egui::Align2::LEFT_CENTER, column(time, time_cells), font.clone(), weak);
                    if app_cells > 0 {
                        let app = logcat.package(entry).map_or_else(|| format!("pid {}", entry.pid), str::to_owned);
                        painter.text(at(app_at), egui::Align2::LEFT_CENTER, column(&app, app_cells), font.clone(), weak);
                    }
                    if tag_cells > 0 {
                        painter.text(
                            at(tag_at),
                            egui::Align2::LEFT_CENTER,
                            column(&entry.tag, tag_cells),
                            font.clone(),
                            tag_colour(&entry.tag, &visuals),
                        );
                    }
                    let (fill, ink) = level_colours(entry.level, &visuals);
                    let badge = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + badge_at + cell, y),
                        egui::vec2(cell * 1.9, row - 6.0),
                    );
                    painter.rect_filled(badge, 3.0, fill);
                    painter.text(badge.center(), egui::Align2::CENTER_CENTER, entry.level.letter(), font.clone(), ink);
                }
                let ink = match entry.level {
                    Level::Verbose => weak,
                    Level::Warn => visuals.warn_fg_color,
                    Level::Error | Level::Assert => visuals.error_fg_color,
                    _ => visuals.text_color(),
                };
                // Very narrow: "Tag: " before the message, in the tag's colour.
                let mut message_x = message_at;
                if tag_cells == 0 && !continuing {
                    let shown = painter.text(
                        at(message_x),
                        egui::Align2::LEFT_CENTER,
                        format!("{}: ", entry.tag),
                        font.clone(),
                        tag_colour(&entry.tag, &visuals),
                    );
                    message_x += shown.width();
                }
                painter.text(at(message_x), egui::Align2::LEFT_CENTER, &entry.message, font.clone(), ink);
                if response.clicked() {
                    let extend = ui.input(|input| input.modifiers.shift);
                    intents.push(Intent::Select(number, extend));
                    ui.memory_mut(|memory| memory.surrender_focus(egui::Id::new("logcat-filter")));
                }
                response.context_menu(|ui| {
                    if !is_selected {
                        intents.push(Intent::Select(number, false));
                    }
                    if ui.button("Copy").clicked() {
                        intents.push(Intent::Copy);
                        ui.close();
                    }
                    if ui.button("Copy Message").clicked() {
                        intents.push(Intent::CopyMessage(number));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(format!("Filter: tag:{}", entry.tag)).clicked() {
                        intents.push(Intent::AddFilter(format!("tag:{}", entry.tag.replace(' ', ""))));
                        ui.close();
                    }
                    if let Some(app) = logcat.package(entry)
                        && ui.button(format!("Filter: package:{app}")).clicked()
                    {
                        intents.push(Intent::AddFilter(format!("package:{app}")));
                        ui.close();
                    }
                    if ui.button(format!("Leave Out tag:{}", entry.tag)).clicked() {
                        intents.push(Intent::AddFilter(format!("-tag:{}", entry.tag.replace(' ', ""))));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Clear Logcat").clicked() {
                        intents.push(Intent::Clear);
                        ui.close();
                    }
                });
            }
        });
}
