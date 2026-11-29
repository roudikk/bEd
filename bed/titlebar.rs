//! The titlebar: the menu, where the platform has no native menu bar or
//! `WindowMenu` asks for it too (one button, or the bar, as `CompactMenu`
//! says), the tool buttons that open (or drag out) panels, and the Run
//! controls for a Gradle build (`run`).
use bedtime::file_explorer::FileExplorer;
use bedtime::ui::{BuiltinIcon, Icon, UiContext, UiFrame, egui};
use bedtime::workbench::{
    Action, ActionId, BedtimeWorldExt as _, InvocationContext, PanelFactory, Show,
    ShowPanel, StandardMenus, Titlebar, draw_menu_bar, draw_menu_button, native_menu_shown,
    panel_drag_source, settings, settings::Settings,
};
use bevy::prelude::*;

settings! {
    "Window" {
        /// The menus in the window's titlebar. They're always there where the
        /// platform has no menu bar of its own, or its bar isn't showing them.
        pub WindowMenu: bool {
            default: !cfg!(target_os = "macos"),
            key: "appearance.window_menu",
            label: "Menu in window",
            // Elsewhere there's no other menu to leave it to.
            visible: |_, _| cfg!(target_os = "macos"),
            apply: |world, _| fit(world),
        }
        /// The window's menus behind one button in the titlebar, rather than
        /// a menu bar across the window.
        pub CompactMenu: bool {
            default: true,
            key: "appearance.compact_menu",
            label: "Compact menu",
            visible: |world, _| world.resource::<Settings>().get::<WindowMenu>(),
            apply: |world, _| fit(world),
        }
        /// Tabs in more rows when they don't fit across an area (IntelliJ's
        /// Multiple rows), rather than scrolling in one.
        pub TabRows: bool {
            default: false,
            key: "tabs.rows",
            label: "Tabs in multiple rows",
            description: "Tabs that don't fit across an area wrap into more rows, so every tab shows, rather than scrolling in one row",
            apply: |world, on| {
                let mut surfaces = world.query::<&mut bedtime::workbench::LayoutSurface>();
                for mut surface in surfaces.iter_mut(world) {
                    if surface.tab_rows != *on {
                        surface.tab_rows = *on;
                    }
                }
            },
        }
        /// The window's title bar (Zed's `title_bar.show`): off, the panels
        /// take the whole window. Its tools stay a keystroke away (the
        /// command palette, Ctrl+Shift+P), and Toggle Title Bar brings it
        /// back; the window moves with Win+arrows and closes with Alt+F4.
        pub TitleBarShown: bool {
            default: true,
            key: "appearance.title_bar",
            label: "Title bar",
            description: "The bar across the window's top with the menu, the tools and the window's buttons. Off, the panels take the whole window (Toggle Title Bar in the command palette brings it back)",
            apply: |world, _| fit(world),
        }
    }
}

/// The window's surface wraps its tabs as `TabRows` says (the surface may
/// come after the setting is applied).
pub fn sync_tab_rows(
    settings: Res<Settings>,
    mut surfaces: Query<&mut bedtime::workbench::LayoutSurface>,
) {
    let on = settings.get::<TabRows>();
    for mut surface in &mut surfaces {
        if surface.tab_rows != on {
            surface.tab_rows = on;
        }
    }
}

/// Show or hide the title bar (`TitleBarShown`).
pub struct ToggleTitleBar;
impl Action for ToggleTitleBar {
    const KEY: &'static str = "view.toggle_title_bar";
    const LABEL: &'static str = "Toggle Title Bar";
}

pub fn toggle_title_bar(world: &mut World, _: bedtime::workbench::ActionInvocation) -> bedtime::workbench::ActionResult {
    let shown = world.resource::<Settings>().get::<TitleBarShown>();
    let store = {
        let settings = world.resource::<Settings>();
        settings
            .source::<TitleBarShown>()
            .or_else(|| settings.layers().next())
            .ok_or("No settings to change")?
    };
    world
        .bedtime_mut()
        .settings_mut()
        .set::<TitleBarShown>(store, !shown)?;
    fit(world);
    Ok(())
}

/// How the menus are drawn in the window, if they are.
#[derive(Clone, Copy, PartialEq)]
pub enum MenuStyle {
    Button,
    Bar,
}

/// As the settings say; always while the native menu bar isn't showing the
/// menus (not yet, or the platform has none).
pub fn menu_style(world: &World) -> Option<MenuStyle> {
    let settings = world.resource::<Settings>();
    let native = world
        .get_resource::<StandardMenus>()
        .is_some_and(|menus| native_menu_shown(world, menus.bar));
    (settings.get::<WindowMenu>() || !native).then(|| {
        if settings.get::<CompactMenu>() {
            MenuStyle::Button
        } else {
            MenuStyle::Bar
        }
    })
}

/// The titlebar's height: one row, of the menu (bEd's icon, or the menu
/// bar) and the tools (beside the window's buttons, on macOS, where a menu
/// bar has more room). Elsewhere the row holds the window's own buttons too,
/// drawn by bEd.
pub fn height(menu: Option<MenuStyle>) -> f32 {
    if menu == Some(MenuStyle::Bar) && cfg!(target_os = "macos") {
        40.0
    } else if cfg!(target_os = "macos") {
        18.0
    } else {
        32.0
    }
}

/// Keep the titlebars as tall as their menu needs (none while hidden).
pub fn fit(world: &mut World) {
    let height = if world.resource::<Settings>().get::<TitleBarShown>() {
        height(menu_style(world))
    } else {
        0.0
    };
    let mut titlebars = world.query::<&mut Titlebar>();
    for mut titlebar in titlebars.iter_mut(world) {
        if titlebar.height != height {
            titlebar.height = height;
        }
    }
}

