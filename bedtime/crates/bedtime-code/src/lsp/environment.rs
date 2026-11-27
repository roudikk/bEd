//! The environment language servers run in: the user's login shell's, read
//! once (an app started from the Dock or Finder doesn't have the PATH a
//! terminal has, so it couldn't find Homebrew's or Cargo's programs), and
//! finding programs on its PATH.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The login shell's environment, read the first time it's asked for (it
/// can take a moment: call it from a worker). Without a shell that answers
/// within a few seconds, this process's own.
pub fn shell_environment() -> &'static BTreeMap<String, String> {
    static ENVIRONMENT: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    ENVIRONMENT
        .get_or_init(|| read_shell_environment().unwrap_or_else(|| std::env::vars().collect()))
}

#[cfg(any(unix, test))]
const MARKER: &str = "__BEDTIME_ENVIRONMENT__";

#[cfg(unix)]
fn read_shell_environment() -> Option<BTreeMap<String, String>> {
    use std::process::{Command, Stdio};
    use std::time::Duration;
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())?;
    // Interactive and login, so both rc files run; the marker skips anything
    // they print.
    let mut child = Command::new(&shell)
        .args([
            "-l",
            "-i",
            "-c",
            &format!("printf '{MARKER}'; /usr/bin/env -0"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::io::Read::read_to_end(&mut output, &mut bytes);
        let _ = sender.send(bytes);
    });
    let bytes = receiver.recv_timeout(Duration::from_secs(5));
    let _ = child.kill();
    let _ = child.wait();
    parse(&String::from_utf8_lossy(&bytes.ok()?))
}

#[cfg(not(unix))]
fn read_shell_environment() -> Option<BTreeMap<String, String>> {
    None
}

/// `env -0`'s output after the marker.
#[cfg(any(unix, test))]
fn parse(output: &str) -> Option<BTreeMap<String, String>> {
    let (_, variables) = output.split_once(MARKER)?;
    let environment: BTreeMap<String, String> = variables
        .split('\0')
        .filter_map(|line| line.split_once('='))
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    environment.contains_key("PATH").then_some(environment)
}

/// Where `program` is: itself if it's a path, else the first match on
/// `environment`'s PATH. Cargo's bin folder is tried last (rustup installs
/// rust-analyzer there).
pub fn find_program(program: &str, environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    let program = expand_home(program, environment);
    if program.components().count() > 1 {
        return candidates(&program).find(|candidate| executable(candidate));
    }
    let path = variable(environment, "PATH").cloned().unwrap_or_default();
    let cargo = home(environment).map(|home| Path::new(home).join(".cargo/bin"));
    std::env::split_paths(&path)
        .chain(cargo)
        .flat_map(|folder| candidates(&folder.join(&program)).collect::<Vec<_>>())
        .find(|candidate| executable(candidate))
}

/// Where a language server's `program` is: on the PATH as `find_program`
/// finds it, else where its standalone archive is usually unpacked. A
/// kotlin-lsp archive's launcher script is passed over for the program it
/// starts (`bin/intellij-server`), which the script says to use instead.
pub fn find_server(program: &str, environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    let found = find_program(program, environment);
    if program != "kotlin-lsp" {
        return found;
    }
    let server = |archive: &Path| {
        candidates(&archive.join("bin/intellij-server")).find(|candidate| executable(candidate))
    };
    if let Some(found) = &found {
        return found
            .parent()
            .and_then(server)
            .or_else(|| Some(found.clone()));
    }
    let home = home(environment).map(PathBuf::from);
    let local = variable(environment, "LOCALAPPDATA").map(PathBuf::from);
    let mut usual: Vec<PathBuf> = Vec::new();
    if let Some(home) = &home {
        usual.extend([
            home.join("kotlin-lsp"),
            home.join(".kotlin-lsp"),
            home.join(".local/share/kotlin-lsp"),
            home.join("Tools/kotlin-lsp"),
        ]);
    }
    if let Some(local) = &local {
        usual.push(local.join("Programs/kotlin-lsp"));
    }
    usual.push(cache_directory().join("servers/kotlin-lsp/install"));
    usual.push(PathBuf::from("/opt/kotlin-lsp"));
    // A `Tools` folder at a drive's root (`D:\Tools\kotlin-lsp`).
    if cfg!(windows) {
        usual.extend(('C'..='Z').map(|drive| PathBuf::from(format!("{drive}:\\Tools\\kotlin-lsp"))));
    }
    usual.iter().find_map(|archive| server(archive))
}

