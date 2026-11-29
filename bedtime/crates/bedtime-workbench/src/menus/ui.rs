//! Drawing menus with egui: a menu bar, the bar folded into one button, or a
//! context menu.
use crate::BedtimeWorldExt as _;
use crate::actions::ActionRequests;
use crate::menus::*;
use bedtime_ui::{UiFrame, egui};

/// Where an entry was last drawn, for tests and automation. Native menus are
/// independent.
#[derive(Component, Default, Clone, Copy)]
pub struct MenuPresentation {
    pub visible: bool,
    pub rect: Rect,
}

fn observe_item(world: &mut World, entity: Entity, response: &egui::Response) {
    world.entity_mut(entity).insert(MenuPresentation {
        visible: true,
        rect: Rect::from_corners(
            Vec2::new(response.rect.min.x, response.rect.min.y),
            Vec2::new(response.rect.max.x, response.rect.max.y),
        ),
    });
}

/// Whether the operating system's menu bar is showing `root` (it's marked
/// `NativeMenuBar` and installed): an app can then leave the menus out of its
/// window. Never without the `native` feature.
pub fn native_menu_shown(world: &World, root: Entity) -> bool {
    #[cfg(feature = "native")]
    return world.get::<NativeMenuBar>(root).is_some() && native::installed(world, root);
    #[cfg(not(feature = "native"))]
    {
        let _ = (world, root);
        false
    }
}

/// Draw a menu bar's menus left to right in `frame`'s row, as a titlebar's
/// main menu is in IntelliJ's new UI: each menu's title a button of its own
/// (padded, the text's colour, a rounded highlight under the pointer, shown
/// pressed while its menu is open; moving along the bar while one is open
/// opens the next), followed by optional application content from a
/// `UiView` on the `MenuBar` entity (which it receives as its view). Menus
/// that don't fit go behind a » button at the end. `first`, if given, draws
/// the first menu's button (an app's icon for its own menu). The caller
/// decides whether to, while the native menu bar shows this root too
/// (`native_menu_shown`).
pub fn draw_menu_bar(
    frame: &mut UiFrame,
    world: &mut World,
    root: Entity,
    first: Option<&dyn Fn(&mut UiFrame) -> egui::Response>,
) -> Result<(), String> {
    use bedtime_ui::theme::{color, mix};
    const HEIGHT: f32 = 28.0;
    const PADDING: f32 = 8.0;
    const GAP: f32 = 2.0;
    // The bar's titles from an outline: working out each item (whether it's
    // available, its shortcut) is for a menu that's open, in its popup.
    let menu = world
        .bedtime()
        .menus()
        .outline(root, InvocationContext::Focused)?;
    let mut full: Option<MenuSnapshot> = None;
    let menus: Vec<(Entity, &str, &[MenuNode])> = menu
        .entries
        .iter()
        .filter_map(|entry| match entry {
            MenuNode::Menu {
                entity,
                label,
                entries,
            } => Some((*entity, label.as_str(), entries.as_slice())),
            _ => None,
        })
        .collect();
    let popup = |entity: Entity| egui::Id::new(("menu-bar", entity));
    let overflow_popup = egui::Id::new(("menu-bar-more", root));
    let ctx = frame.ui.ctx().clone();
    let context = frame.context();
    let any_open = menus.iter().any(|(entity, ..)| egui::Popup::is_id_open(&ctx, popup(*entity)))
        || egui::Popup::is_id_open(&ctx, overflow_popup);
    let palette = frame.theme.palette.clone();
    let font = egui::TextStyle::Button.resolve(frame.ui.style());
    let title_width = |label: &str| {
        ctx.fonts_mut(|fonts| fonts.layout_no_wrap(label.to_owned(), font.clone(), egui::Color32::WHITE))
            .size()
            .x
            + 2.0 * PADDING
    };
    // A menu's title, as a button.
    let title = |ui: &mut egui::Ui, label: &str, open: bool| -> egui::Response {
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), color(palette.text));
        let size = egui::vec2(galley.size().x + 2.0 * PADDING, HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
        let hover = response.hovered() || response.has_focus();
        let fill = if open || response.is_pointer_button_down_on() {
            Some(mix(palette.background, palette.text, 0.16))
        } else if hover {
            Some(mix(palette.background, palette.text, 0.09))
        } else {
            None
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, 6.0, color(fill));
        }
        ui.painter().galley(
            egui::pos2(rect.left() + PADDING, rect.center().y - galley.size().y / 2.0),
            galley,
            color(palette.text),
        );
        response
    };

    // What fits before the end of the row (less the » button, if not all do).
    let available = frame.ui.available_width();
    let widths: Vec<f32> = menus
        .iter()
        .enumerate()
        .map(|(index, (_, label, _))| match (index, first) {
            (0, Some(_)) => HEIGHT,
            _ => title_width(label),
        })
        .collect();
    let total: f32 = widths.iter().map(|width| width + GAP).sum();
    let mut shown = menus.len();
    if total > available {
        let mut used = HEIGHT + GAP;
        shown = widths
            .iter()
            .take_while(|width| {
                used += *width + GAP;
                used <= available
            })
            .count();
    }

    frame.ui.spacing_mut().item_spacing.x = GAP;
    for (index, (entity, label, entries)) in menus.iter().enumerate().take(shown) {
        let id = popup(*entity);
        let open = egui::Popup::is_id_open(&ctx, id);
        let response = frame
            .ui
            .push_id(entity.to_bits(), |ui| match (index, first) {
                (0, Some(button)) => button(&mut context.frame(ui)),
                _ => title(ui, label, open),
            })
            .inner;
        // Along the bar with a menu open: this one opens instead.
        if any_open && !open && response.hovered() {
            egui::Popup::open_id(&ctx, id);
        }
        observe_item(world, *entity, &response);
        let _ = entries;
        egui::Popup::menu(&response).id(id).show(|ui| {
            let full = resolved(&mut full, world, root);
            let entries = full.as_ref().and_then(|full| menu_entries(&full.entries, *entity));
            draw_entries(ui, world, entries.unwrap_or_default());
        });
    }
    if shown < menus.len() {
        let open = egui::Popup::is_id_open(&ctx, overflow_popup);
        let response = title(frame.ui, "»", open);
        if any_open && !open && response.hovered() {
            egui::Popup::open_id(&ctx, overflow_popup);
        }
        let rest: Vec<Entity> = menus[shown..].iter().map(|(entity, ..)| *entity).collect();
        egui::Popup::menu(&response).id(overflow_popup).show(|ui| {
            let full = resolved(&mut full, world, root);
            let rest: Vec<MenuNode> = full
                .as_ref()
                .map(|full| {
                    full.entries
                        .iter()
                        .filter(|entry| matches!(entry, MenuNode::Menu { entity, .. } if rest.contains(entity)))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            draw_entries(ui, world, &rest);
        });
    }
    if let Some(draw) = world.get::<bedtime_ui::UiView>(root).map(|view| view.draw) {
        draw(frame.ui, world, &context.for_view(root));
    }
    Ok(())
}

/// The full snapshot of `root`, taken the first time it's asked for.
fn resolved<'a>(full: &'a mut Option<MenuSnapshot>, world: &World, root: Entity) -> &'a Option<MenuSnapshot> {
    if full.is_none() {
        *full = world.bedtime().menus().snapshot(root, InvocationContext::Focused).ok();
    }
    full
}

