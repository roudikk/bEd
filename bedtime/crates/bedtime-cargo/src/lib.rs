//! Cargo manifests (`Cargo.toml`) as Zed and RustRover show them:
//!
//! - Completions of crate names (Cargo's cache and crates.io's search), of
//!   a dependency's versions (newest first, the latest stable marked), of
//!   its features (for the version it requires) and of its fields
//!   (`default-features`, `optional`...): as soon as a quote, a digit or a
//!   letter is typed there.
//! - Each crates.io dependency gets a link in the gutter to its page, and a
//!   faint `latest x.y.z` after it when its requirement doesn't take the
//!   newest release; Cmd/Ctrl-click on its name opens its docs on docs.rs.
//! - Errors for a crate crates.io doesn't have, a requirement no release
//!   meets (or only yanked ones), and a feature the crate doesn't have.
//!
//! What crates.io knows comes from [`registry`]: Cargo's own cache of its
//! index first, offline, then the index itself.
pub mod manifest;
pub mod registry;

use bedtime_code::{
    ClickClaims, EditorPanel, GutterLink, GutterLinks, LocalInlayHints, SymbolClicked,
    editor::{Diagnostic, DiagnosticSeverity, Diagnostics, InlayHints, TextBuffer},
    lint::LintDiagnostics,
    lsp::{AnchoredCompletions, LocalCompletion},
};
use bedtime_workbench::{BedtimeWorldExt as _, DocumentReference, Notification};
use bevy::{ecs::message::MessageCursor, prelude::*};
use manifest::{Dependency, Spot};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct CargoManifestPlugin;

impl Plugin for CargoManifestPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (follow_manifests, clicked));
        app.world_mut()
            .get_resource_or_init::<AnchoredCompletions>()
            .0
            .push(complete);
        app.world_mut()
            .get_resource_or_init::<ClickClaims>()
            .0
            .push(claims_click);
    }
}

/// Whether `file` is a Cargo manifest.
pub fn is_manifest(file: &Path) -> bool {
    file.file_name().is_some_and(|name| name == "Cargo.toml")
}

// LSP's CompletionItemKind.
const FIELD: u64 = 5;
const MODULE: u64 = 9;
const PROPERTY: u64 = 10;
const VALUE: u64 = 12;

/// The completions at `byte` of a manifest's `text`.
pub fn complete(file: &Path, text: &TextBuffer, byte: usize) -> Vec<LocalCompletion> {
    if !is_manifest(file) {
        return Vec::new();
    }
    let source = text.to_string();
    completions_at(file, &source, byte.min(source.len()))
}

