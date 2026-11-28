//! What a Gradle build can run: the projects its discovery reports
//! (`run-targets.init.gradle`), and the run targets made from them and from
//! the Xcode projects beside them.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The lines the init script prints its JSON between.
const BEGIN: &str = "<<<bed-run-targets";
const END: &str = "bed-run-targets>>>";

/// One Gradle project, as discovery describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradleProject {
    /// `:composeApp`, `:feature:x:impl`; the root project is `:`.
    pub path: String,
    #[serde(default)]
    pub dir: PathBuf,
    /// The plugins of interest it applies (`com.android.application`, ...).
    #[serde(default)]
    pub plugins: Vec<String>,
    /// The tasks of interest it has (`run`, `installDebug`, ...).
    #[serde(default)]
    pub tasks: Vec<String>,
    /// An Android app's id (`android.defaultConfig.applicationId`, else its
    /// namespace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_id: Option<String>,
    /// The debug build type's suffix to it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_id_suffix: Option<String>,
    /// Its Kotlin/JS and Wasm targets that build an app (`js`, `wasmJs`);
    /// `None` when discovery didn't say (not a Kotlin project).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executables: Option<Vec<String>>,
    /// It has a page for the browser (`src/*/resources/index.html`): with
    /// an executable JS or Wasm target, a web app. Found by bEd, not Gradle.
    #[serde(default)]
    pub web_page: bool,
    /// Why the project couldn't be described.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl GradleProject {
    pub fn has_plugin(&self, id: &str) -> bool {
        self.plugins.iter().any(|plugin| plugin == id)
    }

    /// `composeApp`, `feature:x:impl`; the root project by its folder's name.
    pub fn name(&self) -> String {
        match self.path.trim_start_matches(':') {
            "" => self
                .dir
                .file_name()
                .map_or_else(|| "root".to_owned(), |name| name.to_string_lossy().into_owned()),
            name => name.to_owned(),
        }
    }

    /// A task of this project by its full path (`:composeApp:run`).
    pub fn task_path(&self, task: &str) -> String {
        match self.path.as_str() {
            ":" => format!(":{task}"),
            path => format!("{path}:{task}"),
        }
    }

    /// Whether its Kotlin `target` (`js`, `wasmJs`) builds an app rather
    /// than a library: every browser target has a run task.
    pub fn is_executable(&self, target: &str) -> bool {
        self.executables
            .as_ref()
            .is_none_or(|executables| executables.iter().any(|name| name == target))
    }

    /// Look for its page for the browser (`web_page`).
    pub fn find_web_page(&mut self) {
        let sources = self.dir.join("src");
        self.web_page = std::fs::read_dir(sources).is_ok_and(|sets| {
            sets.filter_map(Result::ok)
                .any(|set| set.path().join("resources").join("index.html").is_file())
        });
    }

    /// The installed debug app's id.
    pub fn debug_application_id(&self) -> Option<String> {
        let id = self.application_id.as_deref()?;
        Some(format!(
            "{id}{}",
            self.application_id_suffix.as_deref().unwrap_or_default()
        ))
    }
}

#[derive(Deserialize)]
struct Report {
    projects: Vec<GradleProject>,
}

/// The projects in discovery's output: the JSON between its marker lines,
/// whatever else Gradle printed around it.
pub fn parse_discovery(output: &str) -> Result<Vec<GradleProject>, String> {
    let start = output
        .find(BEGIN)
        .ok_or("Gradle didn't list the build's projects")?
        + BEGIN.len();
    let end = output[start..]
        .find(END)
        .map(|end| start + end)
        .ok_or("Gradle's list of projects was cut short")?;
    let report: Report = serde_json::from_str(output[start..end].trim())
        .map_err(|error| format!("Gradle's list of projects couldn't be read: {error}"))?;
    Ok(report.projects)
}

