//! The commands a run and discovery are: a program, its arguments and
//! environment, and for runs of more than one step a script for it to run.
use crate::{
    project::{RunTarget, TargetKind},
    toolchain::{self, Platform},
};
use std::path::{Path, PathBuf};

/// A program to run in the build's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// Set for it, over the inherited environment.
    pub env: Vec<(String, String)>,
    /// A script to write before running (`program` runs it): its path and
    /// text.
    pub script: Option<(PathBuf, String)>,
}

/// What a run needs that isn't the target: where things are.
#[derive(Clone, Debug)]
pub struct Context {
    pub root: PathBuf,
    pub platform: Platform,
    /// `JAVA_HOME` for Gradle, when the environment has none.
    pub java_home: Option<PathBuf>,
    /// The Android SDK, for Android targets.
    pub android_sdk: Option<PathBuf>,
    /// The device an Android target runs on (`ANDROID_SERIAL`).
    pub device: Option<String>,
    /// Where scripts and builds of bEd's own go.
    pub cache: PathBuf,
}

impl Context {
    fn env(&self) -> Vec<(String, String)> {
        let mut env = Vec::new();
        if let Some(home) = &self.java_home {
            env.push(("JAVA_HOME".to_owned(), text(home)));
        }
        if let Some(device) = &self.device {
            env.push(("ANDROID_SERIAL".to_owned(), device.clone()));
        }
        env
    }

    fn gradle(&self) -> String {
        text(&toolchain::gradle_wrapper(&self.root, self.platform))
    }

    /// A script of bEd's for `target`, named after it so each target keeps
    /// its own.
    fn script_path(&self, target: &RunTarget) -> PathBuf {
        let name: String = target
            .id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let extension = match self.platform {
            Platform::Windows => "bat",
            _ => "sh",
        };
        self.cache
            .join(format!("run-{}.{extension}", name.trim_matches('-')))
    }

    /// Run `script` with the platform's shell.
    fn shell(&self, path: PathBuf, script: String) -> Launch {
        let (program, args) = match self.platform {
            Platform::Windows => (
                std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned()),
                vec!["/d".to_owned(), "/c".to_owned(), text(&path)],
            ),
            _ => ("/bin/sh".to_owned(), vec![text(&path)]),
        };
        Launch {
            program,
            args,
            env: self.env(),
            script: Some((path, script)),
        }
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// How to run `target`.
pub fn launch(target: &RunTarget, context: &Context) -> Result<Launch, String> {
    if let Some(reason) = &target.unavailable {
        return Err(format!("{} can't run: {reason}", target.label));
    }
    match &target.kind {
        TargetKind::Android { application_id } => {
            let task = target.task.as_deref().ok_or("It has no Gradle task")?;
            let id = application_id
                .as_deref()
                .ok_or("Its applicationId wasn't found")?;
            let sdk = context
                .android_sdk
                .as_deref()
                .ok_or("The Android SDK wasn't found: set ANDROID_HOME, or sdk.dir in local.properties")?;
            let adb = toolchain::adb(sdk, context.platform);
            let script = android_script(context.platform, &context.gradle(), task, &text(&adb), id);
            Ok(context.shell(context.script_path(target), script))
        }
        TargetKind::Ios { project } => {
            if context.platform != Platform::MacOs {
                return Err("iOS apps build on macOS".into());
            }
            let derived = context.cache.join("ios");
            let script = ios_script(&context.root, project, &derived);
            Ok(context.shell(context.script_path(target), script))
        }
        TargetKind::Test { filter, report } => {
            let task = target.task.as_deref().ok_or("It has no Gradle task")?;
            // --rerun: run them even when the test task is up to date, as
            // IntelliJ does (Gradle would otherwise skip them).
            let mut args = vec![task.to_owned(), "--rerun".to_owned()];
            // Every test: no filter. A bare `*` reached Java's launcher on
            // Windows (through gradlew.bat), which expands it to the
            // folder's files: `--tests .bed .claude …`, and Gradle looked
            // for a task named `.claude`.
            if filter != "*" {
                args.extend(["--tests".to_owned(), filter.clone()]);
            }
            if let Some(report) = report {
                // Its report written again even when Gradle thinks it's current.
                args.extend([report.clone(), "--rerun".to_owned()]);
            }
            Ok(Launch {
                program: context.gradle(),
                args,
                env: context.env(),
                script: None,
            })
        }
        TargetKind::Cargo { package, bin } => Ok(Launch {
            program: "cargo".to_owned(),
            args: ["run", "-p", package, "--bin", bin].map(str::to_owned).to_vec(),
            env: context.env(),
            script: None,
        }),
        TargetKind::Command { command, env, .. } => {
            let script = crate::workspace_targets::command_script(context.platform == Platform::Windows, command);
            let mut launch = context.shell(context.script_path(target), script);
            launch.env.extend(env.iter().cloned());
            Ok(launch)
        }
        _ => {
            let task = target.task.as_deref().ok_or("It has no Gradle task")?;
            Ok(Launch {
                program: context.gradle(),
                args: vec![task.to_owned()],
                env: context.env(),
                script: None,
            })
        }
    }
}

/// Quote for `sh`: in single quotes, each of its own closed, escaped and
/// reopened.
pub fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Quote for a batch file: in double quotes (a path can't hold one), with
/// `%` doubled so it isn't read as a variable.
pub fn bat_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('%', "%%"))
}

