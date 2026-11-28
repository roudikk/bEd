//! Appearance (`ui` and `persistence` features): the font, and the window's
//! and panels' look, as settings, applied to every `LayoutSurface` with its
//! theme. `AppearancePlugin` (in `WorkbenchPlugins`) registers them; disable
//! it to style surfaces yourself.
//!
//! The theme is `ColorTheme`, a theme id looked up in bedtime-ui's
//! `ThemeFolder` (bedtime's own dark theme without one). Which themes exist
//! is the app's: `ThemesPlugin` installs its shipped themes into its themes
//! folder and sets the default. `ThemeEditorPlugin` (opt-in) adds the Theme
//! Editor panel.
use crate::settings::{
    Setting, SettingsAppExt, settings,
    ui::{CONTROL_WIDTH, Marks, columns, combo, row},
};
use crate::*;
use bedtime_persistence::StoreId;
use bedtime_ui::{
    BuiltinIcon, Metrics, MotionPolicy, UiContext, egui,
    fonts::DEFAULT_FAMILY,
    theme::{FONT_SIZES, ThemeFolder},
};
use bevy::prelude::*;
use std::{ops::RangeInclusive, path::PathBuf};

mod theme_editor;
pub use theme_editor::{ThemeEditorPanel, ThemeEditorPlugin, open as open_theme_editor};

const OPACITY: RangeInclusive<f32> = 0.0..=1.0;
const PANEL_RADIUS: RangeInclusive<f32> = 0.0..=32.0;
const PANEL_GAP: RangeInclusive<f32> = 0.0..=32.0;

settings! {
    "Appearance" {
        /// A theme's id: the name of a file in the themes folder (`tokyo`).
        pub ColorTheme: String {
            default: String::new(),
            key: "appearance.theme",
            label: "Theme",
            ui: custom(theme_row),
            apply: |world, theme| world.resource_mut::<AppearanceSettings>().theme = theme.clone(),
        }
        /// The code's colours, as IntelliJ's editor color scheme: another
        /// theme's, or (empty) the theme's own.
        pub EditorColorScheme: String {
            default: String::new(),
            key: "appearance.editor_color_scheme",
            label: "Editor color scheme",
            ui: custom(editor_scheme_row),
            apply: |world, scheme| world.resource_mut::<AppearanceSettings>().editor_scheme = scheme.clone(),
        }
        /// An installed font family; `None` is the bundled Bedfont.
        pub FontFamily: Option<String> {
            default: None,
            key: "appearance.font_family",
            label: "Editor font",
            ui: custom(font_family_row),
            apply: |world, family| world.resource_mut::<AppearanceSettings>().font_family = family.clone(),
        }
        /// The interface's font, apart from the editor's: `None` is the
        /// platform's (Segoe UI on Windows).
        pub UiFontFamily: Option<String> {
            default: None,
            key: "appearance.ui_font_family",
            label: "Interface font",
            description: "Menus, panels and settings; the editor and terminal keep the editor font",
            ui: custom(ui_font_family_row),
            apply: |world, family| world.resource_mut::<AppearanceSettings>().ui_font_family = family.clone(),
        }
        pub FontSize: f32 {
            default: 15.5,
            key: "appearance.font_size",
            ui: slider(FONT_SIZES).suffix(" pt").decimals(1),
            apply: |world, size| world.resource_mut::<AppearanceSettings>().font_size = crate::settings::limit(*size, FONT_SIZES, 15.5),
        }
        /// The caret, current line number and selected rows cycle through
        /// colours (repainting continuously while shown).
        pub RainbowInk: bool {
            default: true,
            key: "appearance.rainbow",
            label: "Rainbow caret",
            apply: |world, on| world.resource_mut::<AppearanceSettings>().rainbow = *on,
        }
        /// Fades, slides, the backdrop's motion, the cat and the rainbow
        /// caret; off, everything is still and changes at once.
        pub Animations: bool {
            default: true,
            key: "appearance.animations",
            label: "Animations",
            apply: |world, on| world.resource_mut::<AppearanceSettings>().animations = *on,
        }
    }
    "Window" {
        pub WindowOpacity: f32 {
            default: 1.0,
            key: "appearance.window_opacity",
            label: "Opacity",
            ui: slider(OPACITY),
            // Windows's GPU surfaces here are opaque: nothing shows through.
            visible: |_, _| !cfg!(windows),
            apply: |world, opacity| world.resource_mut::<AppearanceSettings>().window_opacity = crate::settings::limit(*opacity, OPACITY, 1.0),
        }
        pub WindowBlurEnabled: bool {
            default: false,
            key: "appearance.window_blur",
            label: "Blur",
            // Only macOS blurs behind windows.
            visible: |_, _| cfg!(target_os = "macos"),
            apply: |world, blur| world.resource_mut::<AppearanceSettings>().window_blur = *blur,
        }
    }
    "Panels" {
        pub PanelOpacity: f32 {
            default: 1.0,
            key: "appearance.panel_opacity",
            label: "Opacity",
            ui: slider(OPACITY),
            apply: |world, opacity| world.resource_mut::<AppearanceSettings>().panel_opacity = crate::settings::limit(*opacity, OPACITY, 1.0),
        }
        pub PanelRadius: f32 {
            default: 7.0,
            key: "appearance.panel_radius",
            label: "Corner radius",
            ui: slider(PANEL_RADIUS).decimals(1),
            apply: |world, radius| world.resource_mut::<AppearanceSettings>().panel_radius = crate::settings::limit(*radius, PANEL_RADIUS, 7.0),
        }
        pub PanelGap: f32 {
            default: 5.0,
            key: "appearance.panel_gap",
            label: "Gap",
            ui: slider(PANEL_GAP).decimals(1),
            apply: |world, gap| world.resource_mut::<AppearanceSettings>().panel_gap = crate::settings::limit(*gap, PANEL_GAP, 5.0),
        }
    }
}

