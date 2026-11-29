//! A file explorer panel: the folders under the workbench's [`Root`], read in
//! the background and kept up to date by watching them, shown as a tree or as
//! columns ([`ViewMode`]; by default whichever suits the panel's shape). A
//! single click on a file opens a preview of it with `open_path`, a double
//! click or Enter opens it for good, and its context menu lists `viewers_for`
//! as "Open With".
use bedtime_filesystem::{EntryKind, Filesystem, watch::DirectoryWatcher};
#[cfg(feature = "persistence")]
use bedtime_workbench::persistence::ReflectPersist;
use bedtime_workbench::{ManagedTask, ManagedWork, Root};
use bevy::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

mod columns;
mod motion;
mod ops;
mod workbench;
pub mod vcs;
pub use bedtime_filesystem::operations::Operation;
pub use ops::{FileOperations, copy_files, paste_files, run_file_operation};
pub use workbench::{
    CollapseAllFolders, SelectOpenedFile, ToggleHiddenFiles, ToggleIgnoredFiles, ViewFilesAsColumns, ViewFilesAsTree,
    ViewFilesAutomatically, file_kind, open_files_factory,
};
/// Moved to `bedtime_ui`, where the icons are.
pub use bedtime_ui::file_icon;

#[cfg(test)]
mod tests;

impl bedtime_workbench::ShowPanel for FileExplorer {
    const SHOW: &'static str = "files.show";
}

pub struct FileExplorerPlugin;

impl Plugin for FileExplorerPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<FileExplorer>()
            .init_resource::<FileExplorerDefaults>()
            .init_resource::<Folders>()
            .init_resource::<workbench::Intents>()
            .init_resource::<vcs::GitStates>()
            .add_systems(Update, vcs::update)
            .init_resource::<FileOperations>()
            .add_systems(
                Update,
                (workbench::apply_intents, ops::finish_operations, update_folders)
                    .chain()
                    .in_set(FileExplorerSystems),
            )
            // Reads and operations under the old folder were cancelled with
            // the session; the next workspace's trees start fresh.
            .add_systems(
                bedtime_workbench::OnWorkspaceClose,
                |mut commands: Commands| {
                    commands.insert_resource(Folders::default());
                    commands.insert_resource(FileOperations::default());
                },
            );
        #[cfg(feature = "persistence")]
        {
            use bedtime_workbench::settings::SettingsAppExt;
            app.register_setting::<ShowHiddenFiles>()
                .register_setting::<ShowIgnoredFiles>()
                .register_setting::<AlwaysSelectOpened>()
                .register_setting::<NestFiles>()
                .register_setting::<FlattenPackages>()
                .register_setting::<ShowMembers>();
        }
        bedtime_workbench::PanelsAppExt::add_panel::<FileExplorer>(app);
        workbench::install_actions(app);
    }
}

/// Doing what the trees were asked, then reading and watching folders, in `Update`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileExplorerSystems;

#[cfg(feature = "persistence")]
bedtime_workbench::settings! {
    "Files" {
        /// Dot files and the like (a tree's menu changes that tree).
        pub ShowHiddenFiles: bool {
            default: false,
            key: "files.show_hidden",
            label: "Show hidden files",
            apply: |world, shown| world.resource_mut::<FileExplorerDefaults>().show_hidden = *shown,
        }
        /// Files Git ignores.
        pub ShowIgnoredFiles: bool {
            default: true,
            key: "files.show_ignored",
            label: "Show ignored files",
            apply: |world, shown| world.resource_mut::<FileExplorerDefaults>().show_ignored = *shown,
        }
        /// Companion files under their source, as IntelliJ and VS Code nest them.
        pub NestFiles: bool {
            default: true,
            key: "files.nest",
            label: "File nesting",
            description: "Companion files under the file they go with: Cargo.lock under Cargo.toml, .d.ts and .map files under their source, Gradle's files under build.gradle.kts",
            apply: |world, on| world.resource_mut::<FileExplorerDefaults>().nest = *on,
        }
        /// IntelliJ's Flatten Packages: a source folder's packages as one
        /// list of full names, rather than folders in folders.
        pub FlattenPackages: bool {
            default: false,
            key: "files.flatten_packages",
            label: "Flatten packages",
            description: "In a Kotlin or Java source folder, every package as one row with its full name (com.example.app.ui), rather than folders in folders",
            apply: |world, on| world.resource_mut::<FileExplorerDefaults>().flatten = *on,
        }
        /// IntelliJ's Show Members: a file opens in the tree to its classes,
        /// functions and fields.
        pub ShowMembers: bool {
            default: false,
            key: "files.show_members",
            label: "Show members",
            description: "Files open in the tree to what they declare (classes, functions, fields), as Structure lists them; clicking one goes to it",
            apply: |world, on| world.resource_mut::<FileExplorerDefaults>().members = *on,
        }
        /// IntelliJ's Always Select Opened File.
        pub AlwaysSelectOpened: bool {
            default: false,
            key: "files.always_select_opened",
            label: "Follow the editor",
            description: "Select the file of the focused editor in the tree, opening its folders",
            apply: |world, on| world.resource_mut::<FileExplorerDefaults>().always_select_opened = *on,
        }
    }
}

/// What trees show unless one is told otherwise (`FileExplorer::show_hidden`,
/// `show_ignored`). By default ignored files show, dimmed; hidden ones don't.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct FileExplorerDefaults {
    /// Hidden files: dot files, and those the system marks hidden.
    pub show_hidden: bool,
    /// Files Git ignores (`.gitignore`, `.git/info/exclude`, the global excludes).
    pub show_ignored: bool,
    /// Select the focused editor's file in the trees as it changes.
    pub always_select_opened: bool,
    /// Companion files nested under their source (`nest_under`).
    pub nest: bool,
    /// A JVM source folder's packages listed flat (`FlattenPackages`).
    pub flatten: bool,
    /// Files open to their members (`ShowMembers`).
    pub members: bool,
}