/// Install the debug build with Gradle, then start its launcher activity.
pub fn android_script(
    platform: Platform,
    gradle: &str,
    task: &str,
    adb: &str,
    application_id: &str,
) -> String {
    let launch = "shell monkey -p";
    let category = "-c android.intent.category.LAUNCHER 1";
    match platform {
        Platform::Windows => format!(
            "@echo off\r\n\
             rem Written by bEd: install {application_id}, then launch it.\r\n\
             call {gradle} {task} || exit /b 1\r\n\
             echo Launching {application_id}\r\n\
             {adb} {launch} {id} {category} >nul || exit /b 1\r\n",
            gradle = bat_quote(gradle),
            task = bat_quote(task),
            adb = bat_quote(adb),
            id = bat_quote(application_id),
        ),
        _ => format!(
            "#!/bin/sh\n\
             # Written by bEd: install {application_id}, then launch it.\n\
             set -e\n\
             {gradle} {task}\n\
             echo 'Launching {application_id}'\n\
             {adb} {launch} {id} {category} >/dev/null\n",
            gradle = sh_quote(gradle),
            task = sh_quote(task),
            adb = sh_quote(adb),
            id = sh_quote(application_id),
        ),
    }
}

/// Build the Xcode project (`project`, relative to `root`) for the booted
/// simulator, install the app there and launch it with its output here.
/// The scheme is the project's name, as Kotlin Multiplatform's template
/// has it.
pub fn ios_script(root: &Path, project: &Path, derived_data: &Path) -> String {
    let scheme = project
        .file_stem()
        .map_or_else(|| "iosApp".to_owned(), |stem| stem.to_string_lossy().into_owned());
    let kind = match project.extension().and_then(|e| e.to_str()) {
        Some("xcworkspace") => "-workspace",
        _ => "-project",
    };
    let products = derived_data
        .join("Build")
        .join("Products")
        .join("Debug-iphonesimulator");
    format!(
        "#!/bin/sh\n\
         # Written by bEd: build {project} for the booted simulator, then launch it.\n\
         set -e\n\
         cd {root}\n\
         DEVICE=$(xcrun simctl list devices booted | grep -Eo '[0-9A-F]{{8}}(-[0-9A-F]{{4}}){{3}}-[0-9A-F]{{12}}' | head -n 1)\n\
         if [ -z \"$DEVICE\" ]; then\n\
         \x20 echo 'No iOS simulator is booted. Start one (open -a Simulator), then run again.'\n\
         \x20 exit 1\n\
         fi\n\
         xcodebuild {kind} {project} -scheme {scheme} -configuration Debug -destination \"id=$DEVICE\" -derivedDataPath {derived} build\n\
         APP=$(find {products} -maxdepth 1 -name '*.app' | head -n 1)\n\
         BUNDLE=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' \"$APP/Info.plist\")\n\
         xcrun simctl install \"$DEVICE\" \"$APP\"\n\
         xcrun simctl launch --console-pty \"$DEVICE\" \"$BUNDLE\"\n",
        root = sh_quote(&text(root)),
        project = sh_quote(&text(project)),
        scheme = sh_quote(&scheme),
        derived = sh_quote(&text(derived_data)),
        products = sh_quote(&text(&products)),
    )
}