/// How the window and workbench look, fed by the appearance settings.
#[derive(Resource, Clone, PartialEq)]
pub struct AppearanceSettings {
    /// A theme id in the `ThemeFolder`; the app's to set.
    pub theme: String,
    /// A theme id whose code colours editors use; empty: the theme's.
    pub editor_scheme: String,
    pub font_size: f32,
    pub font_family: Option<String>,
    pub ui_font_family: Option<String>,
    /// Rainbow ink for the caret and selection (`MotionPolicy::rainbow`).
    pub rainbow: bool,
    /// Off: `MotionPolicy::enabled` is false everywhere.
    pub animations: bool,
    pub window_opacity: f32,
    pub window_blur: bool,
    pub panel_opacity: f32,
    pub panel_radius: f32,
    pub panel_gap: f32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: String::new(),
            editor_scheme: String::new(),
            font_size: FontSize::default(),
            font_family: FontFamily::default(),
            ui_font_family: None,
            rainbow: RainbowInk::default(),
            animations: Animations::default(),
            window_opacity: WindowOpacity::default(),
            window_blur: WindowBlurEnabled::default(),
            panel_opacity: PanelOpacity::default(),
            panel_radius: PanelRadius::default(),
            panel_gap: PanelGap::default(),
        }
    }
}

/// The appearance settings, applied to every layout surface.
pub struct AppearancePlugin;

impl Plugin for AppearancePlugin {
    fn build(&self, app: &mut App) {
        // For the Font setting's list.
        #[cfg(feature = "system-fonts")]
        app.init_resource::<bedtime_ui::fonts::InstalledFonts>();
        app.init_resource::<AppearanceSettings>()
            .register_setting::<ColorTheme>()
            .register_setting::<EditorColorScheme>()
            .register_setting::<FontFamily>()
            .register_setting::<UiFontFamily>()
            .register_setting::<FontSize>()
            .register_setting::<RainbowInk>()
            .register_setting::<Animations>()
            .register_setting::<WindowOpacity>()
            .register_setting::<WindowBlurEnabled>()
            .register_setting::<PanelOpacity>()
            .register_setting::<PanelRadius>()
            .register_setting::<PanelGap>()
            .add_systems(Update, apply_appearance);
    }
}

/// An app's themes: `folder` (none: only bedtime's own dark theme; relative:
/// under the `PersistenceDirectory`) gets the `shipped` themes it's missing
/// (edited ones are left alone), and `default` is the theme until one's
/// chosen.
pub struct ThemesPlugin {
    pub folder: Option<PathBuf>,
    /// Each shipped theme's id and file (RON).
    pub shipped: &'static [(&'static str, &'static str)],
    pub default: &'static str,
}