/// bEd's own icon (the app's `bed.svg`), on the menu button.
#[derive(Resource)]
pub struct MenuIcon(pub Handle<Icon>);

impl FromWorld for MenuIcon {
    fn from_world(world: &mut World) -> Self {
        let icon = Icon::from_svg(include_bytes!("../src/bed/assets/bed.svg"))
            .expect("bed.svg must be valid");
        Self(world.resource_mut::<Assets<Icon>>().add(icon))
    }
}

/// The tools, at the right, then the menu (if it's drawn in the window) in
/// the room left of them: bEd's icon, or the menu bar, as IntelliJ's new UI
/// has its main menu in the title bar.
pub fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) {
    let row = ui.available_rect_before_wrap();
    // Right to left: terminal, search, files, git, structure.
    let tools = ui
        .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            // Each tool on a tile of its own, a little apart.
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.spacing_mut().button_padding = egui::vec2(5.0, 4.0);
            let tools_scope = bedtime::ui::perf::scope("titlebar: tools");
            tool::<bedtime::code::StructurePanel>(ui, world, context, BuiltinIcon::Structure);
            tool::<bedtime::git::GitPanel>(ui, world, context, BuiltinIcon::GitBranch);
            tool::<FileExplorer>(ui, world, context, BuiltinIcon::Folder);
            // Search is more than its panel: it's seeded with the selection.
            tool_for::<bedtime::search::SearchWorkspace>(
                ui,
                world,
                context,
                BuiltinIcon::Search,
                PanelFactory::of::<bedtime::search::SearchPanel>(),
            );
            tool::<bedtime::terminal::TerminalPanel>(ui, world, context, BuiltinIcon::Terminal);
            drop(tools_scope);
            // Left of the tools: what the workspace's build can run.
            let _scope = bedtime::ui::perf::scope("titlebar: run");
            crate::run::draw(ui, world, context);
        })
        .response
        .rect;

    let root = world.get_resource::<StandardMenus>().map(|menus| menus.bar);
    let Some((root, style)) = root.zip(menu_style(world)) else {
        return;
    };
    // Left of the tools, a tile's gap from them.
    let mut room = row;
    room.max.x = (tools.min.x - 12.0).max(room.min.x);
    let mut left = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(room)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    left.set_clip_rect(ui.clip_rect().intersect(room));
    left.add_space(6.0);
    left.spacing_mut().button_padding = egui::vec2(5.0, 4.0);
    let icon = world.resource::<MenuIcon>().0.clone();
    let _scope = bedtime::ui::perf::scope("titlebar: menus");
    let result = match style {
        MenuStyle::Button => {
            draw_menu_button(&mut context.frame(&mut left), world, root, |frame| {
                menu_button(frame, &icon, "Menu")
            })
        }
        // bEd's own menu from its icon, as the compact menu's is; the
        // others by name.
        MenuStyle::Bar => draw_menu_bar(
            &mut context.frame(&mut left),
            world,
            root,
            Some(&|frame: &mut UiFrame| menu_button(frame, &icon, "bEd")),
        ),
    };
    world.bedtime_mut().notify_failure("Menu", result);
}

/// The button the menus (or bEd's own) open from: bEd's icon, named `name`
/// for accessibility and scripts.
fn menu_button(frame: &mut UiFrame, icon: &Handle<Icon>, name: &str) -> egui::Response {
    let response = frame.icon_ink_button(icon, 16.0);
    let enabled = frame.ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    response
}

/// A new panel from `factory` in the active layout's largest area,
/// focused (`Placement::Largest`).
fn open_in_largest(world: &mut World, factory: &PanelFactory) -> Result<(), String> {
    let layout = world.bedtime_mut().layouts_mut().ensure_active()?;
    let area = world.bedtime().layouts().destination_area(layout)?;
    let panel = (factory.create)(world, area);
    world.flush();
    if world.get_entity(panel).is_err() {
        return Err("It couldn't be placed".into());
    }
    world.bedtime_mut().layouts_mut().focus_panel(panel)
}

/// A titlebar button for panel `P`: its `Show<P>`'s label and keys, opening
/// one in the largest area on a click, or where it's dropped when dragged
/// out.
fn tool<P: ShowPanel>(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    icon: BuiltinIcon,
) {
    tool_for::<Show<P>>(ui, world, context, icon, PanelFactory::of::<P>());
}

/// A titlebar button for command `C`. Clicking it opens a new panel from
/// `factory` in the largest area; dragging it out, where it's dropped.
fn tool_for<C: Action>(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    icon: BuiltinIcon,
    factory: PanelFactory,
) {
    let command = ActionId::of::<C>();
    let enabled = world
        .bedtime()
        .actions()
        .available(&command, InvocationContext::Focused);
    let tooltip = match world
        .bedtime()
        .actions()
        .shortcut_for(&command, InvocationContext::Focused)
    {
        Some(chord) => format!("{} ({})", C::LABEL, chord.label()),
        None => C::LABEL.to_owned(),
    };
    ui.add_enabled_ui(enabled, |ui| {
        let response = context
            .frame(ui)
            .icon_tile_button(icon, 16.0, None)
            .interact(egui::Sense::click_and_drag());
        context.frame(ui).tooltip(&response, tooltip);
        panel_drag_source(&response, factory.clone());
        if response.clicked() {
            // After this frame's drawing.
            world.commands().queue(move |world: &mut World| {
                let result = open_in_largest(world, &factory);
                world
                    .bedtime_mut()
                    .notify_failure("Couldn't open the panel", result);
            });
        }
    });
}
