//! New from template, as IntelliJ's New ▸ Kotlin Class/File: on a folder
//! in the file tree, a name and a kind (class, interface, object, enum,
//! data class) make `Name.kt` there with its package filled in from the
//! folder (what follows `kotlin/` or `java/`), and open it.
use bedtime_ui::{UiContext, egui, layouts::ModalAppExt as _};
use bedtime_workbench::{BedtimeWorldExt as _, Notification, PathAction, PathActionsAppExt as _, PathOptions};
use bevy::prelude::*;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Class,
    Interface,
    Object,
    Enum,
    Data,
}

impl Kind {
    const ALL: [Kind; 5] = [Kind::Class, Kind::Interface, Kind::Object, Kind::Enum, Kind::Data];

    fn label(self) -> &'static str {
        match self {
            Kind::Class => "Class",
            Kind::Interface => "Interface",
            Kind::Object => "Object",
            Kind::Enum => "Enum class",
            Kind::Data => "Data class",
        }
    }

    fn body(self, name: &str) -> String {
        match self {
            Kind::Class => format!("class {name} {{\n}}\n"),
            Kind::Interface => format!("interface {name} {{\n}}\n"),
            Kind::Object => format!("object {name} {{\n}}\n"),
            Kind::Enum => format!("enum class {name} {{\n}}\n"),
            Kind::Data => format!("data class {name}(\n    val id: String,\n)\n"),
        }
    }
}

#[derive(Resource, Default)]
struct NewKotlin {
    folder: Option<PathBuf>,
    name: String,
    kind: Option<Kind>,
    focus: bool,
    surface: Option<Entity>,
    error: Option<String>,
    made: Option<PathBuf>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<NewKotlin>()
        .add_path_action(PathAction {
            // In Kotlin and Java source folders.
            label: |_, path| {
                (path.is_dir()
                    && path
                        .components()
                        .any(|c| c.as_os_str() == "kotlin" || c.as_os_str() == "java"))
                .then(|| "New Kotlin Class / Interface…".to_owned())
            },
            run: |world, path| {
                *world.resource_mut::<NewKotlin>() = NewKotlin {
                    folder: Some(path.to_owned()),
                    kind: Some(Kind::Class),
                    focus: true,
                    ..default()
                };
            },
        })
        .add_modal(draw)
        .add_systems(Update, open_made);
}

/// The package of files in `folder`: its path after the last `kotlin` or
/// `java` folder, dotted (`None` outside one).
pub(crate) fn package_of(folder: &Path) -> Option<String> {
    let parts: Vec<String> = folder
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let root = parts.iter().rposition(|part| part == "kotlin" || part == "java")?;
    let package = parts[root + 1..].join(".");
    (!package.is_empty()).then_some(package)
}

/// The file's text: its package, then the declaration.
fn contents(folder: &Path, name: &str, kind: Kind) -> String {
    match package_of(folder) {
        Some(package) => format!("package {package}\n\n{}", kind.body(name)),
        None => kind.body(name),
    }
}

fn valid(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) -> bool {
    let mut state = world.resource_mut::<NewKotlin>();
    let Some(folder) = state.folder.clone() else {
        return false;
    };
    if *state.surface.get_or_insert(context.surface) != context.surface {
        return false;
    }
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("new-kotlin", context.surface));
    let screen = ctx.content_rect();
    let area = egui::Modal::default_area(id.with("area"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.15));
    let mut create = false;
    let mut close = false;
    let shown = egui::Modal::new(id.with("modal"))
        .area(area)
        .backdrop_color(egui::Color32::from_black_alpha(48))
        .show(&ctx, |ui| {
            ui.set_width(360.0);
            ui.label(egui::RichText::new("New Kotlin Class").strong());
            ui.weak(match package_of(&folder) {
                Some(package) => format!("In package {package}"),
                None => format!("In {}", folder.file_name().unwrap_or_default().to_string_lossy()),
            });
            ui.add_space(4.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut state.name)
                    .hint_text("Name")
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut state.focus) {
                field.request_focus();
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for kind in Kind::ALL {
                    if ui.selectable_label(state.kind == Some(kind), kind.label()).clicked() {
                        state.kind = Some(kind);
                    }
                }
            });
            if let Some(error) = &state.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Create").clicked() {
                    create = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                create = true;
            }
        });
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) || shown.should_close() {
        close = true;
    }
    if create {
        let name = state.name.trim().trim_end_matches(".kt").to_owned();
        let path = folder.join(format!("{name}.kt"));
        if !valid(&name) {
            state.error = Some("A name: letters, digits and _".into());
            state.focus = true;
        } else if path.exists() {
            state.error = Some(format!("{name}.kt is there already"));
            state.focus = true;
        } else {
            let kind = state.kind.unwrap_or(Kind::Class);
            match std::fs::write(&path, contents(&folder, &name, kind)) {
                Ok(()) => {
                    state.made = Some(path);
                    close = true;
                }
                Err(error) => state.error = Some(error.to_string()),
            }
        }
    }
    if close {
        state.folder = None;
    }
    true
}

fn open_made(world: &mut World) {
    let Some(path) = world.resource_mut::<NewKotlin>().made.take() else {
        return;
    };
    if let Err(error) = world.bedtime_mut().open_path(&path, PathOptions::default()) {
        world
            .bedtime_mut()
            .notify(Notification::warning(format!("Couldn't open {}: {error}", path.display())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_come_from_the_source_folders() {
        let folder = Path::new("/p/app/src/commonMain/kotlin/com/example/feature");
        assert_eq!(package_of(folder).as_deref(), Some("com.example.feature"));
        assert_eq!(package_of(Path::new("/p/app/src/main/kotlin")), None);
        assert_eq!(package_of(Path::new("/p/docs")), None);
        assert_eq!(
            contents(folder, "Thing", Kind::Interface),
            "package com.example.feature\n\ninterface Thing {\n}\n"
        );
        assert!(valid("SqlProfileDao") && !valid("9Lives") && !valid("a-b"));
    }
}
