//! The settings panel (`ui` feature): every registered setting, in the
//! section it was declared in, for whichever layer is chosen, then the
//! keyboard shortcuts. Add
//! `SettingsPanelPlugin` to have it, and `Show<SettingsPanel>`, which opens
//! it.
use crate::settings::ui;
use crate::*;
use bedtime_persistence::{StoreId, Stores};
use bedtime_ui::{UiContext, egui};
use bevy::prelude::*;

impl crate::ShowPanel for SettingsPanel {
    const SHOW: &'static str = "settings.show";
    const SHOW_KEYS: &'static [KeyChord] = &[KeyChord::primary(KeyCode::Comma)];
}

/// Where a layer is saved, shown under the layer tabs: set by whoever adds
/// the layers (workspaces does). Nothing's shown without it.
#[derive(Resource, Clone, Copy)]
pub struct SettingsLocation(pub fn(&World, StoreId) -> Option<String>);

/// The settings panel and the action that opens it.
pub struct SettingsPanelPlugin;

impl Plugin for SettingsPanelPlugin {
    fn build(&self, app: &mut App) {
        app.add_panel_opened_by::<SettingsPanel>(Handler::new(open_settings))
            .add_menu_item_labelled::<Show<SettingsPanel>>(
                StandardMenu::App,
                "settings",
                "Settings…",
            );
    }
}

/// The settings open already, focused; else new in the largest area, as a
/// page of its own rather than squeezed into a side area.
fn open_settings(world: &mut World, _: ActionInvocation) -> ActionResult {
    let open = world
        .bedtime()
        .layouts()
        .active()
        .and_then(|layout| world.bedtime().layouts().find::<SettingsPanel>(layout));
    match open {
        Some(panel) => world.bedtime_mut().layouts_mut().focus_panel(panel),
        None => world
            .bedtime_mut()
            .open_panel_at(SettingsPanel, Placement::Largest)
            .map(|_| ()),
    }
}

#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, crate::persistence::Persist)]
pub struct SettingsPanel;

impl Panel for SettingsPanel {
    const LABEL: &'static str = "Settings";

