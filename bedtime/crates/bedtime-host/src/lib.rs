//! The computer a workbench app runs on, as the tools it starts see it: the
//! platform, environment variables and home folder ([`Host`]), the JDK
//! ([`jdk`]) and Android SDK ([`android_sdk`]) found there, and
//! [`hide_console`] for the programs it starts.
//!
//! Everything that looks for a JDK (Gradle runs, the Kotlin language server,
//! Compose previews, the debugger) asks [`jdk`], so they all get the same one.
//! The rules take a [`Host`], so they can be tested with any computer's.
pub mod process;

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

/// The platforms a tool's location differs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }

    /// A program's file name here: `adb.exe` on Windows.
    pub fn executable(self, name: &str) -> String {
        match self {
            Platform::Windows => format!("{name}.exe"),
            _ => name.to_owned(),
        }
    }
}

/// Where tools are looked for: environment variables, the home folder and
/// the platform.
#[derive(Clone, Debug)]
pub struct Host {
    pub platform: Platform,
    pub vars: HashMap<String, String>,
    pub home: Option<PathBuf>,
}

impl Host {
    /// This computer, with this process's environment.
    pub fn current() -> Self {
        Self {
            platform: Platform::current(),
            vars: std::env::vars().collect(),
            home: std::env::home_dir(),
        }
    }

    /// This computer, with another environment (a login shell's, say): the
    /// home folder is its `HOME` (`USERPROFILE` on Windows).
    pub fn with_environment(environment: &BTreeMap<String, String>) -> Self {
        let mut host = Self {
            platform: Platform::current(),
            vars: environment.clone().into_iter().collect(),
            home: None,
        };
        host.home = host
            .var("HOME")
            .or_else(|| (host.platform == Platform::Windows).then(|| host.var("USERPROFILE")).flatten())
            .map(PathBuf::from);
        host
    }

    /// A variable, unless it's unset or empty. Names are as written; Windows
    /// spells them as it likes, so its lookups ignore case.
    pub fn var(&self, name: &str) -> Option<&str> {
        let value = match self.platform {
            Platform::Windows => self
                .vars
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value),
            _ => self.vars.get(name),
        };
        value.map(String::as_str).filter(|value| !value.is_empty())
    }
}

/// `path` in its ordinary spelling: a canonical Windows path is verbatim
/// (`\\?\C:\p`), which `cmd` can't run a batch file from.
pub fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(plain) => PathBuf::from(plain),
        None => path.to_owned(),
    }
}

/// No console window of its own for `command` on Windows: a workbench app is
/// a windowed app, so each console program it starts would flash one up.
/// Elsewhere, nothing to do.
pub fn hide_console(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The JDK to use: `JAVA_HOME` when it names one, else one an IDE bundles
/// ([`jdk_candidates`]), else the one Gradle downloaded last
/// ([`newest_gradle_jdk`]).
pub fn jdk(host: &Host) -> Option<PathBuf> {
    host.var("JAVA_HOME")
        .map(PathBuf::from)
        .filter(|home| is_jdk(home, host.platform))
        .or_else(|| found_jdk(host))
}

/// A JDK found without `JAVA_HOME`: for a program that has `JAVA_HOME` set
/// already when it names a JDK, `None` when it does (see [`jdk`]).
pub fn jdk_to_set(host: &Host) -> Option<PathBuf> {
    if host
        .var("JAVA_HOME")
        .is_some_and(|home| is_jdk(Path::new(home), host.platform))
    {
        return None;
    }
    found_jdk(host)
}

fn found_jdk(host: &Host) -> Option<PathBuf> {
    jdk_candidates(host)
        .into_iter()
        .find(|home| is_jdk(home, host.platform))
        .or_else(|| newest_gradle_jdk(host))
}

/// The places a JDK is looked for when `JAVA_HOME` isn't set, best first:
/// the IDEs' bundled runtimes. Gradle's own downloads (`~/.gradle/jdks`)
/// come after these; see [`newest_gradle_jdk`].
pub fn jdk_candidates(host: &Host) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    match host.platform {
        Platform::Windows => {
            if let Some(local) = host.var("LOCALAPPDATA") {
                let programs = Path::new(local).join("Programs");
                candidates.push(programs.join("IntelliJ IDEA").join("jbr"));
                candidates.push(programs.join("Android Studio").join("jbr"));
            }
            candidates.push(PathBuf::from(r"C:\Program Files\Android\Android Studio\jbr"));
        }
        Platform::MacOs => {
            candidates.push(PathBuf::from(
                "/Applications/Android Studio.app/Contents/jbr/Contents/Home",
            ));
            candidates.push(PathBuf::from(
                "/Applications/IntelliJ IDEA.app/Contents/jbr/Contents/Home",
            ));
        }
        Platform::Linux => {
            if let Some(home) = &host.home {
                candidates.push(home.join("android-studio").join("jbr"));
            }
            candidates.push(PathBuf::from("/opt/android-studio/jbr"));
        }
    }
    candidates
}