/// The arguments that make Gradle list the build's run targets with the
/// init script at `init_script` (see `run-targets.init.gradle`). Every
/// project is configured (no configuration on demand), and the
/// configuration cache is left alone: the task reads the whole model.
pub fn discovery_args(init_script: &Path) -> Vec<String> {
    vec![
        "-q".into(),
        "--console=plain".into(),
        "--no-configuration-cache".into(),
        "--no-configure-on-demand".into(),
        "--init-script".into(),
        text(init_script),
        "bedRunTargets".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(platform: Platform) -> Context {
        Context {
            root: PathBuf::from("/p"),
            platform,
            java_home: Some(PathBuf::from("/jdk")),
            android_sdk: Some(PathBuf::from("/sdk")),
            device: Some("emulator-5554".into()),
            cache: PathBuf::from("/cache"),
        }
    }

    fn target(id: &str, kind: TargetKind) -> RunTarget {
        RunTarget {
            id: id.into(),
            label: "x".into(),
            task: (!id.starts_with("ios:")).then(|| id.to_owned()),
            kind,
            unavailable: None,
        }
    }

    #[test]
    fn every_test_is_no_filter_not_a_star_for_the_launcher_to_expand() {
        let kind = |filter: &str| TargetKind::Test { filter: filter.into(), report: None };
        let all = launch(&target(":design:jvmTest", kind("*")), &context(Platform::Windows)).unwrap();
        assert_eq!(all.args, [":design:jvmTest", "--rerun"]);
        let package = launch(&target(":design:jvmTest", kind("com.example.*")), &context(Platform::Windows)).unwrap();
        assert_eq!(package.args, [":design:jvmTest", "--rerun", "--tests", "com.example.*"]);
    }

    #[test]
    fn a_gradle_task_runs_the_wrapper_directly() {
        let desktop = target(":composeApp:run", TargetKind::Desktop);
        let launch = launch(&desktop, &context(Platform::Windows)).unwrap();
        assert_eq!(launch.program, text(&Path::new("/p").join("gradlew.bat")));
        assert_eq!(launch.args, [":composeApp:run"]);
        assert!(launch.script.is_none());
        assert!(launch.env.contains(&("JAVA_HOME".into(), "/jdk".into())));
        let linux = super::launch(&desktop, &context(Platform::Linux)).unwrap();
        assert_eq!(linux.program, text(&Path::new("/p").join("gradlew")));
    }

    #[test]
    fn an_android_app_is_installed_then_launched_by_a_script() {
        let android = target(
            ":androidApp:installDebug",
            TargetKind::Android {
                application_id: Some("com.example.app".into()),
            },
        );
        let launch = launch(&android, &context(Platform::Linux)).unwrap();
        assert_eq!(launch.program, "/bin/sh");
        let (path, script) = launch.script.unwrap();
        assert_eq!(launch.args, [text(&path)]);
        assert_eq!(path, Path::new("/cache").join("run-androidApp-installDebug.sh"));
        let gradle = sh_quote(&text(&Path::new("/p").join("gradlew")));
        assert!(script.contains(&format!("{gradle} ':androidApp:installDebug'\n")));
        let adb = sh_quote(&text(&Path::new("/sdk").join("platform-tools").join("adb")));
        assert!(script.contains(&format!(
            "{adb} shell monkey -p 'com.example.app' -c android.intent.category.LAUNCHER 1"
        )));
        assert!(launch.env.contains(&("ANDROID_SERIAL".into(), "emulator-5554".into())));
    }

    #[test]
    fn the_windows_android_script_stops_when_gradle_fails() {
        let script = android_script(
            Platform::Windows,
            r"C:\My Projects\app\gradlew.bat",
            ":app:installDebug",
            r"C:\100%\adb.exe",
            "com.example",
        );
        assert!(script.contains(
            "call \"C:\\My Projects\\app\\gradlew.bat\" \":app:installDebug\" || exit /b 1\r\n"
        ));
        assert!(script.contains("\"C:\\100%%\\adb.exe\" shell monkey -p \"com.example\""));
    }

    #[test]
    fn android_needs_an_sdk_and_an_id() {
        let mut context = context(Platform::Windows);
        context.android_sdk = None;
        let android = target(
            ":a:installDebug",
            TargetKind::Android {
                application_id: Some("x".into()),
            },
        );
        assert!(launch(&android, &context).unwrap_err().contains("Android SDK"));
        let unavailable = RunTarget {
            unavailable: Some("needs macOS".into()),
            ..target("ios:iosApp/iosApp.xcodeproj", TargetKind::Ios {
                project: "iosApp/iosApp.xcodeproj".into(),
            })
        };
        assert!(launch(&unavailable, &context).unwrap_err().contains("needs macOS"));
    }

    #[test]
    fn ios_builds_for_the_booted_simulator() {
        let ios = target(
            "ios:iosApp/iosApp.xcodeproj",
            TargetKind::Ios {
                project: PathBuf::from("iosApp/iosApp.xcodeproj"),
            },
        );
        let launch = launch(&ios, &context(Platform::MacOs)).unwrap();
        let (path, script) = launch.script.unwrap();
        assert_eq!(path, Path::new("/cache").join("run-ios-iosApp-iosApp-xcodeproj.sh"));
        assert!(script.contains("-project 'iosApp/iosApp.xcodeproj' -scheme 'iosApp'"));
        assert!(script.contains("simctl list devices booted"));
        assert!(script.contains("xcrun simctl launch --console-pty \"$DEVICE\" \"$BUNDLE\""));
        assert!(super::launch(&ios, &context(Platform::Linux)).is_err());
        let workspace = ios_script(Path::new("/p"), Path::new("iosApp/App.xcworkspace"), Path::new("/d"));
        assert!(workspace.contains("-workspace 'iosApp/App.xcworkspace' -scheme 'App'"));
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(bat_quote("50%"), "\"50%%\"");
    }

    #[test]
    fn discovery_runs_the_init_scripts_task() {
        let args = discovery_args(Path::new("/cache/run-targets.init.gradle"));
        assert_eq!(args.last().unwrap(), "bedRunTargets");
        let at = args.iter().position(|arg| arg == "--init-script").unwrap();
        assert_eq!(args[at + 1], text(Path::new("/cache/run-targets.init.gradle")));
        assert!(args.contains(&"--no-configure-on-demand".to_owned()));
    }
}