impl Default for FileExplorerDefaults {
    fn default() -> Self {
        Self {
            show_hidden: false,
            show_ignored: true,
            always_select_opened: false,
            nest: true,
            flatten: false,
            members: false,
        }
    }
}

/// The file explorer panel. How it shows files, which folders are open in
/// the tree, and whether it shows hidden and ignored files, is saved with it.
#[bedtime_ui::panel]
#[derive(Reflect, Clone, Debug)]
#[reflect(Component, Default)]
#[cfg_attr(feature = "persistence", reflect(Persist))]
// Saved under the name it had as bedtime-filetree's `FileTree`, so layouts
// saved before the rename still open.
#[type_path = "bedtime_filetree"]
#[type_name = "FileTree"]
#[require(ExplorerView)]
pub struct FileExplorer {
    /// Tree, columns, or whichever suits the panel's shape.
    #[reflect(default)]
    pub mode: ViewMode,
    /// Open folders in the tree, relative to the root; the empty path is the
    /// root itself.
    expanded: Vec<PathBuf>,
    /// Show hidden files; `None` follows `FileExplorerDefaults`.
    #[reflect(default)]
    pub show_hidden: Option<bool>,
    /// Show files Git ignores; `None` follows `FileExplorerDefaults`.
    #[reflect(default)]
    pub show_ignored: Option<bool>,
    /// The Scratches folder under the tree (`Scratches`) is open.
    #[reflect(default)]
    pub scratches_open: bool,
    /// Bumped when `expanded` changes, so the rows are worked out again.
    #[reflect(ignore)]
    generation: u64,
}

impl Default for FileExplorer {
    /// The root open.
    fn default() -> Self {
        Self {
            mode: ViewMode::default(),
            expanded: vec![PathBuf::new()],
            show_hidden: None,
            show_ignored: None,
            scratches_open: false,
            generation: 0,
        }
    }
}

impl FileExplorer {
    pub fn is_expanded(&self, relative: &Path) -> bool {
        self.expanded.iter().any(|open| open == relative)
    }

    /// Close every folder but the root.
    pub fn collapse_all(&mut self) {
        if self.expanded.len() > 1 || !self.is_expanded(Path::new("")) {
            self.expanded = vec![PathBuf::new()];
            self.generation += 1;
        }
    }

    pub fn set_expanded(&mut self, relative: &Path, expanded: bool) {
        if expanded == self.is_expanded(relative) {
            return;
        }
        if expanded {
            self.expanded.push(relative.to_owned());
        } else {
            self.expanded.retain(|open| open != relative);
        }
        self.generation += 1;
    }

    /// Open or close the Scratches folder under the tree.
    pub fn toggle_scratches(&mut self) {
        self.scratches_open = !self.scratches_open;
        self.generation += 1;
    }

    /// Whether hidden and ignored files show, given the defaults.
    pub fn filter(&self, defaults: &FileExplorerDefaults) -> TreeFilter {
        TreeFilter {
            hidden: self.show_hidden.unwrap_or(defaults.show_hidden),
            ignored: self.show_ignored.unwrap_or(defaults.show_ignored),
            nest: defaults.nest,
            flatten: defaults.flatten,
            members: defaults.members,
        }
    }

    /// The open folders, as paths under `root`.
    pub fn expanded_folders<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.expanded.iter().map(|relative| {
            if relative.as_os_str().is_empty() {
                root.to_owned()
            } else {
                root.join(relative)
            }
        })
    }
}

/// How an explorer shows files. Saved.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    Tree,
    Columns,
    /// The tree in a tall panel, columns in one wider than it is tall.
    #[default]
    Auto,
}

/// What an explorer shows right now: `ViewMode::Auto` settles on one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Showing {
    Tree,
    Columns,
}

/// How wide a column of the column view is.
pub const COLUMN_WIDTH: f32 = 220.0;

impl ViewMode {
    /// What to show in a panel of `size`: Auto shows columns when the panel
    /// is wider than it is tall, and the tree otherwise.
    pub fn showing(self, size: Vec2) -> Showing {
        match self {
            Self::Tree => Showing::Tree,
            Self::Columns => Showing::Columns,
            Self::Auto if size.x > size.y => Showing::Columns,
            Self::Auto => Showing::Tree,
        }
    }
}

/// Which kinds of files a tree shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeFilter {
    pub hidden: bool,
    pub ignored: bool,
    /// Companion files under their source file (`nest_under`).
    pub nest: bool,
    /// A JVM source folder's packages as one flat list.
    pub flatten: bool,
    /// Files open to their members.
    pub members: bool,
}

impl TreeFilter {
    pub const ALL: Self = Self {
        hidden: true,
        ignored: true,
        nest: false,
        flatten: false,
        members: false,
    };
}

/// A class, function or field in a file, as a row of the tree (`ShowMembers`).
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    /// The file it's in.
    pub file: PathBuf,
    /// The outline's kind: `function`, `class`, `field`…
    pub kind: String,
    /// Where its name is, from 0.
    pub line: u32,
    pub column: u32,
}

thread_local! {
    /// Files' members by their time, so the rows don't parse them again.
    static MEMBERS: std::cell::RefCell<std::collections::HashMap<PathBuf, (Option<std::time::SystemTime>, Vec<(String, String, usize, u32, u32)>)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// `file`'s members: label, kind, depth, line and column.
fn members_of(file: &Path) -> Vec<(String, String, usize, u32, u32)> {
    let time = std::fs::metadata(file).and_then(|m| m.modified()).ok();
    if let Some(found) = MEMBERS.with(|cache| {
        cache
            .borrow()
            .get(file)
            .filter(|(at, _)| *at == time)
            .map(|(_, members)| members.clone())
    }) {
        return found;
    }
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let members: Vec<(String, String, usize, u32, u32)> =
        bedtime_syntax::file_outline(&file.to_string_lossy(), &text)
            .unwrap_or_default()
            .into_iter()
            .map(|node| {
                let before = &text[..node.name_range.start.min(text.len())];
                let line = before.matches('\n').count() as u32;
                let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) as u32;
                (node.label, node.kind, node.depth, line, column)
            })
            .collect();
    MEMBERS.with(|cache| cache.borrow_mut().insert(file.to_owned(), (time, members.clone())));
    members
}

