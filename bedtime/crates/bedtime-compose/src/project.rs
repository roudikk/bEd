//! The Gradle side of previews: which module a file is in, building it and
//! learning its JVM classpath (`bed-preview.gradle`, run as an init script so
//! the project isn't changed), and compiling the preview host. An Android
//! module (or a file in `androidMain`) is built with
//! `bed-preview-android.gradle` instead and rendered by layoutlib, through
//! Paparazzi (`BedAndroidPreviewHost.java`).
use bedtime_code::lsp::environment;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const INIT_SCRIPT: &str = include_str!("../host/bed-preview.gradle");
const HOST_SOURCE: &str = include_str!("../host/BedPreviewHost.java");
const ANDROID_INIT_SCRIPT: &str = include_str!("../host/bed-preview-android.gradle");
const ANDROID_HOST_SOURCE: &str = include_str!("../host/BedAndroidPreviewHost.java");

/// A Gradle module: the build's root (with `settings.gradle`), the module's
/// folder, and its Gradle path (`:feature:profile:impl`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Module {
    pub root: PathBuf,
    pub folder: PathBuf,
    pub path: String,
    /// Previewed as Android: an Android app or library with no JVM target,
    /// or the file is Android-only code (`androidMain`).
    pub android: bool,
}

impl Module {
    /// The module `file` is in: the nearest folder above it with a build
    /// script, in the nearest build above that.
    pub fn of(file: &Path) -> Option<Self> {
        let folder = file
            .ancestors()
            .skip(1)
            .find(|folder| {
                ["build.gradle.kts", "build.gradle"]
                    .iter()
                    .any(|f| folder.join(f).is_file())
            })?
            .to_owned();
        let root = folder
            .ancestors()
            .find(|folder| {
                ["settings.gradle.kts", "settings.gradle"]
                    .iter()
                    .any(|f| folder.join(f).is_file())
            })?
            .to_owned();
        let relative = folder.strip_prefix(&root).ok()?;
        let path = relative
            .components()
            .map(|c| format!(":{}", c.as_os_str().to_string_lossy()))
            .collect::<String>();
        // src/<set>/…: Android-only sets.
        let set = file
            .strip_prefix(&folder)
            .ok()
            .and_then(|inside| inside.components().nth(1))
            .map(|set| set.as_os_str().to_string_lossy().into_owned());
        let in_android_sources = set
            .as_deref()
            .is_some_and(|set| set == "androidMain" || set == "main" || set == "debug");
        let script = ["build.gradle.kts", "build.gradle"]
            .iter()
            .find_map(|name| std::fs::read_to_string(folder.join(name)).ok())
            .unwrap_or_default();
        // A Kotlin Multiplatform module's androidMain is Android's whatever
        // applies the plugin (a build's own convention plugins often do, so
        // the script never names it).
        let android = set.as_deref() == Some("androidMain")
            || ((in_android_sources || !has_jvm_target(&script)) && is_android(&script));
        Some(Self {
            root,
            folder,
            path,
            android,
        })
    }

    pub fn name(&self) -> &str {
        if self.path.is_empty() {
            ":"
        } else {
            &self.path
        }
    }
}

/// Whether a build script applies Android's application or library plugin.
fn is_android(script: &str) -> bool {
    [
        "com.android.application",
        "com.android.library",
        "android.application",
        "android.library",
        "androidApplication",
        "androidLibrary",
    ]
    .iter()
    .any(|plugin| script.contains(plugin))
}

/// Whether a build script has a JVM target (Kotlin Multiplatform's `jvm()`,
/// or Kotlin/JVM).
fn has_jvm_target(script: &str) -> bool {
    [
        "jvm(",
        "jvm {",
        "kotlin(\"jvm\")",
        "org.jetbrains.kotlin.jvm",
        "kotlin.jvm)",
    ]
    .iter()
    .any(|marker| script.contains(marker))
}

/// Where previews keep what they make: `<cache>/compose-preview`.
pub fn cache() -> PathBuf {
    environment::cache_directory().join("compose-preview")
}

/// The JDK previews run with, and the environment Gradle gets.
pub struct Toolchain {
    pub java_home: PathBuf,
    pub environment: BTreeMap<String, String>,
}

impl Toolchain {
    pub fn find() -> Result<Self, String> {
        let shell = environment::shell_environment();
        let java_home = environment::java_home(shell)
            .ok_or("No JDK found: set JAVA_HOME, or install IntelliJ IDEA or Android Studio")?;
        let mut environment = BTreeMap::new();
        environment.insert(
            "JAVA_HOME".to_owned(),
            java_home.to_string_lossy().into_owned(),
        );
        if let Some(sdk) = bedtime_code::lsp::environment::android_sdk(shell) {
            environment.insert(
                "ANDROID_HOME".to_owned(),
                sdk.to_string_lossy().into_owned(),
            );
        }
        Ok(Self {
            java_home,
            environment,
        })
    }

