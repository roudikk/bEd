//! A Bevy project: what `cargo metadata` says about it, and the patched
//! `bevy` its game is built with so bEd's agent runs inside it.
use serde_json::Value;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
};

/// The agent compiled into the game: see its own docs.
pub const AGENT: &str = include_str!("../agent/agent.rs");

/// The Bevy version the agent is written against.
pub const AGENT_BEVY: &str = "0.20";

/// A binary of the workspace that uses Bevy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub package: String,
    pub bin: String,
    /// The package's folder: where its `assets` are.
    pub dir: PathBuf,
}

impl Game {
    pub fn label(&self) -> String {
        if self.package == self.bin {
            self.bin.clone()
        } else {
            format!("{} ({})", self.bin, self.package)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    pub target_dir: PathBuf,
    pub games: Vec<Game>,
    /// The `bevy` crate the workspace resolves to.
    pub bevy_version: String,
    pub bevy_manifest: PathBuf,
}

impl Project {
    /// Whether the agent can go into this project's Bevy.
    pub fn supported(&self) -> bool {
        self.bevy_version == AGENT_BEVY || self.bevy_version.starts_with(&format!("{AGENT_BEVY}."))
    }
}

/// Cheap check before running `cargo metadata`: a `Cargo.toml` at the root,
/// or in a member, that names `bevy`.
pub fn looks_like_bevy(root: &Path) -> bool {
    let manifest = root.join("Cargo.toml");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return false;
    };
    if mentions_bevy(&text) {
        return true;
    }
    // A workspace: its members' manifests, a level or two down.
    if text.contains("[workspace]") {
        for dir in ["", "crates", "games", "apps"] {
            let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
                continue;
            };
            for entry in entries.flatten() {
                if let Ok(text) = std::fs::read_to_string(entry.path().join("Cargo.toml"))
                    && mentions_bevy(&text)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn mentions_bevy(manifest: &str) -> bool {
    manifest.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("bevy =")
            || line.starts_with("bevy=")
            || line.starts_with("[dependencies.bevy]")
            || line.starts_with("bevy.workspace")
            || line.starts_with("bevy = {")
    })
}

/// Reads the workspace with `cargo metadata` (resolving dependencies).
pub fn load(root: &Path) -> Result<Project, String> {
    let mut command = Command::new("cargo");
    command
        .args(["metadata", "--format-version", "1"])
        .current_dir(root)
        .env_remove("RUSTFLAGS");
    crate::session::hide_console(&mut command);
    let output = command
        .output()
        .map_err(|e| format!("couldn't run cargo: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(stderr
            .lines()
            .filter(|l| l.contains("error"))
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let metadata: Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    parse(root, &metadata)
}

fn parse(root: &Path, metadata: &Value) -> Result<Project, String> {
    let packages = metadata["packages"].as_array().cloned().unwrap_or_default();
    let members: Vec<&str> = metadata["workspace_members"]
        .as_array()
        .map(|m| m.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // The resolve graph: which packages reach bevy.
    let bevy = packages
        .iter()
        .filter(|p| p["name"] == "bevy")
        .max_by_key(|p| p["version"].as_str().map(str::to_string))
        .ok_or("this workspace doesn't depend on bevy")?;
    let bevy_id = bevy["id"].as_str().unwrap_or("");
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let uses_bevy = |id: &str| {
        nodes.iter().any(|n| {
            n["id"] == id
                && n["dependencies"]
                    .as_array()
                    .is_some_and(|d| d.iter().any(|d| d == bevy_id))
        })
    };
    let mut games = Vec::new();
    for package in &packages {
        let id = package["id"].as_str().unwrap_or("");
        if !members.contains(&id) || !uses_bevy(id) {
            continue;
        }
        let name = package["name"].as_str().unwrap_or("").to_string();
        let dir = package["manifest_path"]
            .as_str()
            .map(PathBuf::from)
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| root.to_path_buf());
        for target in package["targets"].as_array().into_iter().flatten() {
            if target["kind"]
                .as_array()
                .is_some_and(|k| k.iter().any(|k| k == "bin"))
            {
                games.push(Game {
                    package: name.clone(),
                    bin: target["name"].as_str().unwrap_or("").to_string(),
                    dir: dir.clone(),
                });
            }
        }
    }
    if games.is_empty() {
        return Err("no binary in this workspace uses bevy".into());
    }
    Ok(Project {
        root: metadata["workspace_root"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| root.to_path_buf()),
        target_dir: metadata["target_directory"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target")),
        games,
        bevy_version: bevy["version"].as_str().unwrap_or("").to_string(),
        bevy_manifest: bevy["manifest_path"]
            .as_str()
            .map(PathBuf::from)
            .ok_or("bevy has no manifest")?,
    })
}

/// Writes the patched `bevy` (once per Bevy version and agent): the real
/// crate's manifest without its examples and dev-dependencies, plus
/// `serde_json`, and a `lib.rs` that is Bevy's own with the agent added to
/// `DefaultPlugins`. Returns its folder.
pub fn facade(project: &Project) -> Result<PathBuf, String> {
    let mut hasher = DefaultHasher::new();
    AGENT.hash(&mut hasher);
    LIB.hash(&mut hasher);
    project.bevy_manifest.hash(&mut hasher);
    let stamp = format!("{:016x}", hasher.finish());
    let dir = project
        .target_dir
        .join("bed-editor")
        .join(format!("bevy-{}", project.bevy_version));
    let stamp_file = dir.join(".bed-stamp");
    if std::fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
        return Ok(dir);
    }
    let text = std::fs::read_to_string(&project.bevy_manifest)
        .map_err(|e| format!("reading bevy's manifest: {e}"))?;
    let manifest = facade_manifest(&text)?;
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("Cargo.toml"), manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("src").join("lib.rs"), LIB).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("src").join("bed_agent.rs"), AGENT).map_err(|e| e.to_string())?;
    std::fs::write(&stamp_file, stamp).map_err(|e| e.to_string())?;
    Ok(dir)
}

const LIB: &str = r#"//! `bevy`, as bEd's editor runs it: Bevy itself, with bEd's agent last in
//! `DefaultPlugins`. Generated by bEd; not for editing.
#![allow(unused_imports)]
pub use bevy_internal::*;
#[doc(hidden)]
pub use bevy_internal::DefaultPlugins as DefaultPluginsOriginal;
#[cfg(all(feature = "dynamic_linking", not(target_family = "wasm")))]
use bevy_dylib;
#[path = "bed_agent.rs"]
mod bed_agent;
pub use bed_agent::{BedAgentPlugin, BedEditorOnly, DefaultPlugins};
pub mod prelude {
    pub use bevy_internal::prelude::*;
    pub use crate::DefaultPlugins;
}
"#;

fn facade_manifest(text: &str) -> Result<String, String> {
    let original: toml::Table = text.parse().map_err(|e| format!("bevy's manifest: {e}"))?;
    let mut out = toml::Table::new();
    let mut package = toml::Table::new();
    if let Some(toml::Value::Table(p)) = original.get("package") {
        for key in ["name", "version", "edition", "rust-version", "license"] {
            if let Some(v) = p.get(key) {
                package.insert(key.into(), v.clone());
            }
        }
    }
    for key in ["autoexamples", "autotests", "autobenches", "autobins"] {
        package.insert(key.into(), toml::Value::Boolean(false));
    }
    out.insert("package".into(), toml::Value::Table(package));
    let mut lib = toml::Table::new();
    lib.insert("path".into(), toml::Value::String("src/lib.rs".into()));
    out.insert("lib".into(), toml::Value::Table(lib));
    if let Some(features) = original.get("features") {
        out.insert("features".into(), features.clone());
    }
    let mut dependencies = match original.get("dependencies") {
        Some(toml::Value::Table(d)) => d.clone(),
        _ => toml::Table::new(),
    };
    dependencies.insert("serde_json".into(), toml::Value::String("1".into()));
    dependencies.insert("serde".into(), toml::Value::String("1".into()));
    out.insert("dependencies".into(), toml::Value::Table(dependencies));
    if let Some(toml::Value::Table(targets)) = original.get("target") {
        let mut kept = toml::Table::new();
        for (cfg, table) in targets {
            if let Some(deps) = table.get("dependencies") {
                let mut t = toml::Table::new();
                t.insert("dependencies".into(), deps.clone());
                kept.insert(cfg.clone(), toml::Value::Table(t));
            }
        }
        if !kept.is_empty() {
            out.insert("target".into(), toml::Value::Table(kept));
        }
    }
    toml::to_string(&out).map_err(|e| e.to_string())
}

/// `cargo build` for a game, with `bevy` patched to the facade.
pub fn build_command(
    project: &Project,
    game: &Game,
    facade: Option<&Path>,
    release: bool,
) -> Command {
    let mut command = Command::new("cargo");
    command
        .current_dir(&project.root)
        .arg("build")
        .args(["--message-format", "json"])
        .args(["-p", &game.package, "--bin", &game.bin])
        .env("CARGO_TERM_COLOR", "never");
    if let Some(facade) = facade {
        let path = facade.to_string_lossy().replace('\\', "/");
        command.args(["--config", &format!("patch.crates-io.bevy.path='{path}'")]);
    }
    if release {
        command.arg("--release");
    }
    command
}

/// The `[env]` cargo gives a program it runs, from the `.cargo/config.toml`
/// files above `dir` and in `CARGO_HOME` (`cargo run` sets these; running the
/// executable ourselves has to, or a game's `BEVY_ASSET_ROOT`, say, is lost).
/// Nearer files win. Each is (name, value, force).
pub fn cargo_env(dir: &Path) -> Vec<(String, String, bool)> {
    let mut files = Vec::new();
    for folder in dir.ancestors() {
        for name in ["config.toml", "config"] {
            let file = folder.join(".cargo").join(name);
            if file.is_file() {
                files.push(file);
                break;
            }
        }
    }
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".cargo"))
        });
    if let Some(home) = home {
        for name in ["config.toml", "config"] {
            let file = home.join(name);
            if file.is_file() && !files.contains(&file) {
                files.push(file);
                break;
            }
        }
    }
    let mut env: Vec<(String, String, bool)> = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        // The folder holding `.cargo`.
        let base = file
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        for (name, value, force) in env_entries(&text, base) {
            if !env.iter().any(|(n, ..)| *n == name) {
                env.push((name, value, force));
            }
        }
    }
    env
}

