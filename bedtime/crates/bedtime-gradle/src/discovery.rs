//! Asking Gradle what the build can run, in the background: bEd's init
//! script (written to its cache, never to the project) adds a task that
//! prints each project's plugins and run tasks, and the rest is read here.
use crate::{launch, project, project::GradleProject, toolchain};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, UNIX_EPOCH},
};

/// The init script, as written to the cache.
pub const INIT_SCRIPT: &str = include_str!("run-targets.init.gradle");

/// Discovery gives up after this long (a first run downloads the build's
/// plugins, which can take minutes).
const TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Write the init script into `cache`, returning its path. Rewritten only
/// when it differs, so a running discovery never reads half a file.
pub fn write_init_script(cache: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(cache).map_err(|error| format!("{}: {error}", cache.display()))?;
    let path = cache.join("run-targets.init.gradle");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(INIT_SCRIPT) {
        std::fs::write(&path, INIT_SCRIPT).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(path)
}

/// A command that runs without a console window of its own (bEd is a
/// windowed app: on Windows each console program would open one).
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    bedtime_host::hide_console(&mut command);
    command.stdin(Stdio::null());
    command
}

/// Run Gradle's discovery for the build at `root` and read its projects.
/// `wait` waits up to a while for Gradle, saying whether to stop it (a
/// task's `Cancellation::wait`). `java_home` is given to Gradle when the
/// environment has none.
pub fn discover(
    root: &Path,
    init_script: &Path,
    java_home: Option<&Path>,
    wait: impl Fn(Duration) -> bool,
) -> Result<Vec<GradleProject>, String> {
    let platform = toolchain::Platform::current();
    let gradle = toolchain::gradle_wrapper(root, platform);
    if !gradle.is_file() {
        return Err(format!(
            "There's no Gradle wrapper ({}) in the build",
            gradle.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let mut command = quiet_command(&gradle);
    command
        .args(launch::discovery_args(init_script))
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(home) = java_home {
        command.env("JAVA_HOME", home);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Gradle couldn't start: {error}"))?;
    // Read both pipes as they fill, or a chatty build blocks on one.
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut text);
            }
            String::from_utf8_lossy(&text).into_owned()
        })
    };
    let stdout = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let stderr = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => return Err(format!("Gradle: {error}")),
        }
        let cancelled = wait(Duration::from_millis(200));
        if cancelled || started.elapsed() > TIMEOUT {
            // The wrapper script alone would leave Gradle's client running
            // the build (on Windows, a child outlives its parent), its
            // daemon busy for minutes. The client ends too; the daemon
            // cancels the build and stays.
            bedtime_host::process::end_descendants(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancelled {
                "Cancelled".into()
            } else {
                "Gradle took too long to list the build's targets".into()
            });
        }
    };
    let output = stdout.join().unwrap_or_default();
    let errors = stderr.join().unwrap_or_default();
    match project::parse_discovery(&output) {
        Ok(mut projects) => {
            for project in &mut projects {
                project.find_web_page();
            }
            Ok(projects)
        }
        Err(error) if status.success() => Err(error),
        Err(_) => Err(failure(&errors)),
    }
}

/// What a failed Gradle run said: the lines after "What went wrong", else
/// its last lines.
fn failure(errors: &str) -> String {
    let lines: Vec<&str> = errors.lines().map(str::trim_end).collect();
    let wrong = lines
        .iter()
        .position(|line| line.contains("What went wrong"))
        .map(|at| {
            lines[at + 1..]
                .iter()
                .take_while(|line| !line.starts_with("* Try"))
                .filter(|line| !line.trim().is_empty())
                .take(6)
                .copied()
                .collect::<Vec<_>>()
        });
    let shown = wrong.unwrap_or_else(|| {
        let mut last: Vec<&str> = lines
            .iter()
            .rev()
            .filter(|line| !line.trim().is_empty())
            .take(6)
            .copied()
            .collect();
        last.reverse();
        last
    });
    if shown.is_empty() {
        "Gradle failed to list the build's targets".into()
    } else {
        format!("Gradle failed: {}", shown.join("\n"))
    }
}