/// Whether `folder` is a JVM source folder (`src/main/kotlin`), whose
/// folders are packages.
fn package_root(folders: &Folders, folder: &Path) -> bool {
    matches!(
        folder_role(folders, folder, EntryKind::Directory),
        FolderRole::Sources | FolderRole::Tests
    ) && matches!(
        folder.file_name().and_then(|name| name.to_str()),
        Some("kotlin" | "java" | "scala" | "groovy")
    )
}

/// The folders under `folder`, as far as they're read, shallow first.
fn descendants(folders: &Folders, folder: &Path, filter: TreeFilter) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut queue = std::collections::VecDeque::from([folder.to_owned()]);
    while let Some(at) = queue.pop_front() {
        if found.len() >= MAX_FOLDERS {
            break;
        }
        for entry in visible(folders, &at, filter) {
            if entry.kind == EntryKind::Directory {
                found.push(entry.path.clone());
                queue.push_back(entry.path.clone());
            }
        }
    }
    found
}

/// The file `name` nests under, of those beside it (`siblings`): a lock file
/// under its manifest, generated files under their source, Gradle's files
/// under the build script, as VS Code's file nesting patterns have them.
pub fn nest_under<'a>(name: &str, siblings: &[&'a str]) -> Option<&'a str> {
    let has = |wanted: &str| siblings.iter().copied().find(|s| *s == wanted && *s != name);
    let manifest = match name {
        "Cargo.lock" | "rust-toolchain.toml" | "rustfmt.toml" | ".rustfmt.toml" | "clippy.toml" => {
            Some("Cargo.toml")
        }
        "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "bun.lockb" | ".npmrc" => Some("package.json"),
        "gradle.properties" | "gradlew" | "gradlew.bat" | "local.properties" | "gradle.lockfile"
        | "settings.gradle.kts" | "settings.gradle" => {
            return has("build.gradle.kts").or_else(|| has("build.gradle"));
        }
        _ => None,
    };
    if let Some(manifest) = manifest {
        return has(manifest);
    }
    // Generated beside their source: `x.js.map`, `x.d.ts`, `x.min.js`.
    if let Some(source) = name.strip_suffix(".map") {
        return has(source);
    }
    if let Some(stem) = name.strip_suffix(".d.ts") {
        return has(&format!("{stem}.ts")).or_else(|| has(&format!("{stem}.js")));
    }
    for (generated, source) in [(".min.js", ".js"), (".min.css", ".css")] {
        if let Some(stem) = name.strip_suffix(generated) {
            return has(&format!("{stem}{source}"));
        }
    }
    None
}

/// What's drawn: the tree's rows, the columns, the selection (shared by
/// both views), scrolling. Not saved.
#[derive(Component, Default)]
pub struct ExplorerView {
    rows: Arc<[Row]>,
    /// The files' Git states, as drawn.
    pub(crate) git: Arc<std::collections::HashMap<String, vcs::GitState>>,
    /// What `rows` was worked out from: root, tree generation, folders
    /// revision, what shows.
    rows_from: Option<(PathBuf, u64, u64, TreeFilter, Option<std::time::SystemTime>)>,
    columns: Arc<[Column]>,
    /// What `columns` was worked out from: root, selection, folders revision,
    /// what shows.
    columns_from: Option<(PathBuf, Option<PathBuf>, u64, TreeFilter)>,
    /// The tree or the columns, as last drawn; `None` before the first draw.
    showing: Option<Showing>,
    selected: Option<PathBuf>,
    /// Scroll so this row shows, once it's there.
    reveal: Option<PathBuf>,
    /// The context menu's file and what can open it, found when it opened.
    menu: Option<(PathBuf, Vec<(bedtime_workbench::ViewerId, &'static str)>)>,
    /// What plugins offer on the menu's path (`PathActions`): index, label.
    menu_actions: Vec<(usize, String)>,
    /// Speed search: what's been typed in the tree (lower case), kept
    /// until Escape, a click, or the tree losing the keyboard.
    typed: String,
    /// A name being typed (new file or folder, rename).
    naming: Option<workbench::Naming>,
    /// Rows moving as folders open and close.
    motions: motion::Motions,
    /// The entry whose tooltip shows, and its metadata.
    details: Option<(PathBuf, Option<bedtime_filesystem::Metadata>)>,
}

impl ExplorerView {
    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// What was last drawn.
    pub fn showing(&self) -> Option<Showing> {
        self.showing
    }
}

/// A column of the column view: a folder's entries.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub folder: PathBuf,
    /// Its entries that show; `expanded` marks the one whose column follows.
    pub rows: Vec<Row>,
    /// Not read yet.
    pub loading: bool,
    pub error: Option<String>,
}

/// One line of the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub kind: EntryKind,
    /// Hidden, or in a hidden folder.
    pub hidden: bool,
    /// Ignored by Git, or in an ignored folder.
    pub ignored: bool,
    /// A folder that's open.
    pub expanded: bool,
    /// For an open folder: still being read, or why it couldn't be.
    pub loading: bool,
    pub error: Option<String>,
    /// What a folder is to its build (a module, a source root, a package);
    /// `Plain` for files.
    pub role: FolderRole,
    /// A file with companion files nested under it, or members: it opens
    /// and closes as a folder does (`expanded`).
    pub nests: bool,
    /// A class, function or field of a file (`ShowMembers`), not a file.
    pub member: Option<Member>,
}