    pub fn tool(&self, name: &str) -> PathBuf {
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        self.java_home.join("bin").join(file)
    }
}

/// The preview host for `classpath`, compiled once per version of its
/// source (and for Android, of Paparazzi): the folder its class is in.
pub fn host(toolchain: &Toolchain, classpath: &Classpath) -> Result<PathBuf, String> {
    use std::hash::{Hash, Hasher};
    let android = classpath.android.is_some();
    let (name, text) = if android {
        ("BedAndroidPreviewHost", ANDROID_HOST_SOURCE)
    } else {
        ("BedPreviewHost", HOST_SOURCE)
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    // The Android host compiles against Paparazzi: the versions it's built
    // with are part of what it is.
    let against: Vec<&PathBuf> = if android {
        classpath.entries.iter().collect()
    } else {
        Vec::new()
    };
    for file in against.iter().filter_map(|entry| entry.file_name()) {
        let file = file.to_string_lossy();
        if ["paparazzi", "layoutlib", "kotlin-stdlib"]
            .iter()
            .any(|library| file.starts_with(library))
        {
            file.hash(&mut hasher);
        }
    }
    let folder = cache().join(format!("host-{:016x}", hasher.finish()));
    if folder.join(format!("{name}.class")).is_file() {
        return Ok(folder);
    }
    let source = folder.join("src");
    std::fs::create_dir_all(&source).map_err(|e| e.to_string())?;
    let file = source.join(format!("{name}.java"));
    std::fs::write(&file, text).map_err(|e| e.to_string())?;
    let mut javac = quiet(Command::new(toolchain.tool("javac")));
    javac
        .args(["--release", "17", "-nowarn", "-d"])
        .arg(&folder);
    if android {
        // An argument file: the classpath is longer than a command line.
        let arguments = source.join("javac-arguments.txt");
        std::fs::write(&arguments, format!("-cp\n{}\n", argument(&join(&against))))
            .map_err(|e| e.to_string())?;
        javac.arg(format!("@{}", arguments.display()));
    }
    let output = javac
        .arg(&file)
        .output()
        .map_err(|e| format!("Couldn't run javac: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "The preview host didn't compile:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(folder)
}

/// A module's preview classpath, after building it.
#[derive(Clone, Debug, PartialEq)]
pub struct Classpath {
    pub entries: Vec<PathBuf>,
    /// For an Android module, the listing its build wrote (the Android host
    /// reads its resources and layoutlib's from it).
    pub android: Option<PathBuf>,
}

/// Paths as one classpath.
pub fn join(entries: &[&PathBuf]) -> String {
    let separator = if cfg!(windows) { ";" } else { ":" };
    entries
        .iter()
        .map(|entry| entry.to_string_lossy())
        .collect::<Vec<_>>()
        .join(separator)
}

/// One argument in a Java argument file: quoted, backslashes doubled.
pub fn argument(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Build `module`'s JVM target and learn its classpath. Slow (a Gradle
/// build): call it from a worker. The error is the build's own, as the
/// compiler put it where it can be found.
pub fn build(module: &Module, toolchain: &Toolchain) -> Result<Classpath, String> {
    let cache = cache();
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let (script_name, script_text, task_name) = if module.android {
        (
            "bed-preview-android.gradle",
            ANDROID_INIT_SCRIPT,
            "bedPreviewAndroid",
        )
    } else {
        ("bed-preview.gradle", INIT_SCRIPT, "bedPreviewClasspath")
    };
    let script = cache.join(script_name);
    if std::fs::read_to_string(&script).ok().as_deref() != Some(script_text) {
        std::fs::write(&script, script_text).map_err(|e| e.to_string())?;
    }
    let out = cache.join(format!(
        "{}-{}.txt",
        if module.android {
            "android"
        } else {
            "classpath"
        },
        module.name().replace([':', '/', '\\'], "_")
    ));
    let _ = std::fs::remove_file(&out);
    let wrapper = module.root.join(if cfg!(windows) {
        "gradlew.bat"
    } else {
        "gradlew"
    });
    let program = if wrapper.is_file() {
        wrapper
    } else {
        PathBuf::from("gradle")
    };
    let task = format!("{}:{task_name}", module.path);
    let output = quiet(Command::new(&program))
        .current_dir(&module.root)
        .envs(&toolchain.environment)
        .arg("--init-script")
        .arg(&script)
        .args(["--no-configuration-cache", "--console=plain", "-q", &task])
        .arg(format!("-PbedPreviewOut={}", out.display()))
        // layoutlib's runtime and resources, unpacked once (about 240 MB).
        .arg(format!(
            "-PbedPreviewCache={}",
            cache.join("layoutlib").display()
        ))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run Gradle ({}): {e}", program.display()))?;
    if !output.status.success() {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return Err(build_error(&text, &task));
    }
    let listing = std::fs::read_to_string(&out).map_err(|_| {
        if module.android {
            format!(
                "{} isn't an Android app or library bEd can preview",
                module.name()
            )
        } else {
            format!(
                "{} has no JVM target to preview with (jvm() in its kotlin block)",
                module.name()
            )
        }
    })?;
    Ok(Classpath {
        entries: classpath_entries(&listing),
        android: module.android.then_some(out),
    })
}

/// The classpath in a listing: its [project] and [libraries] sections.
fn classpath_entries(listing: &str) -> Vec<PathBuf> {
    let mut section = "";
    let mut entries = Vec::new();
    for line in listing.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
        } else if !line.is_empty() && matches!(section, "project" | "libraries") {
            entries.push(PathBuf::from(line));
        }
    }
    entries
}

/// What went wrong in a build, short: the compiler's errors if there are
/// any, else Gradle's explanation.
fn build_error(output: &str, task: &str) -> String {
    let errors: Vec<&str> = output
        .lines()
        .filter(|line| line.starts_with("e: "))
        .take(20)
        .collect();
    if !errors.is_empty() {
        return errors.join("\n");
    }
    if output.contains(&format!("'{}' not found", task.trim_start_matches(':')))
        || output.contains("Task 'bedPreviewClasspath' not found")
        || output.contains("Task 'bedPreviewAndroid' not found")
        || output.contains("not found in project")
    {
        return "This module has no JVM target to preview with (jvm() in its kotlin block)".into();
    }
    let lines: Vec<&str> = output
        .lines()
        .skip_while(|line| !line.contains("What went wrong"))
        .filter(|line| !line.trim().is_empty() && !line.starts_with("* Try"))
        .take(12)
        .collect();
    if lines.is_empty() {
        output
            .lines()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        lines.join("\n")
    }
}

/// No console window for it on Windows.
pub fn quiet(mut command: Command) -> Command {
    environment::hide_console(&mut command);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_module_is_its_nearest_build_script_in_its_build() {
        let root = std::env::temp_dir().join(format!("bed-compose-{}", std::process::id()));
        let module = root.join("feature/profile/impl");
        let source = module.join("src/commonMain/kotlin/a");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "").unwrap();
        std::fs::write(module.join("build.gradle.kts"), "").unwrap();
        let found = Module::of(&source.join("B.kt")).unwrap();
        assert_eq!(found.root, root);
        assert_eq!(found.folder, module);
        assert_eq!(found.path, ":feature:profile:impl");
        assert!(!found.android);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn android_modules_and_android_sources_preview_as_android() {
        let root = std::env::temp_dir().join(format!("bed-compose-android-{}", std::process::id()));
        let app = root.join("app");
        let shared = root.join("shared");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "").unwrap();
        std::fs::write(
            app.join("build.gradle.kts"),
            "plugins { alias(libs.plugins.android.application) }",
        )
        .unwrap();
        std::fs::write(
            shared.join("build.gradle.kts"),
            "plugins { id(\"com.android.library\") }\nkotlin { androidTarget(); jvm() }",
        )
        .unwrap();
        let android = |file: PathBuf| Module::of(&file).unwrap().android;
        assert!(android(app.join("src/main/java/a/B.kt")));
        assert!(android(shared.join("src/androidMain/kotlin/a/B.kt")));
        assert!(!android(shared.join("src/commonMain/kotlin/a/B.kt")));
        assert!(!android(shared.join("src/jvmMain/kotlin/a/B.kt")));
        // A convention plugin applies Android's KMP library plugin: the
        // script doesn't say, its androidMain does.
        let feature = root.join("feature");
        std::fs::create_dir_all(&feature).unwrap();
        std::fs::write(feature.join("build.gradle.kts"), "plugins { id(\"omorfia.feature\") }").unwrap();
        assert!(android(feature.join("src/androidMain/kotlin/a/B.kt")));
        assert!(!android(feature.join("src/commonMain/kotlin/a/B.kt")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_listings_classpath_is_its_project_and_libraries() {
        let listing =
            "[android]\nnamespace=a\n[project]\n/p\n[libraries]\n/l.jar\n[res-local]\n/res\n";
        assert_eq!(
            classpath_entries(listing),
            [PathBuf::from("/p"), PathBuf::from("/l.jar")]
        );
    }

    #[test]
    fn build_errors_are_the_compilers() {
        let output = "> Task :a:compileKotlinJvm FAILED\ne: file:///a/B.kt:3:5 Unresolved reference 'x'.\n\nFAILURE: Build failed\n* What went wrong:\nExecution failed";
        assert_eq!(
            build_error(output, ":a:bedPreviewClasspath"),
            "e: file:///a/B.kt:3:5 Unresolved reference 'x'."
        );
    }
}