/// The files whose changes can change what the build runs: its settings,
/// build scripts and version catalog, and each project's build script.
pub fn build_files(root: &Path, projects: &[GradleProject]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = [
        "settings.gradle.kts",
        "settings.gradle",
        "build.gradle.kts",
        "build.gradle",
        "gradle.properties",
        "local.properties",
    ]
    .iter()
    .map(|name| root.join(name))
    .collect();
    files.push(root.join("gradle").join("libs.versions.toml"));
    for project in projects {
        for name in ["build.gradle.kts", "build.gradle"] {
            let file = project.dir.join(name);
            if !files.contains(&file) {
                files.push(file);
            }
        }
    }
    files
}

/// A number that changes when any of `files` does (appears, goes, or is
/// written).
pub fn fingerprint(files: &[PathBuf]) -> u64 {
    files.iter().fold(0xcbf29ce484222325, |hash, file| {
        let stamp = std::fs::metadata(file)
            .ok()
            .map(|meta| {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_nanos() as u64);
                modified ^ meta.len().rotate_left(32)
            })
            .unwrap_or(u64::MAX);
        let bytes = file.as_os_str().as_encoded_bytes().iter().copied();
        bytes
            .chain(stamp.to_le_bytes())
            .fold(hash, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_what_went_wrong() {
        let errors = "\nFAILURE: Build failed with an exception.\n\n* What went wrong:\nPlugin [id: 'x'] was not found\n\n* Try:\n> Run with --stacktrace\n";
        assert_eq!(failure(errors), "Gradle failed: Plugin [id: 'x'] was not found");
        assert_eq!(failure("one\ntwo\n"), "Gradle failed: one\ntwo");
        assert_eq!(failure(""), "Gradle failed to list the build's targets");
    }

    #[test]
    fn the_fingerprint_follows_build_files() {
        let root = std::env::temp_dir().join(format!("bedtime-gradle-files-{}", std::process::id()));
        std::fs::create_dir_all(root.join("app")).unwrap();
        let projects = [GradleProject {
            path: ":app".into(),
            dir: root.join("app"),
            ..GradleProject::default()
        }];
        let files = build_files(&root, &projects);
        assert!(files.contains(&root.join("app").join("build.gradle.kts")));
        let before = fingerprint(&files);
        assert_eq!(before, fingerprint(&files));
        std::fs::write(root.join("app").join("build.gradle.kts"), "plugins {}").unwrap();
        let after = fingerprint(&files);
        assert_ne!(before, after);
        std::fs::write(root.join("app").join("build.gradle.kts"), "plugins { x }").unwrap();
        assert_ne!(after, fingerprint(&files));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Discovery of a real build, named by `BED_GRADLE_PROJECT`:
    /// `cargo test -p bedtime-gradle -- --ignored --nocapture`.
    #[test]
    #[ignore = "runs Gradle on the build BED_GRADLE_PROJECT names"]
    fn a_real_build_lists_its_targets() {
        let root = PathBuf::from(std::env::var("BED_GRADLE_PROJECT").expect("BED_GRADLE_PROJECT"));
        let cache = std::env::temp_dir().join(format!("bedtime-gradle-real-{}", std::process::id()));
        let init = write_init_script(&cache).unwrap();
        let host = toolchain::Host::current();
        let started = Instant::now();
        let projects = discover(&root, &init, toolchain::java_home(&host).as_deref(), |pause| {
            std::thread::sleep(pause);
            false
        })
            .unwrap();
        let xcode = project::find_xcode_projects(&root);
        let targets = project::run_targets(&projects, &xcode, cfg!(target_os = "macos"));
        println!("{} projects in {:.1?}", projects.len(), started.elapsed());
        for target in &targets {
            let note = target.unavailable.as_deref().map(|why| format!("  [{why}]"));
            println!("{:<45} {}{}", target.label, target.id, note.unwrap_or_default());
        }
        let sdk = toolchain::android_sdk(&root, &host, Path::is_file);
        println!("Android SDK: {sdk:?}; JAVA_HOME to set: {:?}", toolchain::java_home(&host));
        std::fs::remove_dir_all(&cache).unwrap();
        assert!(!targets.is_empty());
    }

    #[test]
    fn the_init_script_is_written_once() {
        let cache = std::env::temp_dir().join(format!("bedtime-gradle-cache-{}", std::process::id()));
        let path = write_init_script(&cache).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), INIT_SCRIPT);
        assert_eq!(write_init_script(&cache).unwrap(), path);
        std::fs::remove_dir_all(&cache).unwrap();
    }
}
