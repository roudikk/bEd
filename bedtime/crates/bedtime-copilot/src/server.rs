//! Finding GitHub's Copilot language server, starting it, and installing
//! it. It's an npm package, `@github/copilot-language-server`, run by
//! Node; bEd doesn't bundle it. It's looked for, in order:
//!
//! 1. the Server path setting (a file, or the package's folder);
//! 2. `copilot-language-server` on the PATH;
//! 3. npm's global packages (`npm install -g`);
//! 4. bEd's own servers folder, where Install puts it
//!    (`<cache>/bed/servers/copilot`, `%LOCALAPPDATA%` on Windows).
//!
//! Install runs npm in a terminal panel, so its progress shows and nothing
//! is fetched without being asked for.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

/// The npm package.
pub const PACKAGE: &str = "@github/copilot-language-server";

/// The program's name on the PATH.
const PROGRAM: &str = "copilot-language-server";

/// Where to look: the environment, given rather than read, so tests can
/// say where.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// The Server path setting, if it's set.
    pub setting: Option<PathBuf>,
    /// `PATH`.
    pub path: Option<OsString>,
    /// npm's global prefix's `node_modules` (`%APPDATA%\npm\node_modules`).
    pub npm_global: Option<PathBuf>,
    /// bEd's own install (`<cache>/bed/servers/copilot`).
    pub own: PathBuf,
}

impl Places {
    /// This computer's, with `setting` from the settings.
    pub fn here(setting: &str) -> Self {
        let setting = setting.trim();
        Self {
            setting: (!setting.is_empty()).then(|| PathBuf::from(setting)),
            path: std::env::var_os("PATH"),
            npm_global: npm_global(),
            own: install_folder(),
        }
    }
}

/// Where it was found, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    /// What to run: a script (`.js`, run by Node; `.py`, by Python), a
    /// batch file, or a program.
    pub program: PathBuf,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Setting,
    Path,
    NpmGlobal,
    Own,
}

impl Source {
    pub fn describe(self) -> &'static str {
        match self {
            Source::Setting => "from the Server path setting",
            Source::Path => "on the PATH",
            Source::NpmGlobal => "installed globally with npm",
            Source::Own => "installed by bEd",
        }
    }
}

/// The server, looked for in order (see the module's notes).
pub fn locate(places: &Places) -> Option<Located> {
    let found = |program, source| Located { program, source };
    if let Some(setting) = &places.setting
        && let Some(program) = runnable(setting)
    {
        return Some(found(program, Source::Setting));
    }
    if let Some(program) = on_path(places.path.as_deref()) {
        return Some(found(program, Source::Path));
    }
    if let Some(program) = places
        .npm_global
        .as_ref()
        .and_then(|modules| package_entry(&modules.join(PACKAGE)))
    {
        return Some(found(program, Source::NpmGlobal));
    }
    package_entry(&places.own.join("node_modules").join(PACKAGE))
        .map(|program| found(program, Source::Own))
}

/// What to run for `path`: the file itself, or a package folder's entry.
fn runnable(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_owned());
    }
    package_entry(path)
}

/// The package's server script, in its folder.
fn package_entry(folder: &Path) -> Option<PathBuf> {
    ["dist/language-server.js", "dist/main.js"]
        .iter()
        .map(|entry| folder.join(entry))
        .find(|entry| entry.is_file())
}

fn on_path(path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["copilot-language-server.exe", "copilot-language-server.cmd"]
    } else {
        &[PROGRAM]
    };
    std::env::split_paths(path?)
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        .find(|candidate| candidate.is_file())
}

/// npm's global `node_modules`: `%APPDATA%\npm\node_modules` on Windows,
/// `$NPM_CONFIG_PREFIX/lib/node_modules` or `/usr/local/lib/node_modules`
/// elsewhere.
fn npm_global() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|data| PathBuf::from(data).join("npm/node_modules"));
    }
    let prefix = std::env::var_os("NPM_CONFIG_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/local"));
    Some(prefix.join("lib/node_modules"))
}