impl Plugin for ThemesPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ShippedThemes(self.shipped))
            .set_setting_default::<ColorTheme>(self.default.into());
        // A relative folder is under the persistence directory, if there is one.
        let folder = match &self.folder {
            Some(folder) if folder.is_relative() => app
                .world()
                .get_resource::<crate::persistence::PersistenceDirectory>()
                .and_then(|directory| directory.join(folder)),
            folder => folder.clone(),
        };
        let Some(folder) = folder else {
            return;
        };
        let result = install(&folder, self.shipped);
        app.world_mut().bedtime_mut().notify_failure(
            &format!("Couldn't write themes to {}", folder.display()),
            result,
        );
        app.insert_resource(ThemeFolder::new(folder));
    }
}

/// The app's shipped themes: what the Theme Editor can reset one to.
#[derive(Resource, Clone, Copy)]
pub struct ShippedThemes(pub &'static [(&'static str, &'static str)]);

impl ShippedThemes {
    /// A shipped theme's file, if `id` is one.
    pub fn built_in(&self, id: &str) -> Option<&'static str> {
        self.0
            .iter()
            .find(|(shipped, _)| *shipped == id)
            .map(|(_, text)| *text)
    }
}

/// Write the shipped themes whose files are missing, and bring up to date
/// those the app wrote and nobody has changed since. `.shipped` records a
/// hash of each file as written; a file from before that record existed is
/// kept beside as `<id>.ron.bak` when it's replaced.
fn install(folder: &std::path::Path, shipped: &[(&str, &str)]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let record_path = folder.join(".shipped");
    let mut record: std::collections::BTreeMap<String, u64> = std::fs::read_to_string(&record_path)
        .ok()
        .map(|text| {
            text.lines()
                .filter_map(|line| {
                    let (id, hash) = line.split_once('=')?;
                    Some((id.trim().to_owned(), hash.trim().parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let fingerprint = |text: &str| {
        // Line endings aside: a checkout may have either.
        let text = text.replace("\r\n", "\n");
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in text.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        hash
    };
    let mut changed = false;
    for (id, text) in shipped {
        let path = folder.join(format!("{id}.ron"));
        let new = fingerprint(text);
        match std::fs::read_to_string(&path) {
            Err(_) => std::fs::write(&path, text)?,
            Ok(installed) => {
                let current = fingerprint(&installed);
                if current == new {
                    // Already this version.
                } else if record.get(*id) == Some(&current) {
                    std::fs::write(&path, text)?;
                } else if !record.contains_key(*id) {
                    std::fs::write(folder.join(format!("{id}.ron.bak")), &installed)?;
                    std::fs::write(&path, text)?;
                } else {
                    // Changed by its user: theirs now.
                    continue;
                }
            }
        }
        if record.insert((*id).to_owned(), new) != Some(new) {
            changed = true;
        }
    }
    if changed {
        let text: String = record.iter().map(|(id, hash)| format!("{id} = {hash}\n")).collect();
        std::fs::write(record_path, text)?;
    }
    Ok(())
}

/// The folder's themes, by name.
fn theme_choices(folder: Option<&ThemeFolder>) -> Vec<(String, String)> {
    let mut choices: Vec<_> = folder
        .into_iter()
        .flat_map(ThemeFolder::themes)
        .map(|(id, theme)| (id.to_owned(), theme.name.clone()))
        .collect();
    choices.sort_by(|a, b| a.1.cmp(&b.1));
    choices
}

/// The Editor color scheme row: the theme's own colours for code, or
/// another theme's.
fn editor_scheme_row(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    layer: StoreId,
) {
    let settings = world.bedtime().settings();
    let chosen = settings.get_at::<EditorColorScheme>(layer);
    let set_here = settings.get_in::<EditorColorScheme>(layer).is_some();
    let marks = Marks::new(
        settings,
        layer,
        settings.overridden_above::<EditorColorScheme>(layer),
    );
    let themes = world.get_resource::<ThemeFolder>();
    let choices = theme_choices(themes);
    const SAME: &str = "Same as the theme";
    let shown = if chosen.is_empty() {
        SAME.to_owned()
    } else {
        themes
            .and_then(|themes| themes.get(&chosen))
            .map_or_else(|| chosen.clone(), |theme| theme.name.clone())
    };
    let mut value = chosen.clone();
    let mut reset = false;
    columns(
        ui,
        "Editor color scheme",
        None,
        |ui| marks.overridden(ui, context),
        |ui| {
            egui::ComboBox::from_id_salt("editor-color-scheme")
                .width(CONTROL_WIDTH)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut value, String::new(), SAME);
                    ui.separator();
                    for (id, name) in &choices {
                        ui.selectable_value(&mut value, id.clone(), name);
                    }
                });
        },
        |ui| {
            reset = set_here && marks.reset(ui, context);
        },
    );
    if value != chosen {
        let result = world
            .bedtime_mut()
            .settings_mut()
            .set::<EditorColorScheme>(layer, value);
        world
            .bedtime_mut()
            .notify_failure("Couldn't change the editor's colours", result);
    }
    if reset {
        let result = world
            .bedtime_mut()
            .settings_mut()
            .clear::<EditorColorScheme>(layer);
        world
            .bedtime_mut()
            .notify_failure("Couldn't reset the editor's colours", result);
    }
}

/// The Theme row of the settings panel: the themes, a button to edit one in
/// the Theme Editor (when it's installed), and one to open the folder.
fn theme_row(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer: StoreId) {
    let settings = world.bedtime().settings();
    let chosen = settings.get_at::<ColorTheme>(layer);
    let set_here = settings.get_in::<ColorTheme>(layer).is_some();
    let marks = Marks::new(
        settings,
        layer,
        settings.overridden_above::<ColorTheme>(layer),
    );
    let themes = world.get_resource::<ThemeFolder>();
    let choices = theme_choices(themes);
    let found = themes.and_then(|themes| themes.get(&chosen));
    let shown = found.map_or_else(|| chosen.clone(), |theme| theme.name.clone());
    let broken: Vec<String> = themes
        .into_iter()
        .flat_map(ThemeFolder::errors)
        .map(|(path, error)| format!("{}: {error}", path.display()))
        .collect();
    let folder = themes.map(|themes| themes.path().to_path_buf());
    let editor = world.contains_resource::<theme_editor::Installed>();
    let found = found.is_some();
    let mut value = chosen.clone();
    let mut reset = false;
    let mut open_folder = false;
    let mut edit = false;
    columns(
        ui,
        "Theme",
        None,
        |ui| marks.overridden(ui, context),
        |ui| {
            egui::ComboBox::from_id_salt("theme")
                .width(CONTROL_WIDTH)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (id, name) in &choices {
                        ui.selectable_value(&mut value, id.clone(), name);
                    }
                });
        },
        |ui| {
            reset = set_here && marks.reset(ui, context);
            if editor {
                let mut frame = context.frame(ui);
                let button = frame.icon_button_sized(BuiltinIcon::Sliders, 14.0);
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Edit theme")
                });
                frame.tooltip(
                    &button,
                    "Edit this theme's colors, or make your own from it",
                );
                edit = button.clicked();
            }
            if folder.is_some() {
                let mut frame = context.frame(ui);
                let button = frame.icon_button_sized(BuiltinIcon::FolderOpen, 14.0);
                frame.tooltip(&button, "Open the themes folder to edit or add themes");
                open_folder = button.clicked();
            }
            if !found {
                ui.weak("Not found");
            }
            if !broken.is_empty() {
                let warning = bedtime_ui::theme::color(context.theme.palette.warning);
                let mut frame = context.frame(ui);
                let side = context.metrics.font_size;
                let icon = frame.icon(BuiltinIcon::CircleAlert, side, warning);
                let label = format!("{} theme file(s) have errors", broken.len());
                icon.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label)
                });
                frame.tooltip(&icon, format!("{label}:\n{}", broken.join("\n")));
            }
        },
    );
    if value != chosen {
        let result = world
            .bedtime_mut()
            .settings_mut()
            .set::<ColorTheme>(layer, value);
        world
            .bedtime_mut()
            .notify_failure("Couldn't change the theme", result);
    }
    if reset {
        let result = world
            .bedtime_mut()
            .settings_mut()
            .clear::<ColorTheme>(layer);
        world
            .bedtime_mut()
            .notify_failure("Couldn't reset the theme", result);
    }
    if edit {
        // From the panel this row is in (the focused one: it was clicked).
        let from = world
            .bedtime()
            .layouts()
            .active()
            .and_then(|layout| world.bedtime().layouts().focused_panel(layout))
            .map_or(Placement::Focused, Placement::From);
        let result = theme_editor::open(world, Some(chosen.clone()), from);
        world
            .bedtime_mut()
            .notify_failure("Couldn't open the Theme Editor", result);
    }
    if open_folder && let Some(folder) = folder {
        let result = std::fs::create_dir_all(&folder)
            .map_err(|error| error.to_string())
            .and_then(|()| bedtime_ui::open_with_system(&folder.to_string_lossy()));
        world
            .bedtime_mut()
            .notify_failure(&format!("Couldn't open {}", folder.display()), result);
    }
}