/// Whether `home` is a JDK: it has `bin/java`.
pub fn is_jdk(home: &Path, platform: Platform) -> bool {
    home.join("bin").join(platform.executable("java")).is_file()
}

/// The JDK the Gradle build at `root` asks for its daemon
/// (`gradle/gradle-daemon-jvm.properties`: `toolchainVersion`, and
/// `toolchainVendor` if it says), among those Gradle has provisioned in
/// `~/.gradle/jdks` and the usual candidates: what a tool running Gradle
/// itself (kotlin-lsp's import) has to use too, or the build's own classes
/// (its build logic) get compiled for another Java than its builds run on.
pub fn build_jdk(root: &Path, host: &Host) -> Option<PathBuf> {
    let text =
        std::fs::read_to_string(root.join("gradle").join("gradle-daemon-jvm.properties")).ok()?;
    let version = property(&text, "toolchainVersion")?;
    let vendor = property(&text, "toolchainVendor").map(|v| v.to_lowercase());
    let gradle = match host.var("GRADLE_USER_HOME") {
        Some(home) => PathBuf::from(home),
        None => host.home.as_ref()?.join(".gradle"),
    };
    let mut homes: Vec<PathBuf> = std::fs::read_dir(gradle.join("jdks"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter_map(|folder| {
            if is_jdk(&folder, host.platform) {
                return Some(folder);
            }
            std::fs::read_dir(&folder)
                .ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .find(|inner| is_jdk(inner, host.platform))
        })
        .collect();
    homes.extend(jdk_candidates(host).into_iter().filter(|home| is_jdk(home, host.platform)));
    let fits = |home: &Path, with_vendor: bool| {
        let release = std::fs::read_to_string(home.join("release")).unwrap_or_default();
        let java = property(&release, "JAVA_VERSION").unwrap_or_default();
        let java = java.trim_matches('"');
        let major = java.strip_prefix("1.").unwrap_or(java).split('.').next().unwrap_or("");
        major == version
            && (!with_vendor
                || vendor.as_deref().is_none_or(|vendor| {
                    let implementor = property(&release, "IMPLEMENTOR")
                        .unwrap_or_default()
                        .to_lowercase();
                    vendor
                        .split(['_', ' '])
                        .next()
                        .is_some_and(|word| implementor.contains(word))
                }))
    };
    homes
        .iter()
        .find(|home| fits(home, true))
        .or_else(|| homes.iter().find(|home| fits(home, false)))
        .cloned()
}

/// The JDK Gradle downloaded last, under `~/.gradle/jdks` (or
/// `GRADLE_USER_HOME`).
pub fn newest_gradle_jdk(host: &Host) -> Option<PathBuf> {
    let gradle = match host.var("GRADLE_USER_HOME") {
        Some(home) => PathBuf::from(home),
        None => host.home.as_ref()?.join(".gradle"),
    };
    let entries = std::fs::read_dir(gradle.join("jdks")).ok()?;
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter_map(|folder| {
            // Some archives unpack one folder deeper.
            let home = if is_jdk(&folder, host.platform) {
                folder.clone()
            } else {
                std::fs::read_dir(&folder)
                    .ok()?
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .find(|inner| is_jdk(inner, host.platform))?
            };
            let modified = std::fs::metadata(&folder).and_then(|m| m.modified()).ok()?;
            Some((modified, home))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, home)| home)
}

/// `key`'s value in a `.properties` file's text, unescaped (`C\:\\sdk` is
/// `C:\sdk`).
pub fn property(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some(split) = line.find(['=', ':']) else {
            continue;
        };
        if line[..split].trim() != key {
            continue;
        }
        let mut value = String::new();
        let mut characters = line[split + 1..].trim().chars();
        while let Some(character) = characters.next() {
            match character {
                '\\' => match characters.next() {
                    Some('t') => value.push('\t'),
                    Some('n') => value.push('\n'),
                    Some(other) => value.push(other),
                    None => {}
                },
                other => value.push(other),
            }
        }
        return Some(value);
    }
    None
}

/// Where the Android SDK is looked for, in order: `sdk.dir` in a build's
/// `local.properties` (`local_properties`, its text), `ANDROID_HOME`,
/// `ANDROID_SDK_ROOT`, then where Android Studio installs it.
pub fn android_sdk_candidates(host: &Host, local_properties: Option<&str>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = local_properties.and_then(|text| property(text, "sdk.dir")) {
        candidates.push(PathBuf::from(dir));
    }
    for name in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(dir) = host.var(name) {
            candidates.push(PathBuf::from(dir));
        }
    }
    match host.platform {
        Platform::Windows => {
            if let Some(local) = host.var("LOCALAPPDATA") {
                candidates.push(Path::new(local).join("Android").join("Sdk"));
            }
        }
        Platform::MacOs => {
            if let Some(home) = &host.home {
                candidates.push(home.join("Library").join("Android").join("sdk"));
            }
        }
        Platform::Linux => {
            if let Some(home) = &host.home {
                candidates.push(home.join("Android").join("Sdk"));
            }
        }
    }
    candidates
}

