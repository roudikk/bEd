//! Scratch files, as IntelliJ's: New Scratch File (Ctrl+Alt+Shift+Insert)
//! asks the language and opens a new file for it in bEd's own scratches
//! folder, kept between workspaces; Scratches lists them to open again.
use bedtime_ui::{
    UiContext, egui,
    layouts::ModalAppExt as _,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
    theme::color,
};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, Handler,
    MenusAppExt as _, PathOptions, StandardMenu,
};
use bevy::prelude::*;
use std::path::{Path, PathBuf};

pub struct NewScratchFile;
impl Action for NewScratchFile {
    const KEY: &'static str = "code.new_scratch_file";
    const LABEL: &'static str = "New Scratch File…";
}

pub struct ShowScratches;
impl Action for ShowScratches {
    const KEY: &'static str = "code.scratches";
    const LABEL: &'static str = "Scratches…";
}

/// The languages a scratch can be: what it's called and its extension.
const LANGUAGES: &[(&str, &str)] = &[
    ("Kotlin", "kt"),
    ("Kotlin Script", "kts"),
    ("Java", "java"),
    ("Rust", "rs"),
    ("Markdown", "md"),
    ("Plain Text", "txt"),
    ("JSON", "json"),
    ("YAML", "yaml"),
    ("TOML", "toml"),
    ("SQL", "sql"),
    ("Shell Script", "sh"),
    ("PowerShell", "ps1"),
    ("Python", "py"),
    ("JavaScript", "js"),
    ("TypeScript", "ts"),
    ("HTML", "html"),
    ("XML", "xml"),
    ("WGSL", "wgsl"),
];

#[derive(Resource, Default)]
struct Scratches {
    /// What the picker shows: languages to make one, or the scratches.
    making: bool,
    open: bool,
    state: PickerState,
    rows: Rows,
    chosen: Option<usize>,
    surface: Option<Entity>,
}

#[derive(Default)]
struct Rows {
    /// A language (name, extension) or a scratch (its name, path).
    items: Vec<(String, PathBuf)>,
    shown: Vec<(usize, Vec<usize>)>,
}