/// What a folder is to the build it's in, as IntelliJ tells them apart: by
/// colour, and a package by its icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderRole {
    #[default]
    Plain,
    /// A build's module: it has a Gradle build script.
    Module,
    /// Where a source set's code is (`src/main/kotlin`, a crate's `src`).
    Sources,
    /// Where tests are (`src/test/kotlin`, a crate's `tests`).
    Tests,
    /// A source set's resources (`src/main/resources`, Android's `res`).
    Resources,
    /// A folder inside a source root: a package.
    Package,
    /// What the build makes or keeps for itself (`build`, `.gradle`,
    /// `target`).
    Generated,
}

/// What `folder` (`kind`, as listed) is to its build. Looks only at what's
/// been listed already.
fn folder_role(folders: &Folders, folder: &Path, kind: EntryKind) -> FolderRole {
    if kind != EntryKind::Directory {
        return FolderRole::Plain;
    }
    let lists = |folder: &Path, names: &[&str]| {
        folders.entries(folder).is_some_and(|entries| {
            entries.iter().any(|entry| names.contains(&entry.name.as_str()))
        })
    };
    if lists(folder, &["build.gradle.kts", "build.gradle"]) {
        return FolderRole::Module;
    }
    // An Xcode app (`iosApp`), and a build's group of modules at its top
    // (`feature`, `platform`): shown as what they hold.
    let xcode = folders.entries(folder).is_some_and(|entries| {
        entries
            .iter()
            .any(|entry| entry.name.ends_with(".xcodeproj") || entry.name.ends_with(".xcworkspace"))
    });
    let name = folder
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let group = matches!(
        name.as_str(),
        "feature" | "features" | "platform" | "core" | "shared" | "common" | "libs" | "library" | "libraries" | "modules"
    ) && folder
        .parent()
        .is_some_and(|parent| lists(parent, &["settings.gradle.kts", "settings.gradle"]));
    if xcode || group {
        return FolderRole::Module;
    }
    let crate_folder = || folder.parent().is_some_and(|parent| lists(parent, &["Cargo.toml"]));
    folder_role_by_path(folder, crate_folder)
}

/// [`folder_role`] from the path alone, but for whether it's in a Rust
/// crate's folder (`crate_folder`, asked only when that matters).
pub(crate) fn folder_role_by_path(folder: &Path, crate_folder: impl Fn() -> bool) -> FolderRole {
    let name_of = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let name = name_of(folder);
    if matches!(
        name.as_str(),
        "build" | "out" | "target" | ".gradle" | ".kotlin" | ".idea" | ".cxx" | "node_modules"
            | ".git"
    ) {
        return FolderRole::Generated;
    }
    // `src/<set>/<this>`, where a source set is `main`, `test`,
    // `commonMain`, `androidUnitTest`...
    let set = folder.parent();
    let in_source_set = set
        .and_then(Path::parent)
        .is_some_and(|src| name_of(src) == "src");
    let testing = set.is_some_and(|set| name_of(set).to_ascii_lowercase().contains("test"));
    if in_source_set {
        match name.as_str() {
            "kotlin" | "java" | "scala" | "groovy" | "swift" | "aidl" => {
                return if testing { FolderRole::Tests } else { FolderRole::Sources };
            }
            "resources" | "res" | "composeResources" | "assets" => return FolderRole::Resources,
            _ => {}
        }
    }
    // Inside a JVM source root: a package.
    let in_source_root = folder.ancestors().skip(1).any(|ancestor| {
        matches!(name_of(ancestor).as_str(), "kotlin" | "java" | "scala" | "groovy")
            && ancestor
                .parent()
                .and_then(Path::parent)
                .is_some_and(|src| name_of(src) == "src")
    });
    if in_source_root {
        return FolderRole::Package;
    }
    match name.as_str() {
        "src" if crate_folder() => FolderRole::Sources,
        "tests" | "benches" if crate_folder() => FolderRole::Tests,
        _ => FolderRole::Plain,
    }
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub kind: EntryKind,
    pub hidden: bool,
    /// Git ignores it. Only worked out on the local filesystem.
    pub ignored: bool,
}

/// The folders open in any file tree, shared by them all: their last listing,
/// and a watch on each. A folder is read again when its watch reports a change;
/// without a working watcher, every two seconds.
#[derive(Resource)]
pub struct Folders {
    filesystem: Filesystem,
    /// `Root`, resolved: listings use resolved paths.
    root: Option<Result<PathBuf, String>>,
    root_from: Option<PathBuf>,
    folders: HashMap<PathBuf, Folder>,
    watcher: Option<Mutex<DirectoryWatcher>>,
    watch_error: Option<String>,
    polled: Instant,
    /// Bumped when any listing changes.
    revision: u64,
}

#[derive(Default)]
struct Folder {
    entries: Option<Arc<[Entry]>>,
    error: Option<String>,
    reading: Option<ManagedTask<Result<Vec<Entry>, String>>>,
    /// Read again once the current read finishes.
    stale: bool,
    /// Watching worked. It's tried again on each read until it does.
    watched: bool,
}

impl Default for Folders {
    fn default() -> Self {
        Self::new(Filesystem::local())
    }
}

/// More open folders than this aren't read.
pub const MAX_FOLDERS: usize = 4096;
const POLL: Duration = Duration::from_secs(2);

