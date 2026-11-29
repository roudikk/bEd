use super::*;

#[test]
fn copy_path_offers_absolute_relative_and_names() {
    let workspace = Path::new("/work/app");
    let references = crate::workbench::path_references(Path::new("/work/app/src/Main.kt"), workspace);
    let values: Vec<&str> = references.iter().map(|(_, value)| value.as_str()).collect();
    assert_eq!(values[1..], ["src/Main.kt", "Main.kt", "Main"]);
    let folder = crate::workbench::path_references(Path::new("/work/app/src"), workspace);
    assert_eq!(folder.len(), 3, "a folder has no stem of its own");
}
use crate::workbench::{Intent, apply};
use bedtime_document::TextBuffer;
use bedtime_workbench::BedtimeWorldExt as _;
use bedtime_workbench::{
    InArea, Notifications, Panel, PanelInstance, SplitAxis, ViewersAppExt, WorkbenchCorePlugins,
};

/// A temporary folder, removed when dropped.
struct Project(PathBuf);
impl Project {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "bedtime-file-explorer-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("src/nested")).unwrap();
        std::fs::create_dir_all(path.join("Docs")).unwrap();
        std::fs::write(path.join("b.txt"), "b").unwrap();
        std::fs::write(path.join("A.txt"), "a").unwrap();
        std::fs::write(path.join("src/main.rs"), "fn main() {}").unwrap();
        Self(bedtime_filesystem::canonicalize(&path).unwrap())
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[bedtime_ui::panel]
#[derive(Default)]
struct TextView;
impl Panel for TextView {
    const LABEL: &'static str = "Text";
    fn draw(_: &mut bedtime_ui::egui::Ui, _: &mut World, _: &bedtime_ui::UiContext<'_>, _: Entity) {
    }
}

/// A workbench showing `project` in a file tree, in a small area beside a big one.
fn app(project: &Project) -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins((WorkbenchCorePlugins, FileExplorerPlugin))
        .insert_resource(Root(project.0.clone()))
        .register_viewer::<TextBuffer, TextView>("Text")
        .formats([bedtime_workbench::TEXT]);
    let world = app.world_mut();
    let layout = world.bedtime_mut().layouts_mut().create("Main").unwrap();
    world.bedtime_mut().layouts_mut().activate(layout).unwrap();
    let main = world.bedtime().layouts().destination_area(layout).unwrap();
    let side = world
        .bedtime_mut()
        .layouts_mut()
        .split_area(main, SplitAxis::Horizontal, 2500, [100, 100])
        .unwrap();
    let small = if world.bedtime().layouts().destination_area(layout).unwrap() == main {
        side
    } else {
        main
    };
    let tree = world.spawn((FileExplorer::default(), InArea(small))).id();
    world.flush();
    world.bedtime_mut().layouts_mut().focus_panel(tree).unwrap();
    (app, tree)
}