impl PickerRows for Rows {
    fn filter(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.shown = (0..self.items.len()).map(|i| (i, Vec::new())).collect();
            return;
        }
        let query = picker::FuzzyQuery::new(query);
        let mut scored: Vec<(i32, usize, Vec<usize>)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, (name, _))| query.score(name).map(|(score, at)| (score, index, at)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.shown = scored.into_iter().map(|(_, index, at)| (index, at)).collect();
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn label(&self, row: usize) -> String {
        self.items[self.shown[row].0].0.clone()
    }

    fn paint(&self, ui: &mut egui::Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (index, matched) = &self.shown[row];
        let (name, path) = &self.items[*index];
        let palette = &context.theme.palette;
        let (text, accent, muted) = (color(palette.text), color(palette.accent), color(palette.muted));
        let font = egui::FontId::proportional(context.metrics.font_size);
        // A language's icon is its files'.
        let icon = bedtime_ui::file_icon(path);
        let ink = bedtime_ui::icon_tint(icon)
            .map(|rgb| color(bedtime_ui::tint(palette, rgb)))
            .unwrap_or(muted);
        let side = 16.0;
        context
            .frame(ui)
            .icon_tinted(icon, [rect.left() + 8.0, rect.center().y - side / 2.0], side, ink);
        let job = picker::highlighted(name, matched, font, text, accent);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        ui.painter().galley(
            egui::pos2(rect.left() + 8.0 + side + 8.0, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Scratches>()
        .add_action_handler::<NewScratchFile>(Handler::new(|world, _: ActionInvocation| {
            open_picker(world, true)
        }))
        .add_action_handler::<ShowScratches>(Handler::new(|world, _: ActionInvocation| {
            open_picker(world, false)
        }))
        .add_menu_item::<NewScratchFile>(StandardMenu::File, "new")
        .add_menu_item::<ShowScratches>(StandardMenu::File, "new")
        .add_modal(draw)
        .add_systems(Update, act_on_choice);
}

/// bEd's scratches folder: under its own data folder.
fn folder(world: &World) -> Option<PathBuf> {
    let base = world
        .get_resource::<bedtime_workbench::persistence::PersistenceDirectory>()?
        .0
        .clone()?;
    Some(base.join("scratches"))
}

/// The scratches, newest first.
fn scratches(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, path)| path).collect()
}

fn open_picker(world: &mut World, making: bool) -> ActionResult {
    let folder = folder(world).ok_or("bEd has no data folder for scratches")?;
    let items: Vec<(String, PathBuf)> = if making {
        LANGUAGES
            .iter()
            .map(|(name, extension)| ((*name).to_owned(), PathBuf::from(format!("scratch.{extension}"))))
            .collect()
    } else {
        let found = scratches(&folder);
        if found.is_empty() {
            return open_picker(world, true);
        }
        found
            .into_iter()
            .map(|path| (path.file_name().unwrap_or_default().to_string_lossy().into_owned(), path))
            .collect()
    };
    let mut state = world.resource_mut::<Scratches>();
    state.making = making;
    state.rows = Rows { items, shown: Vec::new() };
    state.rows.filter("");
    state.state = PickerState::default();
    state.open = true;
    state.surface = None;
    Ok(())
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut scratches = world.resource_mut::<Scratches>();
    if !scratches.open {
        return false;
    }
    if *scratches.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("scratches", context.surface));
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(240.0, 480.0);
    let area = egui::Modal::default_area(id.with("area"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.1));
    let state = &mut *scratches;
    let title = if state.making { "New Scratch File" } else { "Scratches" };
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(width);
            ui.label(egui::RichText::new(title).strong());
            ui.add_space(4.0);
            Picker::new(id, egui::Pos2::ZERO, width)
                .hint(if state.making { "Language" } else { "Type to filter" })
                .show_inside(ui, context, &mut state.state, &mut state.rows)
        });
    let mut close = false;
    match shown.inner {
        Some(PickerEvent::Chosen(row)) => {
            state.chosen = state.rows.shown.get(row).map(|(index, _)| *index);
            close = true;
        }
        Some(PickerEvent::Escaped | PickerEvent::ClickedOutside) => close = true,
        _ => close |= shown.should_close(),
    }
    if close {
        state.open = false;
    }
    true
}

fn act_on_choice(world: &mut World) {
    let Some(index) = world.resource_mut::<Scratches>().chosen.take() else {
        return;
    };
    let (making, item) = {
        let state = world.resource::<Scratches>();
        (state.making, state.rows.items.get(index).cloned())
    };
    let Some((_, path)) = item else {
        return;
    };
    let result = if making {
        folder(world)
            .ok_or_else(|| "No scratches folder".to_owned())
            .and_then(|folder| {
                std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                let extension = path.extension().unwrap_or_default().to_string_lossy().into_owned();
                let file = next_name(&folder, &extension);
                std::fs::write(&file, "").map_err(|e| e.to_string())?;
                Ok(file)
            })
    } else {
        Ok(path)
    };
    let opened = result.and_then(|file| world.bedtime_mut().open_path(&file, PathOptions::default()).map(|_| ()));
    if let Err(error) = opened {
        world
            .bedtime_mut()
            .notify(bedtime_workbench::Notification::warning(format!("Scratch file: {error}")));
    }
}

/// `scratch.kt`, else `scratch_2.kt`, `scratch_3.kt`… whichever is free.
fn next_name(folder: &Path, extension: &str) -> PathBuf {
    let first = folder.join(format!("scratch.{extension}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| folder.join(format!("scratch_{n}.{extension}")))
        .find(|path| !path.exists())
        .unwrap()
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_count_up() {
        let folder = std::env::temp_dir().join(format!("bed-scratch-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(super::next_name(&folder, "kt"), folder.join("scratch.kt"));
        std::fs::write(folder.join("scratch.kt"), "").unwrap();
        std::fs::write(folder.join("scratch_2.kt"), "").unwrap();
        assert_eq!(super::next_name(&folder, "kt"), folder.join("scratch_3.kt"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