fn env_entries(text: &str, base: &Path) -> Vec<(String, String, bool)> {
    let Ok(config) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(table) = config.get("env").and_then(|e| e.as_table()) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for (name, value) in table {
        let (value, force, relative) = match value {
            toml::Value::String(v) => (v.clone(), false, false),
            toml::Value::Table(t) => {
                let Some(v) = t.get("value").and_then(|v| v.as_str()) else {
                    continue;
                };
                let flag = |k: &str| t.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
                (v.to_string(), flag("force"), flag("relative"))
            }
            _ => continue,
        };
        let value = if relative {
            let joined = base.join(&value);
            std::fs::canonicalize(&joined)
                .map(|p| simplified(&p))
                .unwrap_or(joined)
                .to_string_lossy()
                .into_owned()
        } else {
            value
        };
        entries.push((name.clone(), value, force));
    }
    entries
}

/// A canonical path without Windows' `\\?\` prefix.
fn simplified(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facade_manifest_drops_examples_and_keeps_features() {
        let text = r#"
[package]
name = "bevy"
version = "0.20.1"
edition = "2024"

[features]
default = ["3d"]
"3d" = ["bevy_internal/bevy_pbr"]

[dependencies.bevy_internal]
version = "0.20.1"
default-features = false

[dev-dependencies.rand]
version = "0.9"

[[example]]
name = "hello"
path = "examples/hello.rs"

[target.'cfg(not(target_family = "wasm"))'.dependencies.bevy_dylib]
version = "0.20.1"
optional = true

[target.'cfg(target_arch = "wasm32")'.dev-dependencies.web-sys]
version = "1"
"#;
        let out = facade_manifest(text).unwrap();
        let parsed: toml::Table = out.parse().unwrap();
        assert!(parsed.get("example").is_none());
        assert!(parsed.get("dev-dependencies").is_none());
        assert_eq!(parsed["features"]["default"][0].as_str(), Some("3d"));
        assert!(parsed["dependencies"].get("serde_json").is_some());
        let targets = parsed["target"].as_table().unwrap();
        assert_eq!(targets.len(), 1);
        assert!(parsed["package"]["autoexamples"].as_bool() == Some(false));
    }

    #[test]
    fn mentions_bevy_in_manifests() {
        assert!(mentions_bevy("[dependencies]\nbevy = \"0.20\"\n"));
        assert!(mentions_bevy(
            "[dependencies]\nbevy = { version = \"0.20\" }\n"
        ));
        assert!(mentions_bevy("[dependencies.bevy]\nversion = \"0.20\"\n"));
        assert!(!mentions_bevy("[dependencies]\nbevy_ecs = \"0.20\"\n"));
    }

    #[test]
    fn reads_cargo_env() {
        let base = Path::new("/game");
        let entries = env_entries(
            "[env]
A = \"1\"
B = { value = \"x\", force = true }
C = { value = \"assets\", relative = true }
[build]
jobs = 2
",
            base,
        );
        assert_eq!(entries[0], ("A".into(), "1".into(), false));
        assert_eq!(entries[1], ("B".into(), "x".into(), true));
        assert_eq!(entries[2].0, "C");
        assert_eq!(Path::new(&entries[2].1), base.join("assets"));
        assert!(env_entries("not toml [", base).is_empty());
    }
}