/// Puts the chosen theme and sizes on each surface: when the appearance or
/// the themes folder changes (a theme file was edited), and on a new surface.
fn apply_appearance(
    appearance: Res<AppearanceSettings>,
    folder: Option<Res<ThemeFolder>>,
    mut surfaces: Query<(Entity, &mut LayoutSurface, Option<&mut MotionPolicy>)>,
    mut commands: Commands,
) {
    let folder_changed = folder.as_ref().is_some_and(|folder| folder.is_changed());
    for (surface, mut style, motion) in &mut surfaces {
        if !appearance.is_changed() && !folder_changed && !style.is_added() {
            continue;
        }
        let mut theme = folder
            .as_ref()
            .and_then(|folder| folder.get(&appearance.theme))
            .cloned()
            .unwrap_or_else(bedtime_ui::Theme::dark);
        if let Some(scheme) = folder
            .as_ref()
            .filter(|_| !appearance.editor_scheme.is_empty())
            .and_then(|folder| folder.get(&appearance.editor_scheme))
        {
            theme.palette.syntax = scheme.palette.syntax.clone();
        }
        theme.palette.background[3] = appearance.window_opacity;
        theme.palette.panel_background[3] = appearance.panel_opacity;
        let metrics = Metrics {
            font_size: appearance.font_size,
            font_family: appearance.font_family.clone(),
            ui_font_family: appearance.ui_font_family.clone(),
            ..default()
        };
        commands
            .entity(surface)
            .insert((theme, metrics, WindowBlur(appearance.window_blur)));
        if let Some(mut motion) = motion {
            motion.enabled = appearance.animations;
            motion.rainbow = appearance.rainbow && appearance.animations;
        }
        style.rounding = appearance.panel_radius;
        style.panel_gap = appearance.panel_gap;
    }
}