impl Folders {
    pub fn new(filesystem: Filesystem) -> Self {
        let (watcher, watch_error) = match DirectoryWatcher::new() {
            Ok(watcher) => (Some(Mutex::new(watcher)), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Self {
            filesystem,
            root: None,
            root_from: None,
            folders: HashMap::new(),
            watcher,
            watch_error,
            polled: Instant::now(),
            revision: 0,
        }
    }

    /// A folder's last listing, sorted folders first then by name.
    pub fn entries(&self, folder: &Path) -> Option<&[Entry]> {
        self.folders.get(folder)?.entries.as_deref()
    }

    pub fn error(&self, folder: &Path) -> Option<&str> {
        self.folders.get(folder)?.error.as_deref()
    }

    pub fn is_reading(&self, folder: &Path) -> bool {
        self.folders
            .get(folder)
            .is_some_and(|folder| folder.reading.is_some())
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The root the trees show (`Root`, resolved), or why it can't be shown.
    pub fn root(&self) -> Option<Result<&Path, &str>> {
        self.root
            .as_ref()
            .map(|root| root.as_deref().map_err(String::as_str))
    }

    /// Read every open folder again.
    pub fn refresh(&mut self) {
        self.root_from = None;
        for folder in self.folders.values_mut() {
            folder.stale = true;
        }
    }

    /// Why changes aren't being watched, if they aren't.
    pub fn watch_error(&self) -> Option<&str> {
        self.watch_error.as_deref()
    }
}

/// The root the trees show, if there's one that can be.
fn root(world: &World) -> Option<PathBuf> {
    Some(world.resource::<Folders>().root()?.ok()?.to_owned())
}

/// Keep the folders the trees have open read and watched; let go of the rest.
fn update_folders(world: &mut World) {
    let given = world.get_resource::<Root>().map(|root| root.0.clone());
    let mut folders = world.resource_mut::<Folders>();
    if folders.root_from != given {
        folders.root = given.as_ref().map(|root| {
            folders
                .filesystem
                .source(root)
                .canonicalize()
                .map(|source| source.path().to_owned())
                .map_err(|error| error.to_string())
        });
        folders.root_from = given;
    }
    let wanted: Vec<PathBuf> = match root(world) {
        Some(root) => {
            let mut explorers = world.query::<(&FileExplorer, Option<&ExplorerView>)>();
            let listed = world.resource::<Folders>();
            let wanted: Vec<PathBuf> = explorers
                .iter(world)
                .flat_map(|(tree, view)| match view {
                    // Columns show the folders down to the selection.
                    Some(view) if view.showing == Some(Showing::Columns) => {
                        column_folders(&root, view.selected.as_deref(), listed)
                    }
                    _ => {
                        let filter = tree.filter(world.resource::<FileExplorerDefaults>());
                        compacted(tree.expanded_folders(&root).collect(), listed, filter)
                    }
                })
                .collect();
            // In the order they matter (shallow folders first), so a cap
            // drops deep ones, never the top's (whose listings give rows their
            // module icons and compacted paths).
            let mut seen = std::collections::HashSet::new();
            let mut wanted: Vec<PathBuf> =
                wanted.into_iter().filter(|path| seen.insert(path.clone())).collect();
            wanted.truncate(MAX_FOLDERS);
            wanted.sort();
            wanted
        }
        None => Vec::new(),
    };
    world.resource_scope(|world, mut folders: Mut<Folders>| {
        let folders = &mut *folders;
        let mut changed = false;

        // Folders no longer open.
        let gone: Vec<PathBuf> = folders
            .folders
            .keys()
            .filter(|path| wanted.binary_search(path).is_err())
            .cloned()
            .collect();
        for path in gone {
            let folder = folders.folders.remove(&path).unwrap();
            if let Some(task) = folder.reading {
                task.cancel();
            }
            if folder.watched
                && let Some(watcher) = &folders.watcher
            {
                let _ = watcher.lock().unwrap().unwatch(&path);
            }
        }

        // What changed on disk.
        if let Some(watcher) = &folders.watcher {
            match watcher.lock().unwrap().poll() {
                Ok(batch) => {
                    if let Some(error) = batch.error {
                        folders.watch_error = Some(error);
                    }
                    // A changed .gitignore can change what's ignored below it.
                    let ignores_changed = batch
                        .events
                        .iter()
                        .any(|event| event.path.file_name().is_some_and(|n| n == ".gitignore"));
                    for event in batch.events {
                        // A changed folder, or a changed entry in one.
                        for path in [Some(event.path.as_path()), event.path.parent()]
                            .into_iter()
                            .flatten()
                        {
                            if let Some(folder) = folders.folders.get_mut(path) {
                                folder.stale = true;
                            }
                        }
                    }
                    if batch.rescan || ignores_changed {
                        folders.folders.values_mut().for_each(|f| f.stale = true);
                    }
                }
                Err(error) => folders.watch_error = Some(error.to_string()),
            }
        }
        if folders.watch_error.is_some() && folders.polled.elapsed() >= POLL {
            folders.polled = Instant::now();
            folders.folders.values_mut().for_each(|f| f.stale = true);
        }

        // Finished reads.
        for folder in folders.folders.values_mut() {
            let Some(task) = &folder.reading else {
                continue;
            };
            let result = match task.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err("The folder couldn't be read".to_owned())
                }
            };
            folder.reading = None;
            match result {
                Ok(entries) => {
                    // A watch event for an unchanged listing redraws nothing.
                    if !folder
                        .entries
                        .as_deref()
                        .is_some_and(|old| same(old, &entries))
                    {
                        folder.entries = Some(entries.into());
                        changed = true;
                    }
                    changed |= folder.error.take().is_some();
                }
                Err(error) => {
                    // The last listing stays: a failed reread isn't a deletion.
                    changed |= folder.error.as_ref() != Some(&error);
                    folder.error = Some(error);
                }
            }
        }

        // New and stale folders. A folder is watched before it's read, so a
        // change in between isn't missed.
        let Some(mut work) = world.get_resource_mut::<ManagedWork>() else {
            return;
        };
        for path in &wanted {
            let folder = folders.folders.entry(path.clone()).or_insert_with(|| {
                changed = true;
                Folder {
                    stale: true,
                    ..default()
                }
            });
            if folder.stale && folder.reading.is_none() {
                folder.stale = false;
                if !folder.watched
                    && let Some(watcher) = &folders.watcher
                {
                    folder.watched = watcher.lock().unwrap().watch(path).is_ok();
                }
                let filesystem = folders.filesystem.clone();
                let target = path.clone();
                match work.spawn_task(None, format!("Reading {}", path.display()), move |cancel| {
                    read(&filesystem, &target, &|| cancel.is_cancelled())
                }) {
                    Ok(task) => folder.reading = Some(task),
                    Err(error) => folder.error = Some(error),
                }
            }
        }
        if changed {
            folders.revision += 1;
        }
    });
}

fn same(old: &[Entry], new: &[Entry]) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(a, b)| a.path == b.path && a.kind == b.kind && a.ignored == b.ignored)
}