/// Where Install puts the server: `<cache>/bed/servers/copilot`, beside the
/// other language servers bEd keeps.
pub fn install_folder() -> PathBuf {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        std::env::home_dir().map(|home| home.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("bed")
        .join("servers")
        .join("copilot")
}

/// Node: on the PATH, or where its installer puts it.
pub fn node(path: Option<&std::ffi::OsStr>) -> PathBuf {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    path.and_then(|path| {
        std::env::split_paths(path)
            .map(|folder| folder.join(name))
            .find(|candidate| candidate.is_file())
    })
    .or_else(|| {
        cfg!(windows)
            .then(|| PathBuf::from(r"C:\Program Files\nodejs\node.exe"))
            .filter(|node| node.is_file())
    })
    .unwrap_or_else(|| PathBuf::from(name))
}

/// The command that starts `program` speaking LSP on stdio.
pub fn command(program: &Path, node: &Path) -> Command {
    let extension = program
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mut command = match extension.as_str() {
        "js" | "cjs" | "mjs" => {
            let mut command = Command::new(node);
            command.arg(program);
            command
        }
        "py" => {
            let mut command = Command::new(if cfg!(windows) { "python" } else { "python3" });
            command.arg(program);
            command
        }
        // A batch file runs through cmd (it can't be started directly).
        "cmd" | "bat" => {
            let mut command = Command::new("cmd.exe");
            command.arg("/c").arg(program);
            command
        }
        _ => Command::new(program),
    };
    command.arg("--stdio");
    command
}

/// The command line Install runs: npm, installing the package into
/// `folder`. On Windows npm is a batch file, so it runs through cmd.
pub fn install_command(folder: &Path) -> (String, Vec<String>) {
    let npm = ["install", "--prefix", &folder.to_string_lossy(), PACKAGE].map(str::to_owned);
    if cfg!(windows) {
        let mut args = vec!["/c".to_owned(), "npm".to_owned()];
        args.extend(npm);
        ("cmd.exe".to_owned(), args)
    } else {
        ("npm".to_owned(), npm.to_vec())
    }
}

/// `install_command` as one line, to show.
pub fn install_line(folder: &Path) -> String {
    let (program, args) = install_command(folder);
    std::iter::once(program)
        .chain(args.into_iter().map(|arg| {
            if arg.contains(' ') {
                format!("\"{arg}\"")
            } else {
                arg
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("bedtime-copilot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn package(at: &Path) -> PathBuf {
        let entry = at.join("dist/language-server.js");
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&entry, "").unwrap();
        entry
    }

    #[test]
    fn the_server_is_found_in_order() {
        let root = folder("order");
        let own = root.join("own");
        let npm = root.join("npm");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let mut places = Places {
            setting: None,
            path: Some(bin.clone().into_os_string()),
            npm_global: Some(npm.clone()),
            own: own.clone(),
        };
        assert_eq!(locate(&places), None, "nowhere: not installed");

        let installed = package(&own.join("node_modules").join(PACKAGE));
        assert_eq!(locate(&places).unwrap().program, installed);
        assert_eq!(locate(&places).unwrap().source, Source::Own);

        let global = package(&npm.join(PACKAGE));
        assert_eq!(locate(&places).unwrap().source, Source::NpmGlobal);
        assert_eq!(locate(&places).unwrap().program, global);

        let name = if cfg!(windows) {
            "copilot-language-server.cmd"
        } else {
            "copilot-language-server"
        };
        std::fs::write(bin.join(name), "").unwrap();
        assert_eq!(locate(&places).unwrap().source, Source::Path);

        let fake = root.join("fake.py");
        std::fs::write(&fake, "").unwrap();
        places.setting = Some(fake.clone());
        assert_eq!(
            locate(&places),
            Some(Located {
                program: fake,
                source: Source::Setting
            })
        );
        // A setting naming a package folder runs its entry.
        places.setting = Some(npm.join(PACKAGE));
        assert_eq!(locate(&places).unwrap().program, global);
        // A setting naming nothing is passed over.
        places.setting = Some(root.join("missing"));
        assert_eq!(locate(&places).unwrap().source, Source::Path);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scripts_run_with_their_interpreter_on_stdio() {
        let node = Path::new("node");
        let args = |command: &Command| -> Vec<String> {
            command.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
        };
        let js = command(Path::new("/x/dist/language-server.js"), node);
        assert_eq!(js.get_program(), "node");
        assert_eq!(args(&js).last().unwrap(), "--stdio");
        let py = command(Path::new("fake.py"), node);
        assert!(py.get_program().to_string_lossy().starts_with("python"));
        assert_eq!(args(&py), ["fake.py", "--stdio"]);
        let cmd = command(Path::new("copilot-language-server.cmd"), node);
        assert_eq!(cmd.get_program(), "cmd.exe");
        assert_eq!(args(&cmd), ["/c", "copilot-language-server.cmd", "--stdio"]);
        let exe = command(Path::new("copilot-language-server"), node);
        assert_eq!(args(&exe), ["--stdio"]);
    }

    #[test]
    fn install_runs_npm_into_beds_servers_folder() {
        let folder = PathBuf::from(r"C:\Users\me\AppData\Local\bed\servers\copilot");
        let (program, args) = install_command(&folder);
        if cfg!(windows) {
            assert_eq!(program, "cmd.exe");
            assert_eq!(
                args,
                [
                    "/c",
                    "npm",
                    "install",
                    "--prefix",
                    r"C:\Users\me\AppData\Local\bed\servers\copilot",
                    "@github/copilot-language-server"
                ]
            );
            assert_eq!(
                install_line(&folder),
                r"cmd.exe /c npm install --prefix C:\Users\me\AppData\Local\bed\servers\copilot @github/copilot-language-server"
            );
        } else {
            assert_eq!(program, "npm");
            assert_eq!(args[..2], ["install", "--prefix"]);
        }
        assert!(install_folder().ends_with("bed/servers/copilot"));
    }
}