/// The tree's rows once `done` holds, as indented names.
fn eventually(app: &mut App, tree: Entity, done: impl Fn(&[String]) -> bool) -> Vec<String> {
    let mut names = Vec::new();
    for _ in 0..400 {
        app.update();
        let world = app.world_mut();
        let root = root(world).unwrap();
        let mut view = world.entity_mut(tree).take::<ExplorerView>().unwrap();
        let filter = world
            .get::<FileExplorer>(tree)
            .unwrap()
            .filter(world.resource::<FileExplorerDefaults>());
        refresh_rows(
            &root,
            world.get::<FileExplorer>(tree).unwrap(),
            world.resource::<Folders>(),
            filter,
            None,
            &mut view,
        );
        names = view
            .rows()
            .iter()
            .map(|row| format!("{}{}", "  ".repeat(row.depth), row.name))
            .collect();
        world.entity_mut(tree).insert(view);
        if done(&names) {
            return names;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("rows never got there: {names:?}");
}

#[test]
fn folders_are_listed_folders_first_and_open_folders_are_read() {
    let project = Project::new("rows");
    let (mut app, tree) = app(&project);
    let rows = eventually(&mut app, tree, |rows| rows.len() > 1);
    let root = project.0.file_name().unwrap().to_string_lossy();
    assert_eq!(rows, [&*root, "  Docs", "  src", "  A.txt", "  b.txt"]);

    apply(
        app.world_mut(),
        tree,
        &project.0,
        Intent::Toggle(project.0.join("src")),
    );
    let rows = eventually(&mut app, tree, |rows| rows.len() > 5);
    assert_eq!(rows[3..5], ["    nested", "    main.rs"]);
    assert!(
        app.world()
            .resource::<Folders>()
            .entries(&project.0.join("src"))
            .is_some()
    );

    // Closing the root lets its listing go.
    apply(
        app.world_mut(),
        tree,
        &project.0,
        Intent::Toggle(project.0.clone()),
    );
    apply(
        app.world_mut(),
        tree,
        &project.0,
        Intent::Toggle(project.0.join("src")),
    );
    let rows = eventually(&mut app, tree, |rows| rows.len() == 1);
    assert_eq!(rows, [&*root]);
    assert!(
        app.world()
            .resource::<Folders>()
            .entries(&project.0)
            .is_none()
    );
}

#[test]
fn hidden_and_ignored_files_show_dimmed_until_hidden() {
    let project = Project::new("ignored");
    std::fs::create_dir_all(project.0.join(".git")).unwrap();
    std::fs::create_dir_all(project.0.join("target/debug")).unwrap();
    std::fs::create_dir_all(project.0.join("target/release")).unwrap();
    std::fs::write(project.0.join(".gitignore"), "target/\n*.log\n").unwrap();
    std::fs::write(project.0.join("build.log"), "").unwrap();
    std::fs::write(project.0.join("Docs/.secret"), "").unwrap();
    let (mut app, tree) = app(&project);
    // Hidden files don't show by default: start with both shown. The
    // defaults follow the settings, so it's their defaults that change.
    {
        use bedtime_workbench::settings::SettingsAppExt;
        app.set_setting_default::<crate::ShowHiddenFiles>(true)
            .set_setting_default::<crate::ShowIgnoredFiles>(true);
    }
    apply(
        app.world_mut(),
        tree,
        &project.0,
        Intent::Toggle(project.0.join("target")),
    );
    apply(
        app.world_mut(),
        tree,
        &project.0,
        Intent::Toggle(project.0.join("Docs")),
    );
    let all = eventually(&mut app, tree, |rows| {
        rows.iter().any(|row| row == "    debug") && rows.iter().any(|row| row == "    .secret")
    });
    let view = app.world().get::<ExplorerView>(tree).unwrap();
    let row = |name: &str| view.rows().iter().find(|row| row.name == name).unwrap();
    assert!(row("build.log").ignored && !row("build.log").hidden);
    // What's in an ignored folder is ignored too.
    assert!(row("target").ignored && row("debug").ignored);
    assert!(row(".gitignore").hidden && !row(".gitignore").ignored);
    assert!(!row("A.txt").ignored && !row("src").ignored);
    assert!(all.iter().any(|row| row == "  .git"));

    apply(app.world_mut(), tree, &project.0, Intent::ToggleIgnored);
    let rows = eventually(&mut app, tree, |rows| {
        !rows.iter().any(|row| row == "  target")
    });
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("build.log") || row.contains("debug"))
    );
    assert!(rows.iter().any(|row| row == "  .gitignore"));

    apply(app.world_mut(), tree, &project.0, Intent::ToggleHidden);
    let rows = eventually(&mut app, tree, |rows| {
        !rows.iter().any(|row| row == "  .gitignore")
    });
    assert!(
        !rows
            .iter()
            .any(|row| row.contains(".git") || row.contains(".secret"))
    );
    assert!(rows.iter().any(|row| row == "  A.txt"));
    let saved = app.world().get::<FileExplorer>(tree).unwrap();
    assert_eq!(
        (saved.show_hidden, saved.show_ignored),
        (Some(false), Some(false))
    );

    // Outside a Git repository nothing is ignored.
    std::fs::remove_dir_all(project.0.join(".git")).unwrap();
    apply(app.world_mut(), tree, &project.0, Intent::ToggleIgnored);
    app.world_mut().resource_mut::<Folders>().refresh();
    for _ in 0..400 {
        eventually(&mut app, tree, |rows| {
            rows.iter().any(|row| row == "  build.log")
        });
        let view = app.world().get::<ExplorerView>(tree).unwrap();
        if view.rows().iter().all(|row| !row.ignored) {
            return;
        }
    }
    panic!("ignored files stayed ignored without a repository");
}