/// The Android SDK the login shell's environment leads to (see
/// [`bedtime_host::android_sdk`]).
pub fn android_sdk(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    bedtime_host::android_sdk(None, &bedtime_host::Host::with_environment(environment), Path::is_file)
}

/// The JDK the login shell's environment leads to: the same one Gradle runs
/// get (see [`bedtime_host::jdk`]).
pub fn java_home(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    bedtime_host::jdk(&bedtime_host::Host::with_environment(environment))
}

/// Where bEd keeps what it can make again: the platform's cache folder
/// (`%LOCALAPPDATA%\bed`, `~/Library/Caches/bed`, `~/.cache/bed`).
pub fn cache_directory() -> PathBuf {
    super::transport::cache_directory()
}

/// Windows names variables case-insensitively (`Path`, not `PATH`).
fn variable<'a>(environment: &'a BTreeMap<String, String>, name: &str) -> Option<&'a String> {
    environment.get(name).or_else(|| {
        cfg!(windows)
            .then(|| {
                environment
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value)
            })
            .flatten()
    })
}

fn home(environment: &BTreeMap<String, String>) -> Option<&String> {
    variable(environment, "HOME").or_else(|| {
        cfg!(windows)
            .then(|| variable(environment, "USERPROFILE"))
            .flatten()
    })
}

/// `path` itself, then (on Windows, without an extension) `path.exe` etc.
fn candidates(path: &Path) -> impl Iterator<Item = PathBuf> {
    let mut found = vec![path.to_owned()];
    if cfg!(windows) && path.extension().is_none() {
        for extension in ["exe", "cmd", "bat", "com"] {
            found.push(path.with_extension(extension));
        }
    }
    found.into_iter()
}

fn expand_home(program: &str, environment: &BTreeMap<String, String>) -> PathBuf {
    match (program.strip_prefix("~/"), home(environment)) {
        (Some(rest), Some(home)) => Path::new(home).join(rest),
        _ => PathBuf::from(program),
    }
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub use bedtime_host::hide_console;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_skips_what_rc_files_print() {
        let output = format!("Welcome!\n{MARKER}PATH=/bin:/usr/bin\0HOME=/Users/me\0EMPTY=\0");
        let environment = parse(&output).unwrap();
        assert_eq!(environment["PATH"], "/bin:/usr/bin");
        assert_eq!(environment["EMPTY"], "");
        assert!(parse("no marker").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn programs_are_found_on_the_path_or_as_paths() {
        let environment: BTreeMap<String, String> =
            [("PATH".to_owned(), "/nowhere:/bin".to_owned())].into();
        assert_eq!(
            find_program("sh", &environment),
            Some(PathBuf::from("/bin/sh"))
        );
        assert_eq!(
            find_program("/bin/sh", &environment),
            Some(PathBuf::from("/bin/sh"))
        );
        assert!(find_program("not-a-program-anywhere", &environment).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_programs_are_found_without_their_extension() {
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let folder = Path::new(&system).join("System32");
        let environment: BTreeMap<String, String> = [(
            "Path".to_owned(),
            format!(r"C:\nowhere;{}", folder.display()),
        )]
        .into();
        let found = find_program("cmd", &environment).unwrap();
        assert_eq!(
            found.to_string_lossy().to_lowercase(),
            folder.join("cmd.exe").to_string_lossy().to_lowercase()
        );
        assert!(find_program("not-a-program-anywhere", &environment).is_none());
    }
}
