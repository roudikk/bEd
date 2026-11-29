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

    /// A sidebar with search and the sections; the section chosen is a
    /// page of its own at the right: its title, the layer tabs, and its
    /// settings on a card. A search shows what matches in every section.
    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, _: Entity) {
        let id = ui.id().with("settings-panel");
        let mut query: String = ui.data(|d| d.get_temp(id.with("query"))).unwrap_or_default();
        let sections: Vec<&'static str> = world
            .get_resource::<ui::SettingsUi>()
            .map(|registry| registry.sections().into_iter().map(|(name, _)| name).collect())
            .unwrap_or_default();
        const KEYS: &str = "Keyboard Shortcuts";
        let pages: Vec<&'static str> = sections.iter().copied().chain(std::iter::once(KEYS)).collect();
        let mut page: String = ui
            .data(|d| d.get_temp::<String>(id.with("page")))
            .filter(|page| pages.contains(&page.as_str()))
            .unwrap_or_else(|| pages[0].to_owned());
        let palette = &context.theme.palette;
        let full = ui.available_rect_before_wrap();
        // Narrow: the pages in a menu over the settings instead.
        let narrow = full.width() < 600.0;
        let sidebar_width = if narrow { 0.0 } else { (full.width() * 0.24).clamp(170.0, 250.0) };
        let sidebar = egui::Rect::from_min_size(full.min, egui::vec2(sidebar_width, full.height()));
        ui.allocate_rect(full, egui::Sense::hover());
        if !narrow {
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
        }

        // The sidebar: search, then the pages.
        let search_rect = if narrow {
            egui::Rect::from_min_size(full.min + egui::vec2(16.0, 10.0), egui::vec2(full.width() - 32.0, 64.0))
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
        let searching = !query.trim().is_empty();
        let choose = |name: &str, query: &mut String, ui: &egui::Ui| {
            ui.data_mut(|d| d.insert_temp(id.with("page"), name.to_owned()));
            if !query.is_empty() {
                query.clear();
                ui.data_mut(|d| d.insert_temp(id.with("query"), String::new()));
            }
        };
        if narrow {
            egui::ComboBox::from_id_salt(id.with("pages"))
                .width(side.available_width())
                .selected_text(page.as_str())
                .show_ui(&mut side, |menu| {
                    for name in &pages {
                        if menu.selectable_label(page == *name, *name).clicked() {
                            choose(name, &mut query, ui);
                            page = (*name).to_owned();
                        }
                    }
                });
        } else {
            egui::ScrollArea::vertical()
                .id_salt(id.with("sections"))
                .auto_shrink([false, false])
                .show(&mut side, |side| {
                    for name in &pages {
                        let selected = !searching && page == *name;
                        let text = egui::RichText::new(*name);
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
                            choose(name, &mut query, ui);
                            page = (*name).to_owned();
                        }
                    }
                });
        }

        // The page.
        let content = if narrow {
            // Below the search and the pages' menu, however tall they are.
            egui::Rect::from_min_max(egui::pos2(full.left(), side.min_rect().bottom() + 2.0), full.max)
        } else {
            egui::Rect::from_min_max(egui::pos2(sidebar.right() + 1.0, full.top()), full.max)
        };
        // A readable measure, centred in a wide panel.
        let inner = content.shrink2(egui::vec2(28.0, 18.0));
        let width = inner.width().min(860.0);
        let inner = egui::Rect::from_min_size(
            egui::pos2(inner.center().x - width / 2.0, inner.top()),
            egui::vec2(width, inner.height()),
        );
        let mut main = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        // Nothing on the page paints over the sidebar.
        main.set_clip_rect(content.intersect(ui.clip_rect()));
        let main = &mut main;
        let title = if searching { "Search".to_owned() } else { page.clone() };
        let size = main.style().text_styles[&egui::TextStyle::Heading].size * 1.25;
        main.label(egui::RichText::new(title).size(size).strong());
        main.add_space(6.0);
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
        main.add_space(14.0);
        // Every section measured once, unseen (and untouchable), as the panel
        // first opens: the first time one is chosen it's drawn as it stays,
        // not once with its controls' widths guessed, then moved.
        let warmed = id.with("measured");
        if !main.data(|data| data.get_temp::<bool>(warmed).unwrap_or(false)) {
            main.data_mut(|data| data.insert_temp(warmed, true));
            let mut unseen = main.new_child(
                egui::UiBuilder::new()
                    .id_salt(warmed)
                    .max_rect(egui::Rect::from_min_size(inner.min, egui::vec2(inner.width(), f32::INFINITY)))
                    .invisible()
                    .disabled(),
            );
            for section in &sections {
                ui::sections_matching(&mut unseen, world, context, layer, "", Some(section));
            }
        }
        egui::ScrollArea::vertical()
            .id_salt((id.with("page"), if searching { "search" } else { page.as_str() }))
            .auto_shrink([false, false])
            .show(main, |ui| {
                let mut drawn = 0;
                if searching || page != KEYS {
                    let only = (!searching).then_some(page.as_str());
                    drawn += ui::sections_matching(ui, world, context, layer, &query, only).len();
                }
                let keys = if searching {
                    ui::matches(&query, KEYS, Some("keymap keys bindings shortcuts"), "")
                } else {
                    page == KEYS
                };
                if keys {
                    if searching {
                        ui::heading(ui, KEYS);
                    }
                    ui::card(ui, context, |ui| crate::ui::keybindings_section(ui, world, context, layer));
                    drawn += 1;
                }
                if drawn == 0 {
                    ui.add_space(20.0);
                    ui.weak(format!("No settings match \u{201c}{query}\u{201d}"));
                }
                ui.add_space(40.0);
            });
    }
}