#[test]
fn changes_on_disk_show_up() {
    let project = Project::new("watch");
    let (mut app, tree) = app(&project);
    eventually(&mut app, tree, |rows| rows.len() > 1);
    std::fs::write(project.0.join("new.txt"), "").unwrap();
    std::fs::remove_file(project.0.join("A.txt")).unwrap();
    eventually(&mut app, tree, |rows| {
        rows.iter().any(|row| row == "  new.txt") && !rows.iter().any(|row| row == "  A.txt")
    });
}

#[test]
fn a_preview_opens_beside_the_tree_and_leaves_it_focused() {
    let project = Project::new("open");
    let (mut app, tree) = app(&project);
    let world = app.world_mut();
    let open = |path: PathBuf, preview| Intent::Open {
        path,
        preview,
        viewer: None,
    };
    apply(world, tree, &project.0, open(project.0.join("A.txt"), true));
    let viewers: Vec<Entity> = world
        .query_filtered::<Entity, With<TextView>>()
        .iter(world)
        .collect();
    assert_eq!(viewers.len(), 1);
    let viewer = viewers[0];
    assert_ne!(
        world.get::<InArea>(viewer).unwrap().0,
        world.get::<InArea>(tree).unwrap().0
    );
    assert!(world.get::<PanelInstance>(viewer).unwrap().preview);
    let layout = world.bedtime().layouts().active().unwrap();
    assert_eq!(world.bedtime().layouts().focused_panel(layout), Some(tree));

    // Opening it for good pins it and moves focus to it.
    apply(
        world,
        tree,
        &project.0,
        open(project.0.join("A.txt"), false),
    );
    assert!(!world.get::<PanelInstance>(viewer).unwrap().preview);
    assert_eq!(
        world.bedtime().layouts().focused_panel(layout),
        Some(viewer)
    );

    // Nothing opens a binary file here (only text): the user is told.
    std::fs::write(project.0.join("blob.bin"), [0u8, 1]).unwrap();
    apply(
        world,
        tree,
        &project.0,
        open(project.0.join("blob.bin"), true),
    );
    let latest = world.resource::<Notifications>().latest().unwrap();
    assert!(
        latest.text.starts_with("Couldn't open blob.bin"),
        "{}",
        latest.text
    );
}

#[test]
fn auto_shows_columns_when_wider_than_tall_and_the_tree_otherwise() {
    let auto = ViewMode::Auto;
    let size = |x, y| Vec2::new(x, y);
    // A side panel and a bottom panel.
    assert_eq!(auto.showing(size(280.0, 900.0)), Showing::Tree);
    assert_eq!(auto.showing(size(1400.0, 260.0)), Showing::Columns);
    // A big panel only a little wider than tall, and the other way.
    assert_eq!(auto.showing(size(960.0, 640.0)), Showing::Columns);
    assert_eq!(auto.showing(size(900.0, 1000.0)), Showing::Tree);
    // Square is the tree.
    assert_eq!(auto.showing(size(500.0, 500.0)), Showing::Tree);
    // A chosen mode ignores the shape.
    assert_eq!(ViewMode::Tree.showing(size(1400.0, 260.0)), Showing::Tree);
    assert_eq!(
        ViewMode::Columns.showing(size(280.0, 900.0)),
        Showing::Columns
    );
}

#[test]
fn the_panel_saves_under_its_old_name() {
    use bevy::reflect::TypePath;
    assert_eq!(FileExplorer::type_path(), "bedtime_filetree::FileTree");
    assert_eq!(FileExplorer::default().mode, ViewMode::Auto);
}