/// A folder's entries: folders first, then by name ignoring case.
fn read(
    filesystem: &Filesystem,
    folder: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Entry>, String> {
    let entries = filesystem
        .source(folder)
        .read_directory(cancelled)
        .map_err(|error| error.to_string())?;
    let mut entries: Vec<Entry> = entries
        .into_iter()
        .map(|entry| Entry {
            name: entry.name.to_string_lossy().into_owned(),
            path: entry.path,
            kind: entry.kind,
            hidden: entry.hidden,
            ignored: false,
        })
        .collect();
    if filesystem.is_local() {
        mark_ignored(folder, &mut entries);
    }
    entries.sort_by(|a, b| {
        (b.kind == EntryKind::Directory)
            .cmp(&(a.kind == EntryKind::Directory))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(entries)
}

/// Mark the entries Git ignores: those a walk of `folder` that applies Git's
/// ignore files (its own, its parents', `.git/info/exclude`, the global
/// excludes) leaves out. Outside a Git repository nothing is ignored.
fn mark_ignored(folder: &Path, entries: &mut [Entry]) {
    let kept: std::collections::HashSet<PathBuf> = ignore::WalkBuilder::new(folder)
        .max_depth(Some(1))
        .standard_filters(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .parents(true)
        .require_git(true)
        .build()
        .filter_map(Result::ok)
        .map(ignore::DirEntry::into_path)
        .collect();
    for entry in entries {
        entry.ignored = !kept.contains(&entry.path);
    }
}

/// The rows a tree shows: the root, then each open folder's entries that
/// `filter` lets through.
pub fn rows(root: &Path, tree: &FileExplorer, folders: &Folders, filter: TreeFilter) -> Vec<Row> {
    let mut rows = Vec::new();
    let name = root.file_name().map_or_else(
        || root.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    push(
        &mut rows,
        root,
        root,
        name,
        0,
        EntryKind::Directory,
        (false, false),
        tree,
        folders,
        filter,
        &[],
    );
    rows
}

/// bEd's scratch files' folder (New Scratch File keeps them there), under
/// its data folder.
pub fn scratches_folder(world: &World) -> Option<PathBuf> {
    let base = world
        .get_resource::<bedtime_workbench::persistence::PersistenceDirectory>()?
        .0
        .clone()?;
    Some(base.join("scratches"))
}

/// IntelliJ's Scratches and Consoles: a second root under the tree, once
/// there are scratches, and its files while it's open.
pub fn scratch_rows(rows: &mut Vec<Row>, folder: &Path, open: bool) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    if files.is_empty() {
        return;
    }
    files.sort();
    let row = |path: PathBuf, name: String, depth, kind, expanded| Row {
        path,
        name,
        depth,
        kind,
        hidden: false,
        ignored: false,
        expanded,
        loading: false,
        error: None,
        role: FolderRole::Plain,
        nests: false,
        member: None,
    };
    rows.push(row(folder.to_owned(), "Scratches".into(), 0, EntryKind::Directory, open));
    if open {
        for path in files {
            let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            rows.push(row(path, name, 1, EntryKind::File, false));
        }
    }
}

/// `open` and the folders read to show them compacted: each open folder's
/// folders, to learn which hold just one folder, and the folders down such
/// chains (`com` in `com/example/app`).
fn compacted(mut open: Vec<PathBuf>, folders: &Folders, filter: TreeFilter) -> Vec<PathBuf> {
    // Shallow first, breadth first: past the cap, what's left out is deep.
    open.sort_by_key(|path| path.components().count());
    let mut wanted = open.clone();
    let mut chains: std::collections::VecDeque<PathBuf> = std::collections::VecDeque::new();
    for folder in &open {
        for entry in visible(folders, folder, filter) {
            if entry.kind == EntryKind::Directory {
                chains.push_back(entry.path.clone());
            }
        }
    }
    while let Some(folder) = chains.pop_front() {
        if wanted.len() >= MAX_FOLDERS {
            break;
        }
        if let Some(only) = only_folder(folders, &folder, filter) {
            chains.push_back(only.path.clone());
        }
        wanted.push(folder);
    }
    // Flattened, an open source folder's packages are all read, to list
    // them (and their files, those open).
    if filter.flatten {
        let roots: Vec<PathBuf> = wanted
            .iter()
            .filter(|folder| package_root(folders, folder))
            .cloned()
            .collect();
        for root in roots {
            wanted.extend(descendants(folders, &root, filter));
        }
    }
    wanted
}

/// `folder`'s entries `filter` lets through.
fn visible<'a>(
    folders: &'a Folders,
    folder: &Path,
    filter: TreeFilter,
) -> impl Iterator<Item = &'a Entry> {
    folders
        .entries(folder)
        .unwrap_or_default()
        .iter()
        .filter(move |entry| (filter.hidden || !entry.hidden) && (filter.ignored || !entry.ignored))
}

/// The folder `folder` holds, when it holds nothing else: the two show as
/// one row, as IntelliJ compacts middle packages.
fn only_folder<'a>(folders: &'a Folders, folder: &Path, filter: TreeFilter) -> Option<&'a Entry> {
    let mut entries = visible(folders, folder, filter);
    let only = entries.next()?;
    (entries.next().is_none() && only.kind == EntryKind::Directory).then_some(only)
}