/// `adb` in an SDK; or the program `BEDTIME_ADB` names, for scripts and
/// tests (tests/automation's fake adb) to stand in for it.
pub fn adb(sdk: &Path, platform: Platform) -> PathBuf {
    if let Some(program) = std::env::var_os("BEDTIME_ADB").filter(|program| !program.is_empty()) {
        return PathBuf::from(program);
    }
    sdk.join("platform-tools").join(platform.executable("adb"))
}

/// `emulator` in an SDK.
pub fn emulator(sdk: &Path, platform: Platform) -> PathBuf {
    sdk.join("emulator").join(platform.executable("emulator"))
}

/// The Android SDK: the first candidate that has `adb` (`exists` says
/// whether a file is there). A build at `root` may name its own in
/// `local.properties`.
pub fn android_sdk(
    root: Option<&Path>,
    host: &Host,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let local = root.and_then(|root| std::fs::read_to_string(root.join("local.properties")).ok());
    android_sdk_candidates(host, local.as_deref())
        .into_iter()
        .find(|sdk| exists(&adb(sdk, host.platform)))
}

/// The computer's memory, in bytes.
pub fn physical_memory() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        // SAFETY: status is sized and owned here.
        (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullTotalPhys)
    }
    #[cfg(unix)]
    {
        // SAFETY: sysconf only reads.
        let (pages, size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
        (pages > 0 && size > 0).then(|| pages as u64 * size as u64)
    }
    #[cfg(not(any(windows, unix)))]
    None
}