/// The columns' entries once `done` holds, a line per column.
fn columns_eventually(
    app: &mut App,
    explorer: Entity,
    done: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    for _ in 0..400 {
        app.update();
        let world = app.world();
        let root = root(world).unwrap();
        let view = world.get::<ExplorerView>(explorer).unwrap();
        let filter = world
            .get::<FileExplorer>(explorer)
            .unwrap()
            .filter(world.resource::<FileExplorerDefaults>());
        lines = columns(&root, view.selected(), world.resource::<Folders>(), filter)
            .iter()
            .map(|column| {
                column
                    .rows
                    .iter()
                    .map(|row| {
                        let mark = if row.expanded { ">" } else { "" };
                        format!("{}{mark}", row.name)
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        if done(&lines) {
            return lines;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("columns never got there: {lines:?}");
}

#[test]
fn columns_follow_the_selection_and_read_its_folders() {
    let project = Project::new("columns");
    std::fs::write(project.0.join("src/nested/deep.rs"), "").unwrap();
    let (mut app, explorer) = app(&project);
    {
        let mut view = app.world_mut().get_mut::<ExplorerView>(explorer).unwrap();
        view.showing = Some(Showing::Columns);
        view.selected = Some(project.0.join("src/nested"));
    }
    // The tree has only the root open; the columns read their own folders.
    let lines = columns_eventually(&mut app, explorer, |lines| {
        lines.len() == 3 && !lines[2].is_empty()
    });
    assert_eq!(
        lines,
        ["Docs src> A.txt b.txt", "nested> main.rs", "deep.rs"]
    );
    let world = app.world();
    assert!(
        !world
            .get::<FileExplorer>(explorer)
            .unwrap()
            .is_expanded(Path::new("src"))
    );

    // A file selected: its folder's column is the last.
    app.world_mut()
        .get_mut::<ExplorerView>(explorer)
        .unwrap()
        .selected = Some(project.0.join("src/main.rs"));
    let lines = columns_eventually(&mut app, explorer, |lines| lines.len() == 2);
    assert_eq!(lines[1], "nested main.rs");

    // Back in the tree, the folders down to the selection open.
    apply(
        app.world_mut(),
        explorer,
        &project.0,
        Intent::Reveal(project.0.join("src/nested/deep.rs")),
    );
    let world = app.world();
    let tree = world.get::<FileExplorer>(explorer).unwrap();
    assert!(tree.is_expanded(Path::new("src")) && tree.is_expanded(Path::new("src/nested")));
    assert_eq!(
        world.get::<ExplorerView>(explorer).unwrap().selected(),
        Some(project.0.join("src/nested/deep.rs").as_path())
    );
}

#[test]
fn the_mode_is_set_per_explorer() {
    let project = Project::new("mode");
    let (mut app, explorer) = app(&project);
    apply(
        app.world_mut(),
        explorer,
        &project.0,
        Intent::SetMode(ViewMode::Columns),
    );
    assert_eq!(
        app.world().get::<FileExplorer>(explorer).unwrap().mode,
        ViewMode::Columns
    );
}

#[test]
fn folders_holding_only_a_folder_show_as_one_row() {
    let project = Project::new("compact");
    let package = project.0.join("src/kotlin/com/example/app");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("Main.kt"), "").unwrap();
    std::fs::create_dir_all(project.0.join("Docs/a/b")).unwrap();
    let (mut app, tree) = app(&project);
    for folder in ["src", "src/kotlin"] {
        apply(
            app.world_mut(),
            tree,
            &project.0,
            Intent::Toggle(project.0.join(folder)),
        );
    }
    // Packages join with dots; other folders with slashes.
    eventually(&mut app, tree, |rows| {
        rows.iter().any(|row| row == "      com.example.app")
            && rows.iter().any(|row| row == "  Docs/a/b")
    });
    // Opening the row opens its last folder.
    apply(
        app.world_mut(),
        tree,
        &project.0,
        Intent::Toggle(package.clone()),
    );
    let rows = eventually(&mut app, tree, |rows| {
        rows.iter().any(|row| row == "        Main.kt")
    });
    assert!(rows.contains(&"      com.example.app".to_owned()), "{rows:?}");
    let view = app.world().get::<ExplorerView>(tree).unwrap();
    let row = view.rows().iter().find(|row| row.name == "com.example.app").unwrap();
    assert_eq!(row.path, package);
}

#[test]
fn companion_files_nest_under_their_source() {
    let names = [
        "Cargo.toml", "Cargo.lock", "index.ts", "index.d.ts", "app.js", "app.js.map", "app.min.js",
        "build.gradle.kts", "gradlew", "gradle.properties", "README.md",
    ];
    let under = |name| crate::nest_under(name, &names);
    assert_eq!(under("Cargo.lock"), Some("Cargo.toml"));
    assert_eq!(under("index.d.ts"), Some("index.ts"));
    assert_eq!(under("app.js.map"), Some("app.js"));
    assert_eq!(under("app.min.js"), Some("app.js"));
    assert_eq!(under("gradlew"), Some("build.gradle.kts"));
    assert_eq!(under("gradle.properties"), Some("build.gradle.kts"));
    assert_eq!(under("README.md"), None);
    assert_eq!(under("Cargo.toml"), None);
    // Without its source beside it, a file stays where it is.
    assert_eq!(crate::nest_under("Cargo.lock", &["Cargo.lock"]), None);
}