/// Whether each folder among `entries` has been read down its chain of
/// only-folders (`src` → `main` → `kotlin`): its row's name and role are
/// known. A folder that couldn't be read, or isn't read (past the cap),
/// counts as read.
fn chains_read(folders: &Folders, entries: &[Entry], filter: TreeFilter) -> bool {
    if folders.folders.len() >= MAX_FOLDERS {
        return true;
    }
    entries
        .iter()
        .filter(|entry| entry.kind == EntryKind::Directory && (filter.hidden || !entry.hidden) && (filter.ignored || !entry.ignored))
        .all(|entry| {
            let mut path = entry.path.clone();
            for _ in 0..32 {
                match folders.folders.get(&path) {
                    Some(folder) if folder.error.is_some() => return true,
                    Some(folder) if folder.entries.is_some() => {}
                    // Not read yet, or being read.
                    _ => return false,
                }
                match only_folder(folders, &path, filter) {
                    Some(only) => path = only.path.clone(),
                    None => return true,
                }
            }
            true
        })
}

/// How a compacted row joins its folders' names: with dots for packages
/// (folders inside a source folder, `com.example.app`), else with slashes.
fn joiner(root: &Path, folder: &Path) -> &'static str {
    let package = folder
        .parent()
        .and_then(|parent| parent.strip_prefix(root).ok())
        .is_some_and(|relative| {
            relative.components().any(|c| {
                matches!(
                    c.as_os_str().to_str(),
                    Some("kotlin" | "java" | "scala" | "groovy")
                )
            })
        });
    if package { "." } else { "/" }
}

#[allow(clippy::too_many_arguments)]
fn push(
    rows: &mut Vec<Row>,
    root: &Path,
    path: &Path,
    name: String,
    depth: usize,
    kind: EntryKind,
    (hidden, ignored): (bool, bool),
    tree: &FileExplorer,
    folders: &Folders,
    filter: TreeFilter,
    nested: &[&Entry],
) {
    // A folder holding only a folder shows as one row with it, down the
    // chain: the row is the last folder's. Its role is the first's
    // (`composeResources/drawable` is resources), else the last's
    // (`main/kotlin` is sources).
    let first_role = if depth > 0 {
        folder_role(folders, path, kind)
    } else {
        FolderRole::Plain
    };
    let mut path = path.to_owned();
    let mut name = name;
    let (mut hidden, mut ignored) = (hidden, ignored);
    if kind == EntryKind::Directory && depth > 0 {
        let join = joiner(root, &path);
        // A source folder (`kotlin`) stays apart from its packages.
        while let Some(only) = only_folder(folders, &path, filter)
            .filter(|only| joiner(root, &only.path) == join)
        {
            name = format!("{name}{join}{}", only.name);
            path = only.path.clone();
            hidden |= only.hidden;
            ignored |= only.ignored;
        }
    }
    let path = path.as_path();
    let opened = path
        .strip_prefix(root)
        .is_ok_and(|relative| tree.is_expanded(relative));
    let open = kind == EntryKind::Directory && opened;
    // A file opens to its members too, when the tree shows them.
    let has_members = filter.members
        && kind == EntryKind::File
        && bedtime_syntax::has_outline(&path.to_string_lossy());
    let nest_open = (!nested.is_empty() || has_members) && opened;
    let entries = open
        .then(|| folders.entries(path))
        .flatten()
        // Its rows once their compacted names are known: shown at once,
        // `src/main` (plain) became `src/main/kotlin` (sources) a read later.
        .filter(|entries| chains_read(folders, entries, filter));
    rows.push(Row {
        path: path.to_owned(),
        name,
        depth,
        kind,
        hidden,
        ignored,
        expanded: open || nest_open,
        loading: open && entries.is_none() && folders.error(path).is_none(),
        error: open
            .then(|| folders.error(path).map(str::to_owned))
            .flatten(),
        role: match first_role {
            FolderRole::Plain if depth > 0 => folder_role(folders, path, kind),
            role => role,
        },
        nests: !nested.is_empty() || has_members,
        member: None,
    });
    if has_members && opened {
        for (index, (label, kind, member_depth, line, column)) in members_of(path).into_iter().enumerate() {
            rows.push(Row {
                path: PathBuf::from(format!("{}#{index}", path.display())),
                name: label,
                depth: depth + 1 + member_depth,
                kind: EntryKind::Other,
                hidden,
                ignored,
                expanded: false,
                loading: false,
                error: None,
                role: FolderRole::Plain,
                nests: false,
                member: Some(Member {
                    file: path.to_owned(),
                    kind,
                    line,
                    column,
                }),
            });
        }
    }
    // A source folder's packages, flattened: those with files, by their
    // full names, each opening to its files.
    if open && filter.flatten && package_root(folders, path) {
        flat_packages(rows, root, path, depth, (hidden, ignored), tree, folders, filter);
        return;
    }
    // A file's companions, under it while it's open.
    if nest_open {
        for entry in nested {
            push(
                rows,
                root,
                &entry.path,
                entry.name.clone(),
                depth + 1,
                entry.kind,
                (hidden || entry.hidden, ignored || entry.ignored),
                tree,
                folders,
                filter,
                &[],
            );
        }
    }
    let shown: Vec<&Entry> = entries
        .into_iter()
        .flatten()
        .filter(|entry| {
            let hidden = hidden || entry.hidden;
            let ignored = ignored || entry.ignored;
            !(hidden && !filter.hidden || ignored && !filter.ignored)
        })
        .collect();
    // Which files go under which (only files nest, under files).
    let names: Vec<&str> = shown
        .iter()
        .filter(|entry| entry.kind != EntryKind::Directory)
        .map(|entry| entry.name.as_str())
        .collect();
    let parent_of = |entry: &Entry| {
        (filter.nest && entry.kind != EntryKind::Directory)
            .then(|| nest_under(&entry.name, &names))
            .flatten()
    };
    for entry in &shown {
        if parent_of(entry).is_some() {
            continue;
        }
        let companions: Vec<&Entry> = shown
            .iter()
            .copied()
            .filter(|other| parent_of(other) == Some(entry.name.as_str()))
            .collect();
        push(
            rows,
            root,
            &entry.path,
            entry.name.clone(),
            depth + 1,
            entry.kind,
            (hidden || entry.hidden, ignored || entry.ignored),
            tree,
            folders,
            filter,
            &companions,
        );
    }
}