/// How a target runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetKind {
    /// A desktop (Compose Desktop) app's `run`.
    Desktop,
    /// Compose Hot Reload's `hotRun…` task.
    HotReload,
    /// `install…Debug`, then the app launched on the device.
    Android { application_id: Option<String> },
    /// An Xcode project or workspace (relative to the build's root), built
    /// for and launched in the booted simulator.
    Ios { project: PathBuf },
    /// A Kotlin/Wasm or Kotlin/JS app in the browser.
    Web,
    /// A JVM program's `run` (the `application` plugin: a server, a tool).
    Jvm,
    /// Tests the editor's gutter ran: a test task, given `--tests filter`.
    Test {
        filter: String,
        /// Run after the tests: Kover's report task, for Run with Coverage.
        report: Option<String>,
    },
    /// A Cargo binary: `cargo run -p package --bin bin`.
    Cargo { package: String, bin: String },
    /// A shared target's command (`.bed/run.toml`), run by the shell in
    /// `cwd` (from the workspace's root), with `env`.
    Command {
        command: String,
        cwd: Option<String>,
        env: Vec<(String, String)>,
    },
}

impl TargetKind {
    /// Where it's listed: desktop first, servers last.
    fn order(&self) -> u8 {
        match self {
            TargetKind::Desktop => 0,
            TargetKind::HotReload => 1,
            TargetKind::Android { .. } => 2,
            TargetKind::Ios { .. } => 3,
            TargetKind::Web => 4,
            TargetKind::Jvm => 5,
            TargetKind::Test { .. } => 6,
            TargetKind::Cargo { .. } => 7,
            TargetKind::Command { .. } => 8,
        }
    }
}

/// Something the Run menu can run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTarget {
    /// Stable, to remember it by: the task's path, or `ios:` and the Xcode
    /// project's path.
    pub id: String,
    /// "composeApp · Desktop".
    pub label: String,
    pub kind: TargetKind,
    /// The Gradle task it runs, if it runs one.
    pub task: Option<String>,
    /// Why it can't run here ("needs macOS"), if it can't.
    pub unavailable: Option<String>,
}

/// The run targets in `projects`, and in the Xcode projects found beside
/// them (`xcode`, relative to the root), in the order they're listed.
pub fn run_targets(projects: &[GradleProject], xcode: &[PathBuf], on_macos: bool) -> Vec<RunTarget> {
    // Libraries can build executables too (a convention plugin may make
    // every module one); an app has a page. Without any page in the build,
    // trust the executables.
    let pages = projects.iter().any(|project| project.web_page);
    let web = |project: &GradleProject, target: &str| {
        project.is_executable(target) && (project.web_page || !pages)
    };
    let mut targets = Vec::new();
    for project in projects {
        let name = project.name();
        let hot_runs = project
            .tasks
            .iter()
            .filter(|task| task.starts_with("hotRun"))
            .count();
        // Hot reload runs a desktop app's main class: a library has the task
        // (a convention plugin applies it everywhere) but nothing to run.
        let desktop = project.has_plugin("org.jetbrains.compose")
            && project.tasks.iter().any(|task| task == "run");
        for task in &project.tasks {
            let (kind, what, unavailable) = match task.as_str() {
                "run" if desktop => (TargetKind::Desktop, "Desktop".to_owned(), None),
                "run" => (TargetKind::Jvm, "Run".to_owned(), None),
                "wasmJsBrowserDevelopmentRun" if web(project, "wasmJs") => {
                    (TargetKind::Web, "Web (Wasm)".to_owned(), None)
                }
                "jsBrowserDevelopmentRun" if web(project, "js") => {
                    (TargetKind::Web, "Web (JS)".to_owned(), None)
                }
                hot if hot.starts_with("hotRun") && desktop => {
                    // `hotRunJvm` is the usual one; name the others.
                    let what = match &hot["hotRun".len()..] {
                        _ if hot_runs == 1 => "Desktop (Hot Reload)".to_owned(),
                        "" | "Jvm" => "Desktop (Hot Reload)".to_owned(),
                        target => format!("Desktop (Hot Reload, {target})"),
                    };
                    (TargetKind::HotReload, what, None)
                }
                install if install.starts_with("install") && install.ends_with("Debug") => {
                    let application_id = project.debug_application_id();
                    let flavour = &install["install".len()..install.len() - "Debug".len()];
                    let what = match flavour {
                        "" => "Android".to_owned(),
                        flavour => format!("Android ({flavour})"),
                    };
                    let unavailable = application_id
                        .is_none()
                        .then(|| "its applicationId wasn't found".to_owned());
                    (TargetKind::Android { application_id }, what, unavailable)
                }
                _ => continue,
            };
            let path = project.task_path(task);
            targets.push(RunTarget {
                id: path.clone(),
                label: format!("{name} · {what}"),
                kind,
                task: Some(path),
                unavailable,
            });
        }
    }
    for project in xcode {
        let name = project
            .parent()
            .and_then(Path::file_name)
            .or_else(|| project.file_stem())
            .map_or_else(|| "iosApp".to_owned(), |name| name.to_string_lossy().into_owned());
        targets.push(RunTarget {
            id: format!("ios:{}", slashes(project)),
            label: format!("{name} · iOS"),
            kind: TargetKind::Ios {
                project: project.clone(),
            },
            task: None,
            unavailable: (!on_macos).then(|| "needs macOS".to_owned()),
        });
    }
    // Stable: within a kind, in the build's order.
    targets.sort_by_key(|target| target.kind.order());
    targets
}