/// The monospaced font families to choose from (the editor and terminal need
/// fixed-width text), and a note on them: still loading, an error, the chosen
/// one isn't installed.
#[cfg(feature = "system-fonts")]
fn font_choices(world: &World, chosen: &Option<String>) -> (Vec<String>, Option<String>) {
    use bedtime_ui::fonts::InstalledFonts;
    let installed = world.get_resource::<InstalledFonts>();
    let families: Vec<String> = installed
        .map(|fonts| fonts.families())
        .unwrap_or_default()
        .iter()
        .filter(|family| family.monospaced)
        .map(|family| family.name.clone())
        .collect();
    let note = match (installed, chosen) {
        (Some(fonts), _) if fonts.loading() => Some("Loading installed fonts…".to_owned()),
        (Some(fonts), _) if fonts.error().is_some() => fonts.error().map(str::to_owned),
        (_, Some(family)) if !families.contains(family) => {
            Some(format!("Not installed; using {DEFAULT_FAMILY}"))
        }
        _ => None,
    };
    (families, note)
}

/// Without installed fonts (no `system-fonts` feature): just the one chosen.
#[cfg(not(feature = "system-fonts"))]
fn font_choices(_: &World, chosen: &Option<String>) -> (Vec<String>, Option<String>) {
    (chosen.iter().cloned().collect(), None)
}