/// A source folder's rows flattened (`FlattenPackages`): its own files,
/// then each package holding files as one row, `com.example.app`.
#[allow(clippy::too_many_arguments)]
fn flat_packages(
    rows: &mut Vec<Row>,
    root: &Path,
    source: &Path,
    depth: usize,
    (hidden, ignored): (bool, bool),
    tree: &FileExplorer,
    folders: &Folders,
    filter: TreeFilter,
) {
    let files = |folder: &Path| -> Vec<Entry> {
        visible(folders, folder, filter)
            .filter(|entry| entry.kind != EntryKind::Directory)
            .cloned()
            .collect()
    };
    let mut packages: Vec<(String, PathBuf)> = descendants(folders, source, filter)
        .into_iter()
        .filter(|folder| !files(folder).is_empty() || visible(folders, folder, filter).next().is_none())
        .filter_map(|folder| {
            let name = folder
                .strip_prefix(source)
                .ok()?
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(".");
            Some((name, folder))
        })
        .collect();
    packages.sort();
    for (name, folder) in packages {
        let opened = folder
            .strip_prefix(root)
            .is_ok_and(|relative| tree.is_expanded(relative));
        rows.push(Row {
            path: folder.clone(),
            name,
            depth: depth + 1,
            kind: EntryKind::Directory,
            hidden,
            ignored,
            expanded: opened,
            loading: opened && folders.entries(&folder).is_none(),
            error: None,
            role: FolderRole::Package,
            nests: false,
            member: None,
        });
        if opened {
            for entry in files(&folder) {
                push(
                    rows,
                    root,
                    &entry.path,
                    entry.name.clone(),
                    depth + 2,
                    entry.kind,
                    (hidden || entry.hidden, ignored || entry.ignored),
                    tree,
                    folders,
                    filter,
                    &[],
                );
            }
        }
    }
    for entry in files(source) {
        push(
            rows,
            root,
            &entry.path,
            entry.name.clone(),
            depth + 1,
            entry.kind,
            (hidden || entry.hidden, ignored || entry.ignored),
            tree,
            folders,
            filter,
            &[],
        );
    }
}

/// The folders the column view shows for `selected`: the root, each folder
/// down to it, and it if it's a folder. A path not (yet) listed as a folder
/// ends the columns.
pub fn column_folders(root: &Path, selected: Option<&Path>, folders: &Folders) -> Vec<PathBuf> {
    let mut chain = vec![root.to_owned()];
    let Some(relative) = selected.and_then(|selected| selected.strip_prefix(root).ok()) else {
        return chain;
    };
    for part in relative.components() {
        let at = chain.last().unwrap();
        let next = at.join(part);
        let folder = folders
            .entries(at)
            .and_then(|entries| entries.iter().find(|entry| entry.path == next))
            .is_some_and(|entry| entry.kind == EntryKind::Directory);
        if !folder {
            break;
        }
        chain.push(next);
    }
    chain
}

/// The columns for `selected`: each of `column_folders`' entries that
/// `filter` lets through. What's in a hidden or ignored folder is too.
pub fn columns(
    root: &Path,
    selected: Option<&Path>,
    folders: &Folders,
    filter: TreeFilter,
) -> Vec<Column> {
    let chain = column_folders(root, selected, folders);
    let (mut hidden, mut ignored) = (false, false);
    let mut columns = Vec::with_capacity(chain.len());
    for (index, folder) in chain.iter().enumerate() {
        let entries = folders.entries(folder);
        let rows = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let hidden = hidden || entry.hidden;
                let ignored = ignored || entry.ignored;
                if hidden && !filter.hidden || ignored && !filter.ignored {
                    return None;
                }
                Some(Row {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    depth: index + 1,
                    kind: entry.kind,
                    hidden,
                    ignored,
                    expanded: chain.get(index + 1) == Some(&entry.path),
                    loading: false,
                    error: None,
                    role: folder_role(folders, &entry.path, entry.kind),
                    nests: false,
                    member: None,
                })
            })
            .collect();
        if let Some(next) = chain.get(index + 1)
            && let Some(entry) = entries
                .into_iter()
                .flatten()
                .find(|entry| &entry.path == next)
        {
            hidden |= entry.hidden;
            ignored |= entry.ignored;
        }
        columns.push(Column {
            folder: folder.clone(),
            rows,
            loading: entries.is_none() && folders.error(folder).is_none(),
            error: folders.error(folder).map(str::to_owned),
        });
    }
    columns
}

/// Bring `view.columns` up to date.
fn refresh_columns(root: &Path, folders: &Folders, filter: TreeFilter, view: &mut ExplorerView) {
    let from = (
        root.to_owned(),
        view.selected.clone(),
        folders.revision,
        filter,
    );
    if view.columns_from.as_ref() != Some(&from) {
        view.columns = columns(root, view.selected.as_deref(), folders, filter).into();
        view.columns_from = Some(from);
    }
}

/// Bring `view.rows` up to date.
fn refresh_rows(
    root: &Path,
    tree: &FileExplorer,
    folders: &Folders,
    filter: TreeFilter,
    scratches: Option<&Path>,
    view: &mut ExplorerView,
) {
    let scratches_folder = scratches;
    // A scratch made or deleted changes its folder's time.
    let scratches = scratches.and_then(|folder| std::fs::metadata(folder).ok()?.modified().ok());
    let from = (root.to_owned(), tree.generation, folders.revision, filter, scratches);
    if view.rows_from.as_ref() != Some(&from) {
        let mut rows = rows(root, tree, folders, filter);
        if let Some(folder) = scratches_folder {
            scratch_rows(&mut rows, folder, tree.scratches_open);
        }
        view.rows = rows.into();
        view.rows_from = Some(from);
    }
}