fn completions_at(file: &Path, source: &str, caret: usize) -> Vec<LocalCompletion> {
    let parsed = manifest::parse(source);
    let Some(spot) = manifest::spot(&parsed, caret) else {
        return Vec::new();
    };
    match spot {
        Spot::Name { range, bare } => {
            let typed = &source[range.start..caret];
            if typed.is_empty() {
                return Vec::new();
            }
            registry::search(typed)
                .into_iter()
                .take(60)
                .map(|found| {
                    let (insert, snippet) = match (bare, found.version.is_empty()) {
                        (false, _) => (found.name.clone(), false),
                        (true, false) => (format!("{} = \"{}\"", found.name, found.version), false),
                        (true, true) => (format!("{} = \"$1\"", found.name), true),
                    };
                    LocalCompletion {
                        label: found.name.clone(),
                        // Its version, then what it is (cut short: the
                        // version mustn't be what's cut).
                        detail: found.version.clone(),
                        description: shorten(&found.description, 44),
                        kind: MODULE,
                        insert,
                        range: range.clone(),
                        snippet,
                    }
                })
                .collect()
        }
        Spot::Version { name, range } => {
            let Some(krate) = registry::lookup(&name) else {
                return Vec::new();
            };
            let written = &source[range.clone()];
            let operator: String = written
                .chars()
                .take_while(|c| matches!(c, '^' | '~' | '=' | '<' | '>' | ' '))
                .collect();
            let wants_pre = written.contains('-');
            let latest = krate.latest().map(|r| r.num.clone());
            // What's typed so far (past the operator), for those it starts.
            let typed = source[range.start..caret].trim_start_matches(['^', '~', '=', '<', '>', ' ']);
            let mut releases: Vec<&registry::Release> = krate.releases.iter().filter(|r| !r.yanked).collect();
            // Those starting with what's typed first, newest first; stable
            // ones before pre-releases (shown once one's typed).
            releases.sort_by_key(|r| {
                (!r.num.starts_with(typed), r.version.as_ref().is_some_and(|v| !v.pre.is_empty()))
            });
            releases
                .into_iter()
                .filter(|r| wants_pre || r.version.as_ref().is_none_or(|v| v.pre.is_empty()))
                .take(150)
                .map(|release| LocalCompletion {
                    label: format!("{operator}{}", release.num),
                    detail: release.rust_version.as_ref().map(|v| format!("Rust {v}")).unwrap_or_default(),
                    description: if Some(&release.num) == latest.as_ref() { "latest".to_owned() } else { String::new() },
                    kind: VALUE,
                    insert: format!("{operator}{}", release.num),
                    range: range.clone(),
                    snippet: false,
                })
                .collect()
        }
        Spot::Feature { name, version, range, listed } => {
            let Some(krate) = registry::lookup(&name) else {
                return Vec::new();
            };
            let version = version.or_else(|| workspace_version(file, &name));
            let Some(release) = version.as_deref().and_then(|v| krate.matching(v)).or_else(|| krate.latest()) else {
                return Vec::new();
            };
            let defaults = release.features.get("default").cloned().unwrap_or_default();
            release
                .all_features()
                .into_iter()
                .filter(|(feature, _)| !listed.contains(feature))
                .map(|(feature, enables)| LocalCompletion {
                    label: feature.clone(),
                    detail: shorten(&enables.join(", "), 70),
                    description: if defaults.contains(&feature) { "default".to_owned() } else { release.num.clone() },
                    kind: PROPERTY,
                    insert: feature,
                    range: range.clone(),
                    snippet: false,
                })
                .collect()
        }
        Spot::Field { range, present } => {
            let typed = &source[range.start..caret];
            if typed.is_empty() {
                return Vec::new();
            }
            FIELDS
                .iter()
                .filter(|(field, ..)| !present.iter().any(|p| p == field))
                .map(|(field, insert, what)| LocalCompletion {
                    label: (*field).to_owned(),
                    detail: (*what).to_owned(),
                    description: String::new(),
                    kind: FIELD,
                    insert: (*insert).to_owned(),
                    range: range.clone(),
                    snippet: insert.contains('$'),
                })
                .collect()
        }
    }
}

/// A dependency's fields: what's inserted, and what it is.
const FIELDS: &[(&str, &str, &str)] = &[
    ("version", "version = \"$1\"", "The versions it may be"),
    ("features", "features = [\"$1\"]", "Features to turn on"),
    ("default-features", "default-features = false", "Turn its default features off"),
    ("optional", "optional = true", "Only with a feature of this crate's"),
    ("workspace", "workspace = true", "As the workspace declares it"),
    ("package", "package = \"$1\"", "The crate's name, when the key renames it"),
    ("path", "path = \"$1\"", "A crate in a folder"),
    ("git", "git = \"$1\"", "A crate in a Git repository"),
    ("branch", "branch = \"$1\"", "The repository's branch"),
    ("tag", "tag = \"$1\"", "The repository's tag"),
    ("rev", "rev = \"$1\"", "The repository's commit"),
    ("registry", "registry = \"$1\"", "A registry other than crates.io"),
];

fn shorten(text: &str, most: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text,
    }
}