/// The platform's font, the editor's, or any installed family.
fn ui_font_family_row(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer: StoreId) {
    use bedtime_ui::fonts::SAME_AS_EDITOR;
    #[cfg(feature = "system-fonts")]
    let families: Vec<String> = world
        .get_resource::<bedtime_ui::fonts::InstalledFonts>()
        .map(|fonts| fonts.families().iter().map(|f| f.name.clone()).collect())
        .unwrap_or_default();
    #[cfg(not(feature = "system-fonts"))]
    let families: Vec<String> = Vec::new();
    row::<UiFontFamily>(ui, world, context, layer, None, |ui, family| {
        let before = family.clone();
        let shown = family.clone().unwrap_or("System".into());
        combo(ui, "ui-font", shown, |ui| {
            ui.selectable_value(family, None, "System");
            ui.selectable_value(family, Some(SAME_AS_EDITOR.to_owned()), SAME_AS_EDITOR);
            ui.separator();
            for name in families {
                let label = name.clone();
                ui.selectable_value(family, Some(name), label);
            }
        });
        before != *family
    });
}

/// Bedfont and the installed monospaced families.
fn font_family_row(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, layer: StoreId) {
    let chosen = world.bedtime().settings().get_at::<FontFamily>(layer);
    let (families, note) = font_choices(world, &chosen);
    row::<FontFamily>(ui, world, context, layer, note, |ui, family| {
        let before = family.clone();
        let shown = family.clone().unwrap_or(DEFAULT_FAMILY.into());
        combo(ui, "font", shown, |ui| {
            ui.selectable_value(family, None, DEFAULT_FAMILY);
            for name in families {
                let label = name.clone();
                ui.selectable_value(family, Some(name), label);
            }
        });
        before != *family
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SettingsAppExt;
    use bedtime_persistence::Store;

    struct Global;
    impl Store for Global {}
    struct Workspace;
    impl Store for Workspace {}

    #[test]
    fn appearance_follows_the_settings_and_stays_in_range() {
        let mut app = App::new();
        app.add_plugins((AppCorePlugins, AppearancePlugin))
            .add_settings_layer::<Global>()
            .add_settings_layer::<Workspace>();
        app.update();
        let global = StoreId::of::<Global>();
        let world = app.world_mut();
        world
            .bedtime_mut()
            .settings_mut()
            .set::<FontSize>(global, 20.0)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 20.0);
        // As if hand-edited: the value is kept, but what's applied is in range.
        world
            .bedtime_mut()
            .settings_mut()
            .set::<FontSize>(global, 500.0)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 72.0);
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FontSize>(global)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 15.5);
        // A workspace can choose its own font.
        let workspace = StoreId::of::<Workspace>();
        let settings = world.bedtime_mut().settings_mut();
        settings
            .set::<FontFamily>(global, Some("Menlo".into()))
            .unwrap();
        settings
            .set::<FontFamily>(workspace, Some("PT Mono".into()))
            .unwrap();
        let family = |world: &World| world.resource::<AppearanceSettings>().font_family.clone();
        assert_eq!(family(world).as_deref(), Some("PT Mono"));
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FontFamily>(workspace)
            .unwrap();
        assert_eq!(family(world).as_deref(), Some("Menlo"));
    }

    #[test]
    fn an_app_sets_its_own_defaults_for_a_plugins_settings() {
        let mut app = App::new();
        app.add_plugins((AppCorePlugins, AppearancePlugin))
            .add_settings_layer::<Global>()
            .set_setting_default::<FontSize>(13.0);
        app.update();
        let world = app.world_mut();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 13.0);
        let global = StoreId::of::<Global>();
        world
            .bedtime_mut()
            .settings_mut()
            .set::<FontSize>(global, 18.0)
            .unwrap();
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FontSize>(global)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 13.0);
    }
}

#[cfg(test)]
mod install_tests {
    use super::install;

    #[test]
    fn shipped_themes_update_unless_their_user_changed_them() {
        let dir = std::env::temp_dir().join(format!("bed-themes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let read = |id: &str| std::fs::read_to_string(dir.join(format!("{id}.ron"))).unwrap();
        // An install from before the record: replaced, the old kept beside.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ron"), "old a").unwrap();
        install(&dir, &[("a", "a 1"), ("b", "b 1")]).unwrap();
        assert_eq!(read("a"), "a 1");
        assert_eq!(std::fs::read_to_string(dir.join("a.ron.bak")).unwrap(), "old a");
        assert_eq!(read("b"), "b 1");
        // A new version: unchanged files take it, a changed one stays.
        std::fs::write(dir.join("b.ron"), "my b").unwrap();
        install(&dir, &[("a", "a 2"), ("b", "b 2")]).unwrap();
        assert_eq!(read("a"), "a 2");
        assert_eq!(read("b"), "my b");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