/// A relative path with `/` between its parts, the same on every platform.
fn slashes(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The Xcode projects to run, relative to `root`: in each folder directly
/// under it (`iosApp/iosApp.xcodeproj`), a workspace if there is one (it
/// has the project's pods), else the project.
pub fn find_xcode_projects(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|folder| {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            !name.starts_with('.') && name != "build" && name != "node_modules"
        })
        .collect();
    folders.sort();
    folders
        .iter()
        .filter_map(|folder| {
            let mut bundles: Vec<PathBuf> = std::fs::read_dir(folder)
                .ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_dir()
                        && matches!(
                            path.extension().and_then(|e| e.to_str()),
                            Some("xcworkspace" | "xcodeproj")
                        )
                })
                .collect();
            // Workspaces before projects.
            bundles.sort_by_key(|path| {
                (
                    path.extension().and_then(|e| e.to_str()) != Some("xcworkspace"),
                    path.clone(),
                )
            });
            let bundle = bundles.into_iter().next()?;
            bundle.strip_prefix(root).ok().map(Path::to_path_buf)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = r#"
> Task :something
e: Android Source Set Used Without an Android Target
<<<bed-run-targets
{"version":1,"projects":[{"path":":","dir":"F:\\p","plugins":[],"tasks":[]},{"path":":androidapp","dir":"F:\\p\\androidapp","plugins":["com.android.application"],"tasks":["installDebug"],"applicationId":"com.example.app","applicationIdSuffix":".debug"},{"path":":composeApp","dir":"F:\\p\\composeApp","plugins":["org.jetbrains.kotlin.multiplatform","org.jetbrains.compose","org.jetbrains.compose.hot-reload"],"tasks":["hotRunJvm","jsBrowserDevelopmentRun","run","wasmJsBrowserDevelopmentRun"],"executables":["js","wasmJs"]},{"path":":server","dir":"F:\\p\\server","plugins":["org.jetbrains.kotlin.jvm","application"],"tasks":["run"]},{"path":":feature:x:impl","dir":"F:\\p\\feature\\x\\impl","plugins":["org.jetbrains.kotlin.multiplatform","org.jetbrains.compose","org.jetbrains.compose.hot-reload"],"tasks":["hotRunJvm","jsBrowserDevelopmentRun","wasmJsBrowserDevelopmentRun"],"executables":["js","wasmJs"]},{"path":":broken","dir":"F:\\p\\broken","error":"boom"}]}
bed-run-targets>>>
BUILD SUCCESSFUL
"#;

    #[test]
    fn discovery_output_is_read_between_its_markers() {
        let projects = parse_discovery(OUTPUT).unwrap();
        assert_eq!(projects.len(), 6);
        assert_eq!(projects[0].name(), "p");
        assert_eq!(projects[1].path, ":androidapp");
        assert_eq!(projects[1].dir, PathBuf::from("F:\\p\\androidapp"));
        assert_eq!(
            projects[1].debug_application_id().as_deref(),
            Some("com.example.app.debug")
        );
        assert_eq!(projects[4].name(), "feature:x:impl");
        assert_eq!(projects[5].error.as_deref(), Some("boom"));
        assert!(projects[5].tasks.is_empty());
    }

    #[test]
    fn discovery_output_without_its_json_says_so() {
        assert!(parse_discovery("FAILURE: Build failed").is_err());
        assert!(parse_discovery("<<<bed-run-targets\n{\"projects\":[").is_err());
        assert!(parse_discovery("<<<bed-run-targets\nnot json\nbed-run-targets>>>").is_err());
    }

    #[test]
    fn targets_come_from_tasks_and_xcode_projects() {
        let mut projects = parse_discovery(OUTPUT).unwrap();
        // composeApp is the web app: a library's run tasks aren't listed,
        // nor its hot reload without a desktop app.
        projects[2].web_page = true;
        let xcode = [PathBuf::from("iosApp").join("iosApp.xcodeproj")];
        let targets = run_targets(&projects, &xcode, false);
        let listed: Vec<(&str, &str)> = targets
            .iter()
            .map(|target| (target.id.as_str(), target.label.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                (":composeApp:run", "composeApp · Desktop"),
                (":composeApp:hotRunJvm", "composeApp · Desktop (Hot Reload)"),
                (":androidapp:installDebug", "androidapp · Android"),
                ("ios:iosApp/iosApp.xcodeproj", "iosApp · iOS"),
                (":composeApp:jsBrowserDevelopmentRun", "composeApp · Web (JS)"),
                (
                    ":composeApp:wasmJsBrowserDevelopmentRun",
                    "composeApp · Web (Wasm)"
                ),
                (":server:run", "server · Run"),
            ]
        );
        let android = &targets[2];
        assert_eq!(
            android.kind,
            TargetKind::Android {
                application_id: Some("com.example.app.debug".into())
            }
        );
        assert_eq!(android.unavailable, None);
        assert_eq!(targets[3].unavailable.as_deref(), Some("needs macOS"));
        let on_mac = run_targets(&projects, &xcode, true);
        assert_eq!(on_mac[3].unavailable, None);
        // Without a page anywhere, every executable is a web app.
        projects[2].web_page = false;
        let web = run_targets(&projects, &[], false)
            .into_iter()
            .filter(|target| target.kind == TargetKind::Web)
            .count();
        assert_eq!(web, 4);
    }

    #[test]
    fn android_apps_without_an_id_and_flavours_are_named() {
        let project = GradleProject {
            path: ":app".into(),
            plugins: vec!["com.android.application".into()],
            tasks: vec!["installFreeDebug".into(), "installPaidDebug".into()],
            ..GradleProject::default()
        };
        let targets = run_targets(&[project], &[], true);
        assert_eq!(targets[0].label, "app · Android (Free)");
        assert_eq!(targets[1].id, ":app:installPaidDebug");
        assert!(targets[0].unavailable.is_some());
    }

    #[test]
    fn the_root_projects_tasks_have_one_colon() {
        let root = GradleProject {
            path: ":".into(),
            ..GradleProject::default()
        };
        assert_eq!(root.task_path("run"), ":run");
    }

    #[test]
    fn xcode_workspaces_win_over_projects() {
        let root = std::env::temp_dir().join(format!("bedtime-gradle-xcode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in [
            "iosApp/iosApp.xcodeproj",
            "pods/App.xcodeproj",
            "pods/App.xcworkspace",
            "build/Stale.xcodeproj",
            "shared/src",
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let found = find_xcode_projects(&root);
        assert_eq!(
            found,
            [
                PathBuf::from("iosApp").join("iosApp.xcodeproj"),
                PathBuf::from("pods").join("App.xcworkspace"),
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
