//! Run targets besides Gradle's: a Cargo workspace's binaries, and the
//! team's own, written in `.bed/run.toml` and checked in with the project
//! (IntelliJ's shared run configurations, Zed's tasks):
//!
//! ```toml
//! [[target]]
//! name = "Dev server"
//! command = "npm run dev"
//! cwd = "web"                 # optional, from the workspace's root
//! env = { PORT = "3000" }     # optional
//! ```
use crate::project::{RunTarget, TargetKind};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Where the shared targets are, from the workspace's root.
pub const FILE: &str = ".bed/run.toml";

#[derive(Deserialize)]
struct SharedFile {
    #[serde(default, rename = "target")]
    targets: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// The workspace's shared targets: none without the file.
pub fn shared(root: &Path) -> Result<Vec<RunTarget>, String> {
    match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => parse_shared(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("{FILE}: {error}")),
    }
}

/// When the shared targets' file last changed, if it's there.
pub fn shared_changed(root: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(root.join(FILE)).and_then(|m| m.modified()).ok()
}

pub fn parse_shared(text: &str) -> Result<Vec<RunTarget>, String> {
    let file: SharedFile = toml::from_str(text).map_err(|error| format!("{FILE}: {error}"))?;
    Ok(file
        .targets
        .into_iter()
        .map(|entry| RunTarget {
            id: format!("shared:{}", entry.name),
            label: entry.name,
            kind: TargetKind::Command {
                command: entry.command,
                cwd: entry.cwd,
                env: entry.env.into_iter().collect(),
            },
            task: None,
            unavailable: None,
        })
        .collect())
}

/// Whether the workspace is a Cargo package or workspace.
pub fn is_cargo(root: &Path) -> bool {
    root.join("Cargo.toml").is_file()
}

/// The binaries `cargo metadata` lists (it blocks: run it in the
/// background).
pub fn cargo(root: &Path) -> Result<Vec<RunTarget>, String> {
    let output = crate::discovery::quiet_command("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("cargo couldn't start: {error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "cargo metadata: {}",
            error.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed")
        ));
    }
    parse_metadata(&String::from_utf8_lossy(&output.stdout))
}

pub fn parse_metadata(json: &str) -> Result<Vec<RunTarget>, String> {
    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        name: String,
        targets: Vec<Target>,
    }
    #[derive(Deserialize)]
    struct Target {
        name: String,
        kind: Vec<String>,
    }
    let metadata: Metadata =
        serde_json::from_str(json).map_err(|error| format!("cargo metadata couldn't be read: {error}"))?;
    let mut targets = Vec::new();
    for package in metadata.packages {
        for target in package.targets {
            if !target.kind.iter().any(|kind| kind == "bin") {
                continue;
            }
            let label = if target.name == package.name {
                target.name.clone()
            } else {
                format!("{} \u{b7} {}", package.name, target.name)
            };
            targets.push(RunTarget {
                id: format!("cargo:{}:{}", package.name, target.name),
                label,
                kind: TargetKind::Cargo {
                    package: package.name.clone(),
                    bin: target.name,
                },
                task: None,
                unavailable: None,
            });
        }
    }
    Ok(targets)
}

/// A shared target's command as a script: a batch file's or `sh`'s.
pub fn command_script(windows: bool, command: &str) -> String {
    if windows {
        format!("@echo off\r\nrem Written by bEd from {FILE}.\r\n{command}\r\n")
    } else {
        format!("#!/bin/sh\n# Written by bEd from {FILE}.\n{command}\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_targets_are_read() {
        let targets = parse_shared(
            "[[target]]\nname = \"Dev\"\ncommand = \"npm run dev\"\ncwd = \"web\"\nenv = { PORT = \"3000\" }\n\n[[target]]\nname = \"Lint\"\ncommand = \"cargo clippy\"\n",
        )
        .unwrap();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].id, "shared:Dev");
        assert_eq!(
            targets[0].kind,
            TargetKind::Command {
                command: "npm run dev".into(),
                cwd: Some("web".into()),
                env: vec![("PORT".into(), "3000".into())],
            }
        );
        assert!(parse_shared("[[target]]\nname = 1\n").is_err());
        assert!(parse_shared("").unwrap().is_empty());
    }

    #[test]
    fn cargo_binaries_are_listed() {
        let json = r#"{"packages":[
            {"name":"bed","targets":[{"name":"bed","kind":["bin"]},{"name":"bed","kind":["lib"]}]},
            {"name":"tools","targets":[{"name":"gen","kind":["bin"]},{"name":"t","kind":["test"]}]}
        ]}"#;
        let targets = parse_metadata(json).unwrap();
        let labels: Vec<&str> = targets.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["bed", "tools \u{b7} gen"]);
        assert_eq!(targets[1].kind, TargetKind::Cargo { package: "tools".into(), bin: "gen".into() });
    }
}