    /// As Zed's: a sidebar with search and the sections, and the settings
    /// at the right, each a row with its description and its control.
    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _: Entity) {
        let id = ui.id().with("settings-panel");
        let mut query: String = ui.data(|d| d.get_temp(id.with("query"))).unwrap_or_default();
        let mut jump: Option<String> = ui.data_mut(|d| d.remove_temp(id.with("jump")));
        let current: Option<String> = ui.data(|d| d.get_temp(id.with("current")));
        let sections: Vec<&'static str> = world
            .get_resource::<ui::SettingsUi>()
            .map(|registry| registry.sections().into_iter().map(|(name, _)| name).collect())
            .unwrap_or_default();
        const KEYS: &str = "Keyboard Shortcuts";
        let palette = &context.theme.palette;
        let full = ui.available_rect_before_wrap();
        // Narrow: no sidebar (search stays, over the settings).
        let sidebar_width = if full.width() >= 600.0 {
            (full.width() * 0.24).clamp(160.0, 240.0)
        } else {
            0.0
        };
        let sidebar = egui::Rect::from_min_size(full.min, egui::vec2(sidebar_width, full.height()));
        let content = egui::Rect::from_min_max(egui::pos2(sidebar.right() + 1.0, full.top()), full.max);
        ui.painter().rect_filled(
            sidebar,
            0.0,
            bedtime_ui::theme::color(bedtime_ui::theme::mix(palette.panel_background, palette.text, 0.03)),
        );
        ui.painter().vline(
            sidebar.right(),
            sidebar.y_range(),
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );
        ui.allocate_rect(full, egui::Sense::hover());

        // The sidebar: search, then the sections.
        let narrow = sidebar_width == 0.0;
        let search_rect = if narrow {
            egui::Rect::from_min_size(full.min + egui::vec2(16.0, 10.0), egui::vec2(full.width() - 32.0, 30.0))
        } else {
            sidebar.shrink2(egui::vec2(10.0, 12.0))
        };
        let mut side = ui.new_child(egui::UiBuilder::new().max_rect(search_rect));
        let search = side.add(
            egui::TextEdit::singleline(&mut query)
                .hint_text("Search settings…")
                .desired_width(f32::INFINITY),
        );
        if search.changed() {
            ui.data_mut(|d| d.insert_temp(id.with("query"), query.clone()));
        }
        side.add_space(10.0);
        if !narrow { egui::ScrollArea::vertical()
            .id_salt(id.with("sections"))
            .auto_shrink([false, false])
            .show(&mut side, |side| {
                for name in sections.iter().copied().chain(std::iter::once(KEYS)) {
                    let selected = current.as_deref() == Some(name);
                    let text = egui::RichText::new(name);
                    let text = if selected { text.strong() } else { text };
                    let row = side.add(
                        egui::Button::selectable(selected, text)
                            .frame_when_inactive(selected)
                            .min_size(egui::vec2(
                                side.available_width(),
                                side.spacing().interact_size.y + 8.0,
                            ))
                            .right_text(""),
                    );
                    if row.clicked() {
                        jump = Some(name.to_owned());
                        if !query.is_empty() {
                            query.clear();
                            ui.data_mut(|d| d.insert_temp(id.with("query"), String::new()));
                        }
                    }
                }
            }); }

        // The settings.
        let content = if narrow {
            egui::Rect::from_min_max(full.min + egui::vec2(0.0, 44.0), full.max)
        } else {
            content
        };
        let mut main = ui.new_child(egui::UiBuilder::new().max_rect(content.shrink2(egui::vec2(22.0, 12.0))));
        let main = &mut main;
        let Some(layer) = ui::layer_tabs(main, world, |_, label| label.to_owned()) else {
            return;
        };
        let location = world
            .get_resource::<SettingsLocation>()
            .and_then(|location| (location.0)(world, layer));
        if let Some(location) = location {
            main.add(egui::Label::new(egui::RichText::new(location).small().weak()).truncate());
        }
        let errors = [
            world.bedtime().settings().error(layer),
            world
                .get_resource::<Stores>()
                .and_then(|stores| stores.error_in(layer))
                .map(str::to_owned),
        ];
        for error in errors.into_iter().flatten() {
            main.colored_label(main.visuals().error_fg_color, error);
        }
        let top = main.cursor().top();
        let mut drawn = Vec::new();
        egui::ScrollArea::vertical()
            .id_salt(id.with("settings"))
            .auto_shrink([false, false])
            .show(main, |ui| {
                drawn = ui::sections_matching(ui, world, context, layer, &query, jump.as_deref());
                let keys = query.trim().is_empty()
                    || ui::matches(&query, KEYS, Some("keymap keys bindings"), "");
                if keys {
                    let rect = ui::heading(ui, KEYS);
                    if jump.as_deref() == Some(KEYS) {
                        ui.scroll_to_rect(rect, Some(egui::Align::Min));
                    }
                    drawn.push((KEYS, rect.top()));
                    crate::ui::keybindings_section(ui, world, context, layer);
                }
                if drawn.is_empty() {
                    ui.add_space(20.0);
                    ui.weak(format!("No settings match \u{201c}{query}\u{201d}"));
                }
                ui.add_space(40.0);
            });
        // The section in view: the last whose heading is near the top.
        let line = top + 60.0;
        let current = drawn
            .iter()
            .rev()
            .find(|(_, y)| *y <= line)
            .or(drawn.first())
            .map(|(name, _)| (*name).to_owned());
        ui.data_mut(|d| {
            if let Some(name) = current {
                d.insert_temp(id.with("current"), name);
            } else {
                d.remove::<String>(id.with("current"));
            }
        });
    }
}
