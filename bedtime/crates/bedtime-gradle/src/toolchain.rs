//! Finding the tools a run needs: the Gradle wrapper, a JDK for it when
//! `JAVA_HOME` isn't set, and the Android SDK's `adb` and `emulator`.
//!
//! The computer's side (its environment, JDK and SDK) is `bedtime_host`'s,
//! shared with the language server and previews; what's here is Gradle's.
use std::path::{Path, PathBuf};

pub use bedtime_host::{
    Host, Platform, adb, android_sdk_candidates, emulator, plain_path, property,
};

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
/// The JDK to give Gradle as `JAVA_HOME`: `None` when it's set already (to
/// a JDK) or none is found.
pub fn java_home(host: &Host) -> Option<PathBuf> {
    bedtime_host::jdk_to_set(host)
}

/// The Android SDK for the build at `root`: the first candidate that has
/// `adb` (`exists` says whether a file is there).
pub fn android_sdk(root: &Path, host: &Host, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    bedtime_host::android_sdk(Some(root), host, exists)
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