/// The entries of the menu `entity` among `entries`.
fn menu_entries(entries: &[MenuNode], menu: Entity) -> Option<&[MenuNode]> {
    entries.iter().find_map(|entry| match entry {
        MenuNode::Menu { entity, entries, .. } if *entity == menu => Some(entries.as_slice()),
        _ => None,
    })
}

/// Draw the whole menu bar as one button, `button` drawing it: a click shows
/// every menu as a submenu.
pub fn draw_menu_button(
    frame: &mut UiFrame,
    world: &mut World,
    root: Entity,
    button: impl FnOnce(&mut UiFrame) -> egui::Response,
) -> Result<(), String> {
    // Each item worked out only while the menu is open.
    if world.get::<MenuBar>(root).is_none() && world.get::<Menu>(root).is_none() {
        return Err("Menu root is unavailable".into());
    }
    let response = button(frame);
    let mut full = None;
    egui::Popup::menu(&response).show(|ui| {
        let full = resolved(&mut full, world, root);
        let entries = full.as_ref().map(|full| full.entries.clone()).unwrap_or_default();
        draw_entries(ui, world, &entries);
    });
    Ok(())
}

pub fn draw_popup_menu(
    _frame: &mut UiFrame,
    world: &mut World,
    response: &egui::Response,
    root: Entity,
    context: InvocationContext,
) -> Result<(), String> {
    let menu = world.bedtime().menus().snapshot(root, context)?;
    response.context_menu(|ui| {
        draw_entries(ui, world, &menu.entries);
    });
    Ok(())
}

fn draw_entries(ui: &mut egui::Ui, world: &mut World, entries: &[MenuNode]) {
    for entry in entries {
        match entry {
            MenuNode::Menu {
                entity,
                label,
                entries,
            } => {
                let response = ui
                    .push_id(entity.to_bits(), |ui| {
                        ui.menu_button(label, |ui| draw_entries(ui, world, entries))
                    })
                    .inner
                    .response;
                observe_item(world, *entity, &response);
            }
            MenuNode::Item {
                entity,
                label,
                enabled,
                shortcut,
                target,
                context,
            } => {
                let text = shortcut
                    .map_or_else(|| label.clone(), |s| format!("{}     {}", label, s.label()));
                let response = ui
                    .push_id(entity.to_bits(), |ui| {
                        ui.add_enabled(*enabled, egui::Button::new(text))
                    })
                    .inner;
                observe_item(world, *entity, &response);
                if response.clicked() {
                    let request = ActionRequest {
                        action: target.clone().expect("Enabled menu action"),
                        context: *context,
                        source: Some(*entity),
                    };
                    world.resource_mut::<ActionRequests>().submit(request);
                    ui.close();
                }
            }
            MenuNode::Separator(_) => {
                ui.separator();
            }
        }
    }
}