/// The workspace's dependencies (`[workspace.dependencies]` of the
/// manifest above `file` that has a `[workspace]`, or of `file` itself).
fn workspace_dependencies(file: &Path) -> Vec<Dependency> {
    file.ancestors()
        .skip(1)
        .find_map(|folder| {
            let text = std::fs::read_to_string(folder.join("Cargo.toml")).ok()?;
            text.contains("[workspace").then(|| {
                manifest::dependencies(&manifest::parse(&text))
                    .into_iter()
                    .filter(|d| d.in_workspace_table)
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// The version the workspace gives `name`.
fn workspace_version(file: &Path, name: &str) -> Option<String> {
    workspace_dependencies(file)
        .into_iter()
        .find(|d| d.key.name == name || d.name() == name)
        .and_then(|d| d.version.map(|v| v.0))
}

/// What a `workspace = true` dependency is: the workspace's entry for its
/// key (its crate, its version, whether it's from crates.io).
fn inherited(dependency: &Dependency, workspace: &[Dependency]) -> Option<Dependency> {
    let entry = workspace.iter().find(|d| d.key.name == dependency.key.name)?;
    let mut out = dependency.clone();
    out.package = dependency.package.clone().or_else(|| entry.package.clone());
    out.elsewhere = entry.elsewhere;
    out.version = None;
    Some(out).map(|mut d| {
        d.workspace = true;
        d
    })
}

/// A dependency's requirement: its own, or the workspace's.
fn requirement(file: &Path, dependency: &Dependency) -> Option<String> {
    match &dependency.version {
        Some((version, _)) => Some(version.clone()),
        None if dependency.workspace => workspace_version(file, &dependency.key.name),
        None => None,
    }
}

/// What's shown on a manifest: problems, `latest` hints, gutter links.
struct Report {
    diagnostics: Vec<Diagnostic>,
    hints: Vec<(usize, String)>,
    links: Vec<GutterLink>,
}

fn report(file: &Path, source: &str) -> Report {
    let parsed = manifest::parse(source);
    let mut out = Report { diagnostics: Vec::new(), hints: Vec::new(), links: Vec::new() };
    let problem = |range: std::ops::Range<usize>, severity, message: String| Diagnostic {
        range,
        severity,
        message: message.into(),
        unnecessary: false,
        deprecated: false,
    };
    let dependencies = manifest::dependencies(&parsed);
    let workspace = if dependencies.iter().any(|d| d.workspace) { workspace_dependencies(file) } else { Vec::new() };
    for dependency in dependencies {
        // Inherited: as the workspace declares it (a path crate there is
        // one here); one it doesn't declare is left to Cargo.
        let dependency = match dependency.workspace {
            true => match inherited(&dependency, &workspace) {
                Some(inherited) => inherited,
                None => continue,
            },
            false => dependency,
        };
        if dependency.elsewhere {
            continue;
        }
        let workspace_requirement = dependency.workspace.then(|| {
            workspace
                .iter()
                .find(|d| d.key.name == dependency.key.name)
                .and_then(|d| d.version.as_ref().map(|v| v.0.clone()))
        });
        let name = dependency.name().to_owned();
        let line = manifest::line_of(source, dependency.key.range.start);
        if registry::missing(&name) {
            out.diagnostics.push(problem(
                dependency.key.range.clone(),
                DiagnosticSeverity::Error,
                format!("crates.io has no crate named `{name}`"),
            ));
            continue;
        }
        let krate = registry::lookup(&name);
        let required = match workspace_requirement {
            Some(version) => version,
            None => dependency.version.as_ref().map(|v| v.0.clone()),
        };
        let latest = krate.as_ref().and_then(|k| k.latest().cloned());
        let matched = krate
            .as_ref()
            .zip(required.as_deref())
            .and_then(|(k, r)| k.matching(r).cloned());
        // The link to its page, with what's known of it.
        let mut tooltip = name.clone();
        if let Some(description) = registry::description(&name) {
            tooltip.push_str(&format!("\n{}", shorten(&description, 120)));
        }
        if let Some(latest) = &latest {
            tooltip.push_str(&format!("\nLatest: {}", latest.num));
        }
        tooltip.push_str("\nOpen on crates.io");
        out.links.push(GutterLink { line, tooltip, url: format!("https://crates.io/crates/{name}") });
        let Some(krate) = krate else { continue };
        // Its own requirement (not the workspace's: that's checked there).
        if let Some((written, range)) = &dependency.version {
            if registry::parse_requirement(written).is_none() {
                out.diagnostics.push(problem(
                    range.clone(),
                    DiagnosticSeverity::Error,
                    format!("`{written}` isn't a version requirement"),
                ));
            } else if !krate.matches_any(written) {
                out.diagnostics.push(problem(
                    range.clone(),
                    DiagnosticSeverity::Error,
                    match &latest {
                        Some(latest) => format!("No version of {name} matches `{written}` (the latest is {})", latest.num),
                        None => format!("No version of {name} matches `{written}`"),
                    },
                ));
            } else if matched.is_none() {
                out.diagnostics.push(problem(
                    range.clone(),
                    DiagnosticSeverity::Warning,
                    format!("Every version of {name} that `{written}` takes is yanked"),
                ));
            }
            if let (Some(latest), Some(requirement)) = (&latest, registry::parse_requirement(written))
                && latest.version.as_ref().is_some_and(|v| !requirement.matches(v))
                && krate.matches_any(written)
            {
                out.hints.push((range.end, format!("latest {}", latest.num)));
                out.diagnostics.push(problem(
                    range.clone(),
                    DiagnosticSeverity::Hint,
                    format!("A newer version of {name} is out: {}", latest.num),
                ));
            }
        }
        // Its features, at the release it takes.
        let release = matched.or_else(|| latest.clone());
        if let Some(release) = release {
            for (feature, range) in &dependency.features {
                if !feature.is_empty() && !release.has_feature(feature) {
                    out.diagnostics.push(problem(
                        range.clone(),
                        DiagnosticSeverity::Error,
                        format!("{name} {} has no feature `{feature}`", release.num),
                    ));
                }
            }
        }
    }
    out
}

/// A manifest's problems and hints as text (`line: message`), with what's
/// known now: for checks and tools.
pub fn problems(file: &Path, source: &str) -> Vec<String> {
    let report = report(file, source);
    let mut out: Vec<String> = report
        .diagnostics
        .iter()
        .map(|d| format!("{}: {:?} {}", manifest::line_of(source, d.range.start) + 1, d.severity, d.message))
        .collect();
    out.extend(report.hints.iter().map(|(at, hint)| format!("{}: hint {hint}", manifest::line_of(source, *at) + 1)));
    out
}

/// What each open manifest's report was made of: its revision and what
/// the registry knew.
#[derive(Default)]
struct Shown(HashMap<Entity, (u64, u64)>);

/// Open manifests: their dependencies looked up, their problems, hints and
/// links kept up to date.
fn follow_manifests(world: &mut World, mut shown: Local<Shown>, mut woken: Local<bool>) {
    if !*woken && let Some(waker) = world.get_resource::<bedtime_ui::UiWaker>().cloned() {
        registry::set_waker(Arc::new(move || waker.wake()));
        *woken = true;
    }
    let documents: Vec<bedtime_workbench::DocumentId> = world
        .query_filtered::<&DocumentReference, With<EditorPanel>>()
        .iter(world)
        .map(|reference| reference.document())
        .collect();
    let generation = registry::generation();
    for document in documents {
        let Some(file) = world.bedtime().document_file(document) else { continue };
        if !is_manifest(&file) {
            continue;
        }
        let Ok(info) = world.bedtime().inspect_document(document) else { continue };
        let key = (info.revision, generation);
        if shown.0.get(&document.entity()) == Some(&key) {
            continue;
        }
        let workbench = world.bedtime();
        let Some(text) = workbench
            .cast_document::<TextBuffer>(document)
            .and_then(|handle| workbench.read_document(handle).cloned())
            .ok()
        else {
            continue;
        };
        let source = text.to_string();
        let report = report(&file, &source);
        let hints = InlayHints::from_chips(&text, info.revision, report.hints);
        let diagnostics = Arc::new(Diagnostics::new(info.revision, true, report.diagnostics));
        world.entity_mut(document.entity()).insert((
            LintDiagnostics::new(diagnostics),
            LocalInlayHints(Arc::new(hints)),
            GutterLinks(report.links),
        ));
        shown.0.insert(document.entity(), key);
    }
}

/// Cmd/Ctrl-click: a manifest's dependency names are this plugin's.
fn claims_click(file: &Path, at: Option<(&TextBuffer, usize)>) -> bool {
    if !is_manifest(file) {
        return false;
    }
    match at {
        None => true,
        Some((text, byte)) => dependency_at(&text.to_string(), byte).is_some(),
    }
}

/// The crates.io dependency whose name is at `byte`.
fn dependency_at(source: &str, byte: usize) -> Option<Dependency> {
    let parsed = manifest::parse(source);
    manifest::dependencies(&parsed)
        .into_iter()
        .find(|d| !d.elsewhere && d.key.range.start <= byte && byte <= d.key.range.end)
}

/// Cmd/Ctrl-click on a dependency's name: its docs on docs.rs, at the
/// version it takes.
fn clicked(world: &mut World, mut cursor: Local<MessageCursor<SymbolClicked>>) {
    let clicks: Vec<SymbolClicked> = cursor
        .read(world.resource::<Messages<SymbolClicked>>())
        .filter(|click| is_manifest(&click.file))
        .cloned()
        .collect();
    for click in clicks {
        let Some(document) = world.get::<DocumentReference>(click.panel).map(|r| r.document()) else {
            continue;
        };
        let workbench = world.bedtime();
        let Some(source) = workbench
            .cast_document::<TextBuffer>(document)
            .and_then(|handle| workbench.read_document(handle).map(|text| text.to_string()))
            .ok()
        else {
            continue;
        };
        let Some(dependency) = dependency_at(&source, click.byte) else { continue };
        let name = dependency.name().to_owned();
        let version = registry::lookup(&name).and_then(|krate| {
            let required = requirement(&PathBuf::from(&click.file), &dependency);
            required
                .as_deref()
                .and_then(|r| krate.matching(r))
                .or_else(|| krate.latest())
                .map(|r| r.num.clone())
        });
        let url = format!("https://docs.rs/{name}/{}", version.as_deref().unwrap_or("latest"));
        if let Err(error) = bedtime_ui::LinksWorldExt::open_externally_from(world, &url, click.panel) {
            world.bedtime_mut().notify(Notification::warning(error));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> (String, usize) {
        let caret = text.find('|').unwrap();
        (text.replacen('|', "", 1), caret)
    }

    fn known() {
        registry::insert_for_test(
            "tokio-test-crate",
            &[
                r#"{"vers":"1.0.0","deps":[],"features":{"default":["rt"],"rt":[],"macros":[]},"yanked":false}"#,
                r#"{"vers":"1.2.0","deps":[{"name":"bytes","optional":true,"kind":"normal"}],"features":{"default":["rt"],"rt":[],"macros":[],"full":["rt","macros"]},"yanked":false}"#,
                r#"{"vers":"2.0.0-alpha.1","deps":[],"features":{},"yanked":false}"#,
                r#"{"vers":"0.9.0","deps":[],"features":{},"yanked":true}"#,
            ],
        );
    }

    fn labels(items: &[LocalCompletion]) -> Vec<String> {
        items.iter().map(|i| format!("{} {}", i.label, i.description).trim().to_owned()).collect()
    }

    #[test]
    fn completes_versions_and_features() {
        known();
        let file = Path::new("Cargo.toml");
        let (text, caret) = at("[dependencies]\ntokio-test-crate = \"|\"\n");
        let items = completions_at(file, &text, caret);
        assert_eq!(labels(&items), ["1.2.0 latest", "1.0.0"]);
        assert_eq!(&text[items[0].range.clone()], "");
        let (text, caret) = at("[dependencies]\ntokio-test-crate = \"^1|.0\"\n");
        let items = completions_at(file, &text, caret);
        assert_eq!(labels(&items), ["^1.2.0 latest", "^1.0.0"]);
        assert_eq!(&text[items[0].range.clone()], "^1.0");
        let (text, caret) = at("[dependencies]\ntokio-test-crate = \"1.0|\"\n");
        assert_eq!(labels(&completions_at(file, &text, caret)), ["1.0.0", "1.2.0 latest"]);
        let (text, caret) = at("[dependencies]\ntokio-test-crate = \"2.0.0-|\"\n");
        assert_eq!(labels(&completions_at(file, &text, caret)), ["2.0.0-alpha.1", "1.2.0 latest", "1.0.0"]);
        // Features of the version it takes, without those listed.
        let (text, caret) = at("[dependencies]\ntokio-test-crate = { version = \"1.0\", features = [\"rt\", \"|\"] }\n");
        assert_eq!(labels(&completions_at(file, &text, caret)), ["default 1.2.0", "bytes 1.2.0", "full 1.2.0", "macros 1.2.0"]);
        let (text, caret) = at("[dependencies]\ntokio-test-crate = { version = \"=1.0.0\", features = [\"|\"] }\n");
        assert_eq!(labels(&completions_at(file, &text, caret)), ["default 1.0.0", "macros 1.0.0", "rt default"]);
        // Fields not there yet.
        let (text, caret) = at("[dependencies]\ntokio-test-crate = { version = \"1\", de| }\n");
        let items = completions_at(file, &text, caret);
        assert!(labels(&items).contains(&"default-features".to_owned()));
        assert!(!labels(&items).contains(&"version".to_owned()));
    }

    #[test]
    fn reports_problems_and_newer_versions() {
        known();
        let file = Path::new("Cargo.toml");
        let text = "[dependencies]\ntokio-test-crate = { version = \"1.0\", features = [\"rt\", \"nope\"] }\nother = { path = \"x\" }\n";
        let report = report(file, text);
        let messages: Vec<String> = report.diagnostics.iter().map(|d| d.message.to_string()).collect();
        assert_eq!(messages, ["tokio-test-crate 1.2.0 has no feature `nope`"]);
        assert_eq!(report.links.len(), 1);
        assert_eq!(report.links[0].line, 1);
        assert!(report.hints.is_empty());
        let text = "[dependencies]\ntokio-test-crate = \"0.9\"\n";
        let report = super::report(file, text);
        let messages: Vec<String> = report.diagnostics.iter().map(|d| d.message.to_string()).collect();
        assert_eq!(
            messages,
            ["Every version of tokio-test-crate that `0.9` takes is yanked", "A newer version of tokio-test-crate is out: 1.2.0"]
        );
        assert_eq!(report.hints, [(text.find("0.9").unwrap() + 3, "latest 1.2.0".to_owned())]);
        let text = "[dependencies]\ntokio-test-crate = \"5\"\n";
        let messages: Vec<String> = super::report(file, text).diagnostics.iter().map(|d| d.message.to_string()).collect();
        assert_eq!(messages, ["No version of tokio-test-crate matches `5` (the latest is 1.2.0)"]);
    }
}
