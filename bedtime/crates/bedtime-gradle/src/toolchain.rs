//! Finding the tools a run needs: the Gradle wrapper, a JDK for it when
//! `JAVA_HOME` isn't set, and the Android SDK's `adb` and `emulator`.
//!
//! What's looked at (the environment, the home folder, the platform) is a
//! [`Host`], so the rules can be tested with any of them.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// The platforms a run differs on.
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
    /// This computer, as it is now.
    pub fn current() -> Self {
        Self {
            platform: Platform::current(),
            vars: std::env::vars().collect(),
            home: std::env::home_dir(),
        }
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

/// Whether `root` is a Gradle build: it has a settings script.
pub fn is_gradle_build(root: &Path) -> bool {
    ["settings.gradle.kts", "settings.gradle"]
        .iter()
        .any(|name| root.join(name).is_file())
}

/// The build's wrapper script: `gradlew.bat` on Windows, `gradlew`
/// elsewhere.
pub fn gradle_wrapper(root: &Path, platform: Platform) -> PathBuf {
    match platform {
        Platform::Windows => root.join("gradlew.bat"),
        _ => root.join("gradlew"),
    }
}

/// The places a JDK is looked for when `JAVA_HOME` isn't set, best first:
/// the IDEs' bundled runtimes. Gradle's own downloads (`~/.gradle/jdks`)
/// come after these; see [`newest_gradle_jdk`].
pub fn java_home_candidates(host: &Host) -> Vec<PathBuf> {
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
pub fn is_java_home(home: &Path, platform: Platform) -> bool {
    home.join("bin").join(platform.executable("java")).is_file()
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
            let home = if is_java_home(&folder, host.platform) {
                folder.clone()
            } else {
                std::fs::read_dir(&folder)
                    .ok()?
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .find(|inner| is_java_home(inner, host.platform))?
            };
            let modified = std::fs::metadata(&folder).and_then(|m| m.modified()).ok()?;
            Some((modified, home))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, home)| home)
}

/// The JDK to give Gradle as `JAVA_HOME`: `None` when it's set already (to
/// a JDK) or none is found.
pub fn java_home(host: &Host) -> Option<PathBuf> {
    if host
        .var("JAVA_HOME")
        .is_some_and(|home| is_java_home(Path::new(home), host.platform))
    {
        return None;
    }
    java_home_candidates(host)
        .into_iter()
        .find(|home| is_java_home(home, host.platform))
        .or_else(|| newest_gradle_jdk(host))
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

/// Where the Android SDK is looked for, in order: `sdk.dir` in the build's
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

/// `adb` in an SDK.
pub fn adb(sdk: &Path, platform: Platform) -> PathBuf {
    sdk.join("platform-tools").join(platform.executable("adb"))
}

/// `emulator` in an SDK.
pub fn emulator(sdk: &Path, platform: Platform) -> PathBuf {
    sdk.join("emulator").join(platform.executable("emulator"))
}

/// The Android SDK for the build at `root`: the first candidate that has
/// `adb` (`exists` says whether a file is there).
pub fn android_sdk(root: &Path, host: &Host, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let local = std::fs::read_to_string(root.join("local.properties")).ok();
    android_sdk_candidates(host, local.as_deref())
        .into_iter()
        .find(|sdk| exists(&adb(sdk, host.platform)))
}

/// The devices `adb devices` lists as ready (state `device`), by serial;
/// offline and unauthorized ones are left out.
pub fn online_devices(output: &str) -> Vec<String> {
    output
        .lines()
        .skip_while(|line| !line.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let serial = fields.next()?;
            (fields.next() == Some("device")).then(|| serial.to_owned())
        })
        .collect()
}

/// The virtual devices `emulator -list-avds` lists (it may print warnings
/// first, as `INFO |` lines).
pub fn avds(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.contains(' ') && !line.contains('|'))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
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
        let root = std::env::temp_dir().join(format!("bedtime-gradle-sdk-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("local.properties"), "sdk.dir=/gone\n").unwrap();
        let linux = host(Platform::Linux, &[("ANDROID_HOME", "/opt/sdk")], "/home/me");
        let found = android_sdk(&root, &linux, |path| {
            path == adb(Path::new("/opt/sdk"), Platform::Linux)
        });
        assert_eq!(found, Some(PathBuf::from("/opt/sdk")));
        assert_eq!(android_sdk(&root, &linux, |_| false), None);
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
        let candidates = java_home_candidates(&windows);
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
            java_home_candidates(&mac)[0],
            PathBuf::from("/Applications/Android Studio.app/Contents/jbr/Contents/Home")
        );
    }

    #[test]
    fn a_set_java_home_is_left_alone() {
        let jdk = std::env::temp_dir().join(format!("bedtime-gradle-jdk-{}", std::process::id()));
        let platform = Platform::current();
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin").join(platform.executable("java")), "").unwrap();
        let set = Host {
            platform,
            vars: [("JAVA_HOME".to_owned(), jdk.to_string_lossy().into_owned())].into(),
            home: None,
        };
        assert_eq!(java_home(&set), None);
        // Gradle's downloads, when nothing else is there.
        let gradle_home = jdk.join("gradle-home");
        std::fs::create_dir_all(gradle_home.join("jdks").join("temurin-21").join("bin")).unwrap();
        std::fs::write(
            gradle_home
                .join("jdks")
                .join("temurin-21")
                .join("bin")
                .join(platform.executable("java")),
            "",
        )
        .unwrap();
        let unset = Host {
            platform,
            vars: [(
                "GRADLE_USER_HOME".to_owned(),
                gradle_home.to_string_lossy().into_owned(),
            )]
            .into(),
            home: None,
        };
        let found = java_home(&unset);
        // An IDE's runtime on this computer would win; else Gradle's.
        assert!(found.is_some());
        if !java_home_candidates(&unset)
            .iter()
            .any(|home| is_java_home(home, platform))
        {
            assert_eq!(found, Some(gradle_home.join("jdks").join("temurin-21")));
        }
        std::fs::remove_dir_all(&jdk).unwrap();
    }

    #[test]
    fn online_devices_are_those_ready() {
        let output = "* daemon started successfully\nList of devices attached\nemulator-5554\tdevice\nR58M\tunauthorized\n0123\toffline\nusb-1          device product:x model:y\n\n";
        assert_eq!(online_devices(output), ["emulator-5554", "usb-1"]);
        assert!(online_devices("List of devices attached\n\n").is_empty());
        assert!(online_devices("").is_empty());
    }

    #[test]
    fn avds_skip_the_emulators_chatter() {
        let output = "INFO    | Storing crashdata in: C:\\x\nPixel_8_API_35\nMedium_Phone\n";
        assert_eq!(avds(output), ["Pixel_8_API_35", "Medium_Phone"]);
    }

    #[test]
    fn gradle_builds_have_a_settings_script() {
        let root = std::env::temp_dir().join(format!("bedtime-gradle-root-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(!is_gradle_build(&root));
        std::fs::write(root.join("settings.gradle.kts"), "").unwrap();
        assert!(is_gradle_build(&root));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            gradle_wrapper(Path::new("/p"), Platform::Linux),
            Path::new("/p").join("gradlew")
        );
        assert_eq!(
            gradle_wrapper(Path::new("C:/p"), Platform::Windows),
            Path::new("C:/p").join("gradlew.bat")
        );
    }
}