/// The heap a JVM language server (kotlin-lsp, IntelliJ's analysis) gets, in
/// MiB: a quarter of the memory, from 2 to 8 GiB. Its own 2 GiB starves on a
/// large Gradle build: every answer then waits on the collector.
pub fn language_server_heap(memory: Option<u64>) -> u64 {
    let quarter = memory.map_or(2048, |bytes| bytes / 4 / (1024 * 1024));
    quarter.clamp(2048, 8192)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_language_servers_heap_is_a_quarter_of_memory_within_bounds() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(language_server_heap(Some(64 * gib)), 8192);
        assert_eq!(language_server_heap(Some(16 * gib)), 4096);
        assert_eq!(language_server_heap(Some(4 * gib)), 2048);
        assert_eq!(language_server_heap(None), 2048);
    }

    use super::*;

    fn host(platform: Platform, vars: &[(&str, &str)], home: &str) -> Host {
        Host {
            platform,
            vars: vars
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            home: Some(PathBuf::from(home)),
        }
    }

    #[test]
    fn verbatim_paths_are_made_plain() {
        assert_eq!(plain_path(Path::new(r"\\?\C:\p\app")), PathBuf::from(r"C:\p\app"));
        assert_eq!(
            plain_path(Path::new(r"\\?\UNC\server\share\p")),
            PathBuf::from(r"\\server\share\p")
        );
        assert_eq!(plain_path(Path::new("/home/me/p")), PathBuf::from("/home/me/p"));
    }

    #[test]
    fn another_environment_brings_its_home() {
        let environment: BTreeMap<String, String> = [
            ("HOME".to_owned(), "/home/me".to_owned()),
            ("JAVA_HOME".to_owned(), String::new()),
        ]
        .into();
        let host = Host::with_environment(&environment);
        assert_eq!(host.home, Some(PathBuf::from("/home/me")));
        assert_eq!(host.var("JAVA_HOME"), None);
    }

    #[test]
    fn properties_are_unescaped() {
        let text = "## comment\n#sdk.dir=nope\nsdk.dir=C\\:\\\\Users\\\\Me\\\\Sdk\nother = x\n";
        assert_eq!(property(text, "sdk.dir").as_deref(), Some(r"C:\Users\Me\Sdk"));
        assert_eq!(property(text, "other").as_deref(), Some("x"));
        assert_eq!(property(text, "missing"), None);
        assert_eq!(
            property("sdk.dir=/Users/me/Library/Android/sdk", "sdk.dir").as_deref(),
            Some("/Users/me/Library/Android/sdk")
        );
    }

    #[test]
    fn the_sdk_is_local_properties_then_the_environment_then_the_usual_place() {
        let windows = host(
            Platform::Windows,
            &[
                ("ANDROID_SDK_ROOT", r"D:\sdk-root"),
                ("LocalAppData", r"C:\Users\Me\AppData\Local"),
            ],
            r"C:\Users\Me",
        );
        assert_eq!(
            android_sdk_candidates(&windows, Some(r"sdk.dir=C\:\\Elsewhere")),
            [
                PathBuf::from(r"C:\Elsewhere"),
                PathBuf::from(r"D:\sdk-root"),
                Path::new(r"C:\Users\Me\AppData\Local").join("Android").join("Sdk"),
            ]
        );
        let mac = host(Platform::MacOs, &[("ANDROID_HOME", "")], "/Users/me");
        assert_eq!(
            android_sdk_candidates(&mac, None),
            [Path::new("/Users/me").join("Library").join("Android").join("sdk")]
        );
        let linux = host(Platform::Linux, &[("ANDROID_HOME", "/opt/sdk")], "/home/me");
        assert_eq!(
            android_sdk_candidates(&linux, Some("ndk.dir=/x")),
            [
                PathBuf::from("/opt/sdk"),
                Path::new("/home/me").join("Android").join("Sdk"),
            ]
        );
    }

    #[test]
    fn the_sdk_is_the_first_with_adb() {
        // local.properties names a folder from another computer.
        let root = std::env::temp_dir().join(format!("bedtime-host-sdk-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("local.properties"), "sdk.dir=/gone\n").unwrap();
        let linux = host(Platform::Linux, &[("ANDROID_HOME", "/opt/sdk")], "/home/me");
        let found = android_sdk(Some(&root), &linux, |path| {
            path == adb(Path::new("/opt/sdk"), Platform::Linux)
        });
        assert_eq!(found, Some(PathBuf::from("/opt/sdk")));
        assert_eq!(android_sdk(Some(&root), &linux, |_| false), None);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            adb(Path::new("C:/sdk"), Platform::Windows),
            Path::new("C:/sdk").join("platform-tools").join("adb.exe")
        );
        assert_eq!(
            emulator(Path::new("/sdk"), Platform::MacOs),
            Path::new("/sdk").join("emulator").join("emulator")
        );
    }

    #[test]
    fn java_is_looked_for_in_the_ides() {
        let windows = host(
            Platform::Windows,
            &[("LOCALAPPDATA", r"C:\Users\Me\AppData\Local")],
            r"C:\Users\Me",
        );
        let candidates = jdk_candidates(&windows);
        assert_eq!(
            candidates[0],
            Path::new(r"C:\Users\Me\AppData\Local")
                .join("Programs")
                .join("IntelliJ IDEA")
                .join("jbr")
        );
        assert_eq!(
            candidates[2],
            PathBuf::from(r"C:\Program Files\Android\Android Studio\jbr")
        );
        let mac = host(Platform::MacOs, &[], "/Users/me");
        assert_eq!(
            jdk_candidates(&mac)[0],
            PathBuf::from("/Applications/Android Studio.app/Contents/jbr/Contents/Home")
        );
    }

    #[test]
    fn a_build_gets_the_jdk_its_daemon_asks_for() {
        let root = std::env::temp_dir().join(format!("bedtime-host-build-jdk-{}", std::process::id()));
        let platform = Platform::current();
        let gradle_home = root.join("gradle-home");
        let jdk = |name: &str, version: &str, vendor: &str| {
            let home = gradle_home.join("jdks").join(name);
            std::fs::create_dir_all(home.join("bin")).unwrap();
            std::fs::write(home.join("bin").join(platform.executable("java")), "").unwrap();
            std::fs::write(
                home.join("release"),
                format!("IMPLEMENTOR=\"{vendor}\"
JAVA_VERSION=\"{version}\"
"),
            )
            .unwrap();
            home
        };
        let jbr = jdk("jetbrains-25", "25.0.2", "JetBrains s.r.o.");
        let temurin = jdk("temurin-22", "22.0.1", "Eclipse Adoptium");
        let azul = jdk("azul-22", "22.0.2", "Azul Systems, Inc.");
        std::fs::create_dir_all(root.join("build").join("gradle")).unwrap();
        let properties = root.join("build").join("gradle").join("gradle-daemon-jvm.properties");
        let host = Host {
            platform,
            vars: [("GRADLE_USER_HOME".to_owned(), gradle_home.to_string_lossy().into_owned())].into(),
            home: None,
        };
        std::fs::write(&properties, "toolchainVendor=AZUL
toolchainVersion=22
").unwrap();
        assert_eq!(build_jdk(&root.join("build"), &host), Some(azul));
        // Any vendor's 22 when the one asked for isn't there.
        std::fs::write(&properties, "toolchainVendor=BELLSOFT
toolchainVersion=22
").unwrap();
        let found = build_jdk(&root.join("build"), &host).unwrap();
        assert!(found.ends_with("temurin-22") || found.ends_with("azul-22"));
        std::fs::write(&properties, "toolchainVersion=25
").unwrap();
        assert_eq!(build_jdk(&root.join("build"), &host), Some(jbr));
        // Nothing asked: nothing chosen here.
        assert_eq!(build_jdk(&root, &host), None);
        let _ = temurin;
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn java_home_wins_and_gradles_downloads_come_last() {
        let jdk_folder =
            std::env::temp_dir().join(format!("bedtime-host-jdk-{}", std::process::id()));
        let platform = Platform::current();
        std::fs::create_dir_all(jdk_folder.join("bin")).unwrap();
        std::fs::write(jdk_folder.join("bin").join(platform.executable("java")), "").unwrap();
        let set = Host {
            platform,
            vars: [("JAVA_HOME".to_owned(), jdk_folder.to_string_lossy().into_owned())].into(),
            home: None,
        };
        assert_eq!(jdk(&set), Some(jdk_folder.clone()));
        assert_eq!(jdk_to_set(&set), None);
        // Gradle's downloads, when nothing else is there.
        let gradle_home = jdk_folder.join("gradle-home");
        let temurin = gradle_home.join("jdks").join("temurin-21");
        std::fs::create_dir_all(temurin.join("bin")).unwrap();
        std::fs::write(temurin.join("bin").join(platform.executable("java")), "").unwrap();
        let unset = Host {
            platform,
            vars: [(
                "GRADLE_USER_HOME".to_owned(),
                gradle_home.to_string_lossy().into_owned(),
            )]
            .into(),
            home: None,
        };
        let found = jdk(&unset);
        assert_eq!(found, jdk_to_set(&unset));
        // An IDE's runtime on this computer would win; else Gradle's.
        assert!(found.is_some());
        if !jdk_candidates(&unset)
            .iter()
            .any(|home| is_jdk(home, platform))
        {
            assert_eq!(found, Some(temurin));
        }
        std::fs::remove_dir_all(&jdk_folder).unwrap();
    }
}
