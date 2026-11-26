//! The Gradle side of previews: which module a file is in, building it and
//! learning its JVM classpath (`bed-preview.gradle`, run as an init script so
//! the project isn't changed), and compiling the preview host.
use bedtime_code::lsp::environment;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const INIT_SCRIPT: &str = include_str!("../host/bed-preview.gradle");
const HOST_SOURCE: &str = include_str!("../host/BedPreviewHost.java");

/// A Gradle module: the build's root (with `settings.gradle`), the module's
/// folder, and its Gradle path (`:feature:profile:impl`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Module {
    pub root: PathBuf,
    pub folder: PathBuf,
    pub path: String,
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
        Some(Self { root, folder, path })
    }

    pub fn name(&self) -> &str {
        if self.path.is_empty() {
            ":"
        } else {
            &self.path
        }
    }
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

/// The preview host, compiled once per version of its source: the folder
/// its class is in.
pub fn host(toolchain: &Toolchain) -> Result<PathBuf, String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    HOST_SOURCE.hash(&mut hasher);
    let folder = cache().join(format!("host-{:016x}", hasher.finish()));
    if folder.join("BedPreviewHost.class").is_file() {
        return Ok(folder);
    }
    let source = folder.join("src");
    std::fs::create_dir_all(&source).map_err(|e| e.to_string())?;
    let file = source.join("BedPreviewHost.java");
    std::fs::write(&file, HOST_SOURCE).map_err(|e| e.to_string())?;
    let output = quiet(Command::new(toolchain.tool("javac")))
        .args(["--release", "17", "-d"])
        .arg(&folder)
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
}

/// Build `module`'s JVM target and learn its classpath. Slow (a Gradle
/// build): call it from a worker. The error is the build's own, as the
/// compiler put it where it can be found.
pub fn build(module: &Module, toolchain: &Toolchain) -> Result<Classpath, String> {
    let cache = cache();
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let script = cache.join("bed-preview.gradle");
    if std::fs::read_to_string(&script).ok().as_deref() != Some(INIT_SCRIPT) {
        std::fs::write(&script, INIT_SCRIPT).map_err(|e| e.to_string())?;
    }
    let out = cache.join(format!(
        "classpath-{}.txt",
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
    let task = format!("{}:bedPreviewClasspath", module.path);
    let output = quiet(Command::new(&program))
        .current_dir(&module.root)
        .envs(&toolchain.environment)
        .arg("--init-script")
        .arg(&script)
        .args(["--no-configuration-cache", "--console=plain", "-q", &task])
        .arg(format!("-PbedPreviewOut={}", out.display()))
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
        format!(
            "{} has no JVM target to preview with (jvm() in its kotlin block)",
            module.name()
        )
    })?;
    let entries = listing
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('['))
        .map(PathBuf::from)
        .collect();
    Ok(Classpath { entries })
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
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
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
        std::fs::remove_dir_all(&root).unwrap();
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
