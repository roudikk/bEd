//! A Gradle version catalog (`gradle/libs.versions.toml`) as IntelliJ shows
//! it: entries no build script uses are marked unused, versions with a newer
//! release (on Google's Maven, Maven Central or the Gradle Plugin Portal)
//! say so, and Cmd/Ctrl-click on an entry lists where it's used.
//!
//! Uses are found by reading the build's scripts for the catalog's
//! accessors (`libs.androidx.core.ktx`, `libs.plugins.x`,
//! `libs.versions.x`, `libs.bundles.x`) and its own `version.ref`s and
//! bundles; a convention plugin's `findLibrary("x")` counts too.
use crate::RunTargets;
use bedtime_code::{
    ClickClaims, EditorPanel, SymbolClicked,
    editor::{Diagnostic, DiagnosticSeverity, Diagnostics, TextBuffer},
    lint::LintDiagnostics,
};
use bedtime_workbench::{
    BedtimeWorldExt as _, DocumentId, DocumentReference, ManagedTask, ManagedWork,
};
use bevy::{ecs::message::MessageCursor, prelude::*};
use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// How often the build's scripts are read again for uses while a catalog
/// is open.
const RESCAN: Duration = Duration::from_secs(15);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Catalogs>()
        .add_systems(Update, (follow_catalogs, clicked));
    app.world_mut()
        .get_resource_or_init::<ClickClaims>()
        .0
        .push(claims_click);
    app.world_mut()
        .get_resource_or_init::<bedtime_code::lsp::LocalCompletions>()
        .0
        .push(script_completions);
}

/// The build root `file` is in: the nearest folder above it with a settings
/// script.
fn build_root(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|folder| {
            ["settings.gradle.kts", "settings.gradle"]
                .iter()
                .any(|script| folder.join(script).is_file())
        })
        .map(Path::to_owned)
}

/// A Gradle project path's type-safe accessor (`:feature:album-api` is
/// `projects.feature.albumApi`).
pub fn project_accessor(path: &str) -> String {
    path.split(':')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut out = String::new();
            let mut upper = false;
            for c in part.chars() {
                if c == '-' || c == '_' {
                    upper = true;
                } else if upper {
                    out.extend(c.to_uppercase());
                    upper = false;
                } else {
                    out.push(c);
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// The project paths a settings script includes (`include(":a", ":b:c")`).
pub fn included_projects(settings: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in settings.lines() {
        let code = line.split("//").next().unwrap_or("").trim();
        if !code.starts_with("include") || code.starts_with("includeBuild") {
            continue;
        }
        for part in code.split('"').skip(1).step_by(2) {
            let path = part.trim();
            if !path.is_empty() {
                let path = if path.starts_with(':') { path.to_owned() } else { format!(":{path}") };
                // Its parents are projects too.
                let mut parent = String::new();
                for segment in path.split(':').filter(|s| !s.is_empty()) {
                    parent.push(':');
                    parent.push_str(segment);
                    if !found.contains(&parent) {
                        found.push(parent.clone());
                    }
                }
            }
        }
    }
    found
}

/// Completions of a Gradle script's accessors, which kotlin-lsp doesn't
/// offer: the version catalog's (`libs.`, `libs.plugins.`...) and the
/// build's projects (`projects.`). Each offers what follows the last `.`
/// typed.
pub fn script_completions(
    file: &Path,
    text: &bedtime_code::editor::TextBuffer,
    byte: usize,
) -> Vec<bedtime_code::lsp::LocalCompletion> {
    let name = file.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let script = name.ends_with(".gradle.kts") || name.ends_with(".gradle");
    if !script {
        return Vec::new();
    }
    let Some(root) = build_root(file) else {
        return Vec::new();
    };
    // The accessor being typed: `libs.androidx.co`, up to the caret.
    let line_start = text.line_start(text.line_of(byte.min(text.len())));
    let before = text.range_text(line_start..byte.min(text.len()));
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '.' || *c == '_')
        .last()
        .map_or(before.len(), |(at, _)| at);
    let typed = &before[start..];
    let Some(dot) = typed.rfind('.') else {
        return Vec::new();
    };
    let (base, word) = (&typed[..=dot], &typed[dot + 1..]);
    let word_start = byte - word.len();
    let mut found: Vec<(String, String, String, u64)> = Vec::new();
    if base.starts_with("libs.") {
        let catalog = root.join("gradle").join("libs.versions.toml");
        let Ok(catalog_text) = std::fs::read_to_string(&catalog) else {
            return Vec::new();
        };
        let entries = parse(&catalog_text);
        let versions: HashMap<&str, &str> = entries
            .iter()
            .filter(|entry| entry.section == Section::Versions)
            .filter_map(|entry| Some((entry.alias.as_str(), entry.version.as_ref()?.0.as_str())))
            .collect();
        // Library accessors share `libs.` with the sections' own.
        if base == "libs." {
            for section in ["plugins", "versions", "bundles"] {
                found.push((section.to_owned(), String::new(), "catalog".to_owned(), 9));
            }
        }
        for entry in &entries {
            let accessor = entry.accessor();
            let Some(after) = accessor.strip_prefix(base) else {
                continue;
            };
            // Libraries only at `libs.`, not under `libs.plugins.`.
            if base == "libs." && entry.section != Section::Libraries {
                continue;
            }
            let version = entry
                .version
                .as_ref()
                .map(|(version, _)| version.as_str())
                .or_else(|| entry.version_ref.as_deref().and_then(|name| versions.get(name).copied()))
                .unwrap_or("");
            let detail = entry.coordinates.clone().unwrap_or_default();
            let kind = match entry.section {
                Section::Plugins => 9,
                Section::Versions => 21,
                _ => 10,
            };
            found.push((after.to_owned(), detail, version.to_owned(), kind));
        }
    } else if base.starts_with("projects.") {
        let settings = ["settings.gradle.kts", "settings.gradle"]
            .iter()
            .find_map(|name| std::fs::read_to_string(root.join(name)).ok())
            .unwrap_or_default();
        for path in included_projects(&settings) {
            let accessor = format!("projects.{}", project_accessor(&path));
            if let Some(after) = accessor.strip_prefix(base) {
                found.push((after.to_owned(), path, "project".to_owned(), 9));
            }
        }
    }
    found.sort();
    found.dedup_by(|a, b| a.0 == b.0);
    found
        .into_iter()
        .map(|(label, detail, description, kind)| bedtime_code::lsp::LocalCompletion {
            insert: label.clone(),
            label,
            detail,
            description,
            kind,
            range: word_start..byte,
            snippet: false,
        })
        .collect()
}

/// The clicks this answers: any in a catalog; in a Gradle script, those on
/// a catalog or project accessor (`libs.x`, `projects.y`).
fn claims_click(file: &Path, at: Option<(&TextBuffer, usize)>) -> bool {
    if is_catalog(file) {
        return true;
    }
    let name = file.file_name().and_then(|name| name.to_str()).unwrap_or("");
    if !(name.ends_with(".gradle.kts") || name.ends_with(".gradle")) {
        return false;
    }
    match at {
        None => false,
        Some((text, byte)) => accessor_at(text, byte)
            .is_some_and(|(token, _)| token.starts_with("libs.") || token.starts_with("projects.")),
    }
}

/// The dotted name around `byte` (`libs.androidx.core.ktx`), and where it
/// starts.
fn accessor_at(text: &TextBuffer, byte: usize) -> Option<(String, usize)> {
    let byte = byte.min(text.len());
    let line = text.line_range(text.line_of(byte));
    let line_text = text.range_text(line.clone());
    let at = byte - line.start;
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let start = line_text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = at + line_text[at..].chars().take_while(|c| word(*c)).map(char::len_utf8).sum::<usize>();
    let token = line_text[start..end].trim_matches('.');
    (!token.is_empty()).then(|| (token.to_owned(), line.start + start))
}

/// Whether `path` is a version catalog.
pub fn is_catalog(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".versions.toml"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Versions,
    Libraries,
    Bundles,
    Plugins,
}

/// One entry of a catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub section: Section,
    pub alias: String,
    /// Where its alias is, in bytes.
    pub range: Range<usize>,
    /// A library's `group:name`, or a plugin's id.
    pub coordinates: Option<String>,
    /// Its version as written (`"1.2.0"`), and where (the value, unquoted).
    pub version: Option<(String, Range<usize>)>,
    /// The `[versions]` entry it refers to.
    pub version_ref: Option<String>,
    /// A bundle's libraries.
    pub members: Vec<String>,
    /// Marked `#noinspection UnusedVersionCatalogEntry`: never "unused".
    pub quiet: bool,
}

impl Entry {
    /// How build scripts reach it: `libs.androidx.core.ktx`.
    pub fn accessor(&self) -> String {
        let path: String = self
            .alias
            .chars()
            .map(|c| if matches!(c, '-' | '_') { '.' } else { c })
            .collect();
        match self.section {
            Section::Libraries => format!("libs.{path}"),
            Section::Plugins => format!("libs.plugins.{path}"),
            Section::Versions => format!("libs.versions.{path}"),
            Section::Bundles => format!("libs.bundles.{path}"),
        }
    }

    /// A convention plugin's lookup of it: `findLibrary("alias")`.
    fn lookup(&self) -> String {
        let kind = match self.section {
            Section::Libraries => "findLibrary",
            Section::Plugins => "findPlugin",
            Section::Versions => "findVersion",
            Section::Bundles => "findBundle",
        };
        format!("{kind}(\"{}\")", self.alias)
    }
}

/// A string value of `key` in an inline table (`{ module = "a:b" }`), and
/// where it is (unquoted).
fn table_value(line: &str, offset: usize, key: &str) -> Option<(String, Range<usize>)> {
    let mut search = 0;
    while let Some(at) = line[search..].find(key) {
        let at = search + at;
        search = at + key.len();
        let before = line[..at].chars().last();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '-' || c == '_') {
            continue;
        }
        let rest = line[at + key.len()..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(value) = rest.strip_prefix('"') else {
            continue;
        };
        let end = value.find('"')?;
        let start = line.len() - value.len();
        return Some((value[..end].to_owned(), offset + start..offset + start + end));
    }
    None
}

/// The entries of a catalog's text.
pub fn parse(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut section = None;
    let mut offset = 0;
    let mut quiet = false;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        // IntelliJ's suppression of the next entry's "unused".
        if line.trim_start().starts_with("#noinspection") && line.contains("UnusedVersionCatalogEntry") {
            quiet = true;
            continue;
        }
        let code = line.split('#').next().unwrap_or("").trim_end();
        let trimmed = code.trim_start();
        if let Some(name) = trimmed.strip_prefix('[') {
            section = match name.trim_end_matches(']').trim() {
                "versions" => Some(Section::Versions),
                "libraries" => Some(Section::Libraries),
                "bundles" => Some(Section::Bundles),
                "plugins" => Some(Section::Plugins),
                _ => None,
            };
            continue;
        }
        let Some(section) = section else {
            continue;
        };
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let alias = key.trim().trim_matches('"').to_owned();
        if alias.is_empty() {
            continue;
        }
        let lead = code.len() - trimmed.len();
        let range = start + lead..start + lead + key.trim_end().len();
        let value_trimmed = value.trim();
        let value_at = start + code.len() - value.len() + (value.len() - value.trim_start().len());
        let mut entry = Entry {
            section,
            alias,
            range,
            quiet: std::mem::take(&mut quiet),
            coordinates: None,
            version: None,
            version_ref: None,
            members: Vec::new(),
        };
        match section {
            Section::Versions => {
                if let Some(quoted) = value_trimmed.strip_prefix('"') {
                    let end = quoted.find('"').unwrap_or(quoted.len());
                    entry.version = Some((quoted[..end].to_owned(), value_at + 1..value_at + 1 + end));
                } else if let Some(found) = table_value(code, start, "strictly")
                    .or_else(|| table_value(code, start, "require"))
                {
                    entry.version = Some(found);
                }
            }
            Section::Libraries | Section::Plugins => {
                if let Some(quoted) = value_trimmed.strip_prefix('"') {
                    // "group:name:version" or "id:version".
                    let end = quoted.find('"').unwrap_or(quoted.len());
                    let notation = &quoted[..end];
                    match notation.rsplit_once(':') {
                        Some((coordinates, version))
                            if section == Section::Plugins || coordinates.contains(':') =>
                        {
                            entry.coordinates = Some(coordinates.to_owned());
                            let at = value_at + 1 + coordinates.len() + 1;
                            entry.version = Some((version.to_owned(), at..at + version.len()));
                        }
                        _ => entry.coordinates = Some(notation.to_owned()),
                    }
                } else {
                    entry.coordinates = table_value(code, start, "module")
                        .or_else(|| table_value(code, start, "id"))
                        .map(|(value, _)| value)
                        .or_else(|| {
                            let group = table_value(code, start, "group")?.0;
                            let name = table_value(code, start, "name")?.0;
                            Some(format!("{group}:{name}"))
                        });
                    entry.version_ref = table_value(code, start, "version.ref")
                        .or_else(|| table_value(code, start, "ref"))
                        .map(|(value, _)| value);
                    if entry.version_ref.is_none() {
                        entry.version = table_value(code, start, "version");
                    }
                }
            }
            Section::Bundles => {
                entry.members = value_trimmed
                    .trim_matches(['[', ']'])
                    .split(',')
                    .map(|member| member.trim().trim_matches('"').to_owned())
                    .filter(|member| !member.is_empty())
                    .collect();
            }
        }
        entries.push(entry);
    }
    entries
}

/// One use of a catalog entry: in `file`, at `line` (from 0), UTF-16
/// columns `start..end`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    pub file: PathBuf,
    pub line: u32,
    pub start: u32,
    pub end: u32,
}

/// Where each of `entries` (by alias and section) is used in `scripts`
/// (`(file, text)`), and in the catalog itself (`catalog`, `catalog_text`).
pub fn uses(
    entries: &[Entry],
    scripts: &[(PathBuf, String)],
    catalog: &Path,
    catalog_text: &str,
) -> HashMap<(Section, String), Vec<Use>> {
    let mut found: HashMap<(Section, String), Vec<Use>> = HashMap::new();
    let column = |line: &str, byte: usize| line[..byte].encode_utf16().count() as u32;
    for entry in entries {
        let accessor = entry.accessor();
        let lookup = entry.lookup();
        for (file, text) in scripts {
            for (index, line) in text.lines().enumerate() {
                for needle in [accessor.as_str(), lookup.as_str()] {
                    let mut search = 0;
                    while let Some(at) = line[search..].find(needle) {
                        let at = search + at;
                        search = at + needle.len();
                        // The whole accessor: not `libs.a` of `libs.a.b`.
                        let next = line[search..].chars().next();
                        let before = line[..at].chars().last();
                        let whole = !next.is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '_')
                            && !before.is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '_');
                        if whole || needle == lookup {
                            found
                                .entry((entry.section, entry.alias.clone()))
                                .or_default()
                                .push(Use {
                                    file: file.clone(),
                                    line: index as u32,
                                    start: column(line, at),
                                    end: column(line, search),
                                });
                        }
                    }
                }
            }
        }
    }
    // Within the catalog: versions its entries refer to, libraries its
    // bundles hold.
    let lines: Vec<&str> = catalog_text.lines().collect();
    let line_of = |byte: usize| catalog_text[..byte].matches('\n').count();
    for entry in entries {
        let referred = match entry.section {
            Section::Libraries | Section::Plugins => entry
                .version_ref
                .as_ref()
                .map(|name| vec![(Section::Versions, name.clone())]),
            Section::Bundles => Some(
                entry
                    .members
                    .iter()
                    .map(|member| (Section::Libraries, member.clone()))
                    .collect(),
            ),
            Section::Versions => None,
        };
        for key in referred.into_iter().flatten() {
            let line = line_of(entry.range.start);
            let text = lines.get(line).copied().unwrap_or("");
            let (start, end) = text
                .find(&format!("\"{}\"", key.1))
                .map(|at| (column(text, at + 1), column(text, at + 1 + key.1.len())))
                .unwrap_or((0, 0));
            found.entry(key).or_default().push(Use {
                file: catalog.to_owned(),
                line: line as u32,
                start,
                end,
            });
        }
    }
    found
}

/// The build's scripts: every `*.gradle.kts` and `*.gradle` under `root`,
/// past build output.
fn scripts(root: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if !matches!(
                        name.as_str(),
                        "build" | ".gradle" | ".git" | ".idea" | ".kotlin" | "node_modules"
                    ) && !name.starts_with('.')
                    {
                        folders.push(path);
                    }
                }
                Ok(kind) if kind.is_file() => {
                    let script = name.ends_with(".gradle.kts")
                        || name.ends_with(".gradle")
                        // Convention plugins in build-logic.
                        || name.ends_with(".kt") && path.components().any(|c| c.as_os_str() == "build-logic");
                    if script && let Ok(text) = std::fs::read_to_string(&path) {
                        found.push((path, text));
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// A version's parts, to compare: numbers as numbers.
fn version_key(version: &str) -> Vec<(u64, String)> {
    version
        .split(['.', '-', '+'])
        .map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            (digits.parse().unwrap_or(0), part[digits.len()..].to_lowercase())
        })
        .collect()
}

/// Whether a version is a pre-release (alpha, beta, rc, dev, snapshot, eap,
/// milestone).
pub fn is_unstable(version: &str) -> bool {
    let version = version.to_lowercase();
    ["alpha", "beta", "rc", "dev", "snapshot", "eap", "preview", "-m", "pre"]
        .iter()
        .any(|word| version.contains(word))
}

/// Whether `a` is a later version than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    let (a_key, b_key) = (version_key(a), version_key(b));
    for (x, y) in a_key.iter().zip(&b_key) {
        if x.0 != y.0 {
            return x.0 > y.0;
        }
        if x.1 != y.1 {
            // A suffix (`-rc01`) comes before none.
            return match (x.1.is_empty(), y.1.is_empty()) {
                (true, false) => true,
                (false, true) => false,
                _ => x.1 > y.1,
            };
        }
    }
    // `1.0.1` after `1.0`; `1.0` after `1.0-rc`.
    match a_key.len().cmp(&b_key.len()) {
        std::cmp::Ordering::Greater => a_key[b_key.len()..].iter().any(|part| part.1.is_empty()),
        std::cmp::Ordering::Less => !b_key[a_key.len()..].iter().any(|part| part.1.is_empty()),
        std::cmp::Ordering::Equal => false,
    }
}

/// The newest of `versions` to suggest over `current`: stable ones only,
/// unless `current` is a pre-release itself.
pub fn latest<'a>(current: &str, versions: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let unstable_ok = is_unstable(current);
    versions
        .into_iter()
        .filter(|version| unstable_ok || !is_unstable(version))
        .fold(None::<&str>, |best, version| match best {
            Some(best) if !newer(version, best) => Some(best),
            _ => Some(version),
        })
        .filter(|best| newer(best, current))
        .map(str::to_owned)
}

/// The versions in a `maven-metadata.xml`.
pub fn metadata_versions(xml: &str) -> Vec<String> {
    xml.split("<version>")
        .skip(1)
        .filter_map(|part| part.split("</version>").next())
        .map(|version| version.trim().to_owned())
        .collect()
}

/// Where a library's (or a plugin's) published versions are listed.
fn metadata_urls(section: Section, coordinates: &str) -> Vec<String> {
    match section {
        Section::Plugins => {
            let path = coordinates.replace('.', "/");
            vec![format!(
                "https://plugins.gradle.org/m2/{path}/{coordinates}.gradle.plugin/maven-metadata.xml"
            )]
        }
        _ => {
            let Some((group, name)) = coordinates.split_once(':') else {
                return Vec::new();
            };
            let path = format!("{}/{name}/maven-metadata.xml", group.replace('.', "/"));
            let google = format!("https://dl.google.com/dl/android/maven2/{path}");
            let central = format!("https://repo1.maven.org/maven2/{path}");
            if group.starts_with("androidx") || group.starts_with("com.android") || group.starts_with("com.google.android") {
                vec![google, central]
            } else {
                vec![central, google]
            }
        }
    }
}

/// Every published version of each of `wanted` (`(section, coordinates)`),
/// asked of the repositories: blocking, from a worker.
fn fetch(wanted: Vec<(Section, String)>) -> HashMap<String, Vec<String>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .into();
    let mut found = HashMap::new();
    for (section, coordinates) in wanted {
        for url in metadata_urls(section, &coordinates) {
            let Ok(mut response) = agent.get(&url).call() else {
                continue;
            };
            let Ok(text) = response.body_mut().read_to_string() else {
                continue;
            };
            let versions = metadata_versions(&text);
            if !versions.is_empty() {
                found.insert(coordinates.clone(), versions);
                break;
            }
        }
    }
    found
}

/// What's known of the open catalogs.
#[derive(Resource, Default)]
struct Catalogs(HashMap<PathBuf, CatalogState>);

#[derive(Default)]
struct CatalogState {
    uses: Arc<HashMap<(Section, String), Vec<Use>>>,
    scanning: Option<ManagedTask<HashMap<(Section, String), Vec<Use>>>>,
    scanned_at: Option<Instant>,
    /// Published versions, by coordinates; asked once.
    published: Arc<HashMap<String, Vec<String>>>,
    fetching: Option<ManagedTask<HashMap<String, Vec<String>>>>,
    fetched: bool,
    /// What the shown diagnostics were made of: the document's revision,
    /// and whether uses and versions were known.
    shown: Option<(u64, usize, usize)>,
}

/// The open catalogs (in the build): their uses read now and then, their
/// versions asked once, and their diagnostics kept up to date.
fn follow_catalogs(world: &mut World) {
    let Some(root) = world.resource::<RunTargets>().root().map(Path::to_owned) else {
        return;
    };
    let documents: Vec<DocumentId> = world
        .query_filtered::<&DocumentReference, With<EditorPanel>>()
        .iter(world)
        .map(|reference| reference.document())
        .collect();
    for document in documents {
        let Some(file) = world.bedtime().document_file(document) else {
            continue;
        };
        if !is_catalog(&file) {
            continue;
        }
        let Ok(info) = world.bedtime().inspect_document(document) else {
            continue;
        };
        let workbench = world.bedtime();
        let Some(text) = workbench
            .cast_document::<TextBuffer>(document)
            .and_then(|handle| workbench.read_document(handle).map(|text| text.to_string()))
            .ok()
        else {
            continue;
        };
        let entries = parse(&text);
        // Finished work.
        let mut catalogs = world.resource_mut::<Catalogs>();
        let state = catalogs.0.entry(file.clone()).or_default();
        if let Some(uses) = state.scanning.as_ref().and_then(|task| task.try_recv().ok()) {
            state.uses = Arc::new(uses);
            state.scanning = None;
        }
        if let Some(published) = state.fetching.as_ref().and_then(|task| task.try_recv().ok()) {
            state.published = Arc::new(published);
            state.fetching = None;
        }
        let scan = state.scanning.is_none()
            && state.scanned_at.is_none_or(|at| at.elapsed() > RESCAN);
        let fetch_now = !state.fetched;
        // New work.
        if scan {
            let (root, catalog, text, entries) = (root.clone(), file.clone(), text.clone(), entries.clone());
            let task = world.resource_mut::<ManagedWork>().spawn_task(
                None,
                "Find the version catalog's uses",
                move |_| uses(&entries, &scripts(&root), &catalog, &text),
            );
            let mut catalogs = world.resource_mut::<Catalogs>();
            let state = catalogs.0.get_mut(&file).unwrap();
            state.scanned_at = Some(Instant::now());
            state.scanning = task.ok();
        }
        if fetch_now {
            let wanted: Vec<(Section, String)> = entries
                .iter()
                .filter(|entry| entry.version.is_some() || entry.version_ref.is_some())
                .filter_map(|entry| Some((entry.section, entry.coordinates.clone()?)))
                .collect();
            let task = world.resource_mut::<ManagedWork>().spawn_task(
                None,
                "Look for newer versions in the version catalog",
                move |_| fetch(wanted),
            );
            let mut catalogs = world.resource_mut::<Catalogs>();
            let state = catalogs.0.get_mut(&file).unwrap();
            state.fetched = true;
            state.fetching = task.ok();
        }
        // Diagnostics, when anything they're made of changed.
        let catalogs = world.resource::<Catalogs>();
        let state = &catalogs.0[&file];
        let key = (
            info.revision,
            Arc::as_ptr(&state.uses) as usize,
            Arc::as_ptr(&state.published) as usize,
        );
        if state.shown == Some(key) {
            continue;
        }
        let items = diagnostics(&entries, &state.uses, &state.published, state.scanned_at.is_some() && state.scanning.is_none());
        let report = Arc::new(Diagnostics::new(info.revision, true, items));
        world.entity_mut(document.entity()).insert(LintDiagnostics::new(report));
        world.resource_mut::<Catalogs>().0.get_mut(&file).unwrap().shown = Some(key);
    }
}

/// A catalog's diagnostics: unused entries (once uses are known), and
/// versions with a newer release.
fn diagnostics(
    entries: &[Entry],
    uses: &HashMap<(Section, String), Vec<Use>>,
    published: &HashMap<String, Vec<String>>,
    uses_known: bool,
) -> Vec<Diagnostic> {
    let mut items = Vec::new();
    if uses_known {
        for entry in entries {
            if !entry.quiet && !uses.contains_key(&(entry.section, entry.alias.clone())) {
                items.push(Diagnostic {
                    range: entry.range.clone(),
                    severity: DiagnosticSeverity::Hint,
                    message: format!("Unused: no build script uses {}", entry.accessor()).into(),
                    unnecessary: false,
                    deprecated: false,
                });
            }
        }
    }
    // Newer versions: at a library's own version, or at the [versions]
    // entry it refers to (once per entry, naming what uses it).
    let versions: HashMap<&str, &Entry> = entries
        .iter()
        .filter(|entry| entry.section == Section::Versions)
        .map(|entry| (entry.alias.as_str(), entry))
        .collect();
    let mut by_version: HashMap<&str, Vec<(String, String)>> = HashMap::new();
    for entry in entries {
        let Some(coordinates) = &entry.coordinates else {
            continue;
        };
        let Some(versions_published) = published.get(coordinates) else {
            continue;
        };
        if let Some((current, range)) = &entry.version {
            if let Some(newest) = latest(current, versions_published.iter().map(String::as_str)) {
                items.push(Diagnostic {
                    range: range.clone(),
                    severity: DiagnosticSeverity::Warning,
                    message: format!("A newer version of {coordinates} is available: {newest}").into(),
                    unnecessary: false,
                    deprecated: false,
                });
            }
        } else if let Some(name) = &entry.version_ref
            && let Some(version) = versions.get(name.as_str())
            && let Some((current, _)) = &version.version
            && let Some(newest) = latest(current, versions_published.iter().map(String::as_str))
        {
            by_version
                .entry(version.alias.as_str())
                .or_default()
                .push((coordinates.clone(), newest));
        }
    }
    for (name, newer) in by_version {
        let Some((_, range)) = &versions[name].version else {
            continue;
        };
        let lines: Vec<String> = newer
            .iter()
            .map(|(coordinates, newest)| format!("{coordinates}: {newest}"))
            .collect();
        items.push(Diagnostic {
            range: range.clone(),
            severity: DiagnosticSeverity::Warning,
            message: format!("A newer version is available:\n{}", lines.join("\n")).into(),
            unnecessary: false,
            deprecated: false,
        });
    }
    items
}

/// Cmd/Ctrl-click on a catalog entry: where it's used.
fn clicked(world: &mut World, mut cursor: Local<MessageCursor<SymbolClicked>>) {
    let clicks: Vec<SymbolClicked> = cursor
        .read(world.resource::<Messages<SymbolClicked>>())
        .cloned()
        .collect();
    for click in clicks {
        if !is_catalog(&click.file) {
            script_clicked(world, &click);
            continue;
        }
        debug!("version catalog: clicked at {} of {}", click.byte, click.file.display());
        let Some(document) = world.get::<DocumentReference>(click.panel).map(|r| r.document()) else {
            continue;
        };
        let workbench = world.bedtime();
        let Some(text) = workbench
            .cast_document::<TextBuffer>(document)
            .and_then(|handle| workbench.read_document(handle).map(|text| text.to_string()))
            .ok()
        else {
            continue;
        };
        let entries = parse(&text);
        // On a `version.ref`'s value, or a bundle's member: to its entry.
        if let Some(target) = referred_at(&entries, &text, click.byte) {
            open_at(world, &click.file, &text, target.range.start);
            continue;
        }
        // On the alias, or anywhere on its line.
        let line_start = text[..click.byte.min(text.len())].rfind('\n').map_or(0, |at| at + 1);
        let line_end = text[line_start..].find('\n').map_or(text.len(), |at| line_start + at);
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.range.start >= line_start && entry.range.start < line_end)
        else {
            continue;
        };
        let uses = world
            .resource::<Catalogs>()
            .0
            .get(&click.file)
            .and_then(|state| state.uses.get(&(entry.section, entry.alias.clone())).cloned())
            .unwrap_or_default();
        let places = uses
            .into_iter()
            .map(|place| (place.file, place.line, place.start, place.end))
            .collect();
        bedtime_code::lsp::show_places(world, click.panel, &entry.accessor(), places);
    }
}

/// The entry a click in the catalog refers to: a `version.ref`'s version, a
/// bundle member's library.
fn referred_at<'a>(entries: &'a [Entry], text: &str, byte: usize) -> Option<&'a Entry> {
    let line_start = text[..byte.min(text.len())].rfind('\n').map_or(0, |at| at + 1);
    let line_end = text[line_start..].find('\n').map_or(text.len(), |at| line_start + at);
    let line = &text[line_start..line_end];
    let entry = entries
        .iter()
        .find(|entry| entry.range.start >= line_start && entry.range.start < line_end)?;
    // The quoted value the click is in.
    let at = byte - line_start;
    let open = line[..at].rfind('"')?;
    let close = at + line[at..].find('"')?;
    let value = &line[open + 1..close];
    if entry.version_ref.as_deref() == Some(value) {
        return entries
            .iter()
            .find(|e| e.section == Section::Versions && e.alias == value);
    }
    if entry.members.iter().any(|member| member == value) {
        return entries
            .iter()
            .find(|e| e.section == Section::Libraries && e.alias == value);
    }
    None
}

/// Open `file` with the caret at byte `byte` of `text`.
fn open_at(world: &mut World, file: &Path, text: &str, byte: usize) {
    let line = text[..byte].matches('\n').count() as u32;
    let line_start = text[..byte].rfind('\n').map_or(0, |at| at + 1);
    let column = text[line_start..byte].encode_utf16().count() as u32;
    let options = bedtime_workbench::PathOptions {
        line: Some((line, column)),
        ..default()
    };
    if let Err(error) = world.bedtime_mut().open_path(file, options) {
        world
            .bedtime_mut()
            .notify(bedtime_workbench::Notification::warning(error));
    }
}

/// Cmd/Ctrl-click on a script's accessor: `libs.x` to its catalog entry,
/// `projects.x` to the project's build script.
fn script_clicked(world: &mut World, click: &SymbolClicked) {
    let Some(document) = world.get::<DocumentReference>(click.panel).map(|r| r.document()) else {
        return;
    };
    let workbench = world.bedtime();
    let Some(text) = workbench
        .cast_document::<TextBuffer>(document)
        .and_then(|handle| workbench.read_document(handle).cloned())
        .ok()
    else {
        return;
    };
    let Some((token, _)) = accessor_at(&text, click.byte) else {
        return;
    };
    let Some(root) = build_root(&click.file) else {
        return;
    };
    if token.starts_with("projects.") {
        let settings = ["settings.gradle.kts", "settings.gradle"]
            .iter()
            .find_map(|name| std::fs::read_to_string(root.join(name)).ok())
            .unwrap_or_default();
        // The longest project the accessor names.
        let project = included_projects(&settings)
            .into_iter()
            .filter(|path| {
                let accessor = format!("projects.{}", project_accessor(path));
                token == accessor || token.starts_with(&format!("{accessor}."))
            })
            .max_by_key(String::len);
        if let Some(project) = project {
            let folder = project
                .split(':')
                .filter(|part| !part.is_empty())
                .fold(root.clone(), |folder, part| folder.join(part));
            let script = ["build.gradle.kts", "build.gradle"]
                .iter()
                .map(|name| folder.join(name))
                .find(|path| path.is_file());
            if let Some(script) = script {
                let _ = world.bedtime_mut().open_path(&script, default());
            }
        }
        return;
    }
    let catalog = root.join("gradle").join("libs.versions.toml");
    let Ok(catalog_text) = std::fs::read_to_string(&catalog) else {
        return;
    };
    let entries = parse(&catalog_text);
    // The entry the accessor names (the longest: `libs.versions.x.get()`).
    let entry = entries
        .iter()
        .filter(|entry| {
            let accessor = entry.accessor();
            token == accessor || token.starts_with(&format!("{accessor}."))
        })
        .max_by_key(|entry| entry.accessor().len());
    if let Some(entry) = entry {
        open_at(world, &catalog, &catalog_text, entry.range.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_leads_to_its_entry() {
        let entries = parse(CATALOG);
        let at = |needle: &str, offset: usize| CATALOG.find(needle).unwrap() + offset;
        let version = referred_at(&entries, CATALOG, at("version.ref = \"androidx-core\"", 16)).unwrap();
        assert_eq!(version.alias, "androidx-core");
        assert_eq!(version.section, Section::Versions);
        let member = referred_at(&entries, CATALOG, at("\"okio\"]", 2)).unwrap();
        assert_eq!(member.alias, "okio");
        assert!(referred_at(&entries, CATALOG, at("androidx-core-ktx =", 3)).is_none());
        let text = TextBuffer::from("    implementation(libs.androidx.core.ktx)\n");
        let (token, _) = accessor_at(&text, 27).unwrap();
        assert_eq!(token, "libs.androidx.core.ktx");
        assert!(claims_click(Path::new("/b/app/build.gradle.kts"), Some((&text, 27))));
        assert!(!claims_click(Path::new("/b/app/build.gradle.kts"), Some((&text, 6))));
    }

    const CATALOG: &str = "[versions]\nagp = \"9.4.0\"\nandroidx-core = \"1.19.0\" # core\n\n[libraries]\nandroidx-core-ktx = { module = \"androidx.core:core-ktx\", version.ref = \"androidx-core\" }\nokio = \"com.squareup.okio:okio:3.9.0\"\nunused-thing = { group = \"a.b\", name = \"thing\", version = \"1.0\" }\n\n[bundles]\ncore = [\"androidx-core-ktx\", \"okio\"]\n\n[plugins]\nandroid-application = { id = \"com.android.application\", version.ref = \"agp\" }\n";

    #[test]
    fn a_catalogs_entries_are_read() {
        let entries = parse(CATALOG);
        let by = |alias: &str| entries.iter().find(|e| e.alias == alias).unwrap();
        assert_eq!(by("agp").version.as_ref().unwrap().0, "9.4.0");
        assert_eq!(&CATALOG[by("agp").version.as_ref().unwrap().1.clone()], "9.4.0");
        assert_eq!(&CATALOG[by("androidx-core").range.clone()], "androidx-core");
        let core = by("androidx-core-ktx");
        assert_eq!(core.coordinates.as_deref(), Some("androidx.core:core-ktx"));
        assert_eq!(core.version_ref.as_deref(), Some("androidx-core"));
        assert_eq!(core.accessor(), "libs.androidx.core.ktx");
        let okio = by("okio");
        assert_eq!(okio.coordinates.as_deref(), Some("com.squareup.okio:okio"));
        assert_eq!(&CATALOG[okio.version.as_ref().unwrap().1.clone()], "3.9.0");
        assert_eq!(by("unused-thing").coordinates.as_deref(), Some("a.b:thing"));
        assert_eq!(by("core").members, ["androidx-core-ktx", "okio"]);
        let plugin = by("android-application");
        assert_eq!(plugin.coordinates.as_deref(), Some("com.android.application"));
        assert_eq!(plugin.accessor(), "libs.plugins.android.application");
    }

    #[test]
    fn uses_are_whole_accessors_lookups_and_the_catalogs_own_refs() {
        let entries = parse(CATALOG);
        let scripts = vec![(
            PathBuf::from("/b/app/build.gradle.kts"),
            "plugins { alias(libs.plugins.android.application) }\ndependencies {\n    implementation(libs.androidx.core.ktx)\n    implementation(libs.findLibrary(\"okio\").get())\n}\n".to_owned(),
        )];
        let found = uses(&entries, &scripts, Path::new("/b/gradle/libs.versions.toml"), CATALOG);
        let used = |section, alias: &str| found.contains_key(&(section, alias.to_owned()));
        assert!(used(Section::Plugins, "android-application"));
        assert!(used(Section::Libraries, "androidx-core-ktx"));
        assert!(used(Section::Libraries, "okio"));
        // Referred to by the catalog itself.
        assert!(used(Section::Versions, "agp"));
        assert!(used(Section::Versions, "androidx-core"));
        assert!(!used(Section::Libraries, "unused-thing"));
        assert!(!used(Section::Bundles, "core"));
        let ktx = &found[&(Section::Libraries, "androidx-core-ktx".to_owned())];
        assert!(ktx.iter().any(|u| u.line == 2 && u.start == 19 && u.end == 41));
    }

    #[test]
    fn projects_are_reached_as_gradle_names_them() {
        assert_eq!(project_accessor(":feature:album-api"), "feature.albumApi");
        assert_eq!(
            included_projects("include(\":app\", \":feature:album:impl\")\n// include(\":gone\")\nincludeBuild(\"build-logic\")\n"),
            [":app", ":feature", ":feature:album", ":feature:album:impl"]
        );
    }

    #[test]
    fn a_scripts_accessors_complete_from_the_catalog() {
        let root = std::env::temp_dir().join(format!("bedtime-catalog-{}", std::process::id()));
        std::fs::create_dir_all(root.join("gradle")).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "include(\":app\")\n").unwrap();
        std::fs::write(root.join("gradle").join("libs.versions.toml"), CATALOG).unwrap();
        let script = root.join("app").join("build.gradle.kts");
        let text = bedtime_code::editor::TextBuffer::from("dependencies {\n    implementation(libs.androidx.co\n}\n");
        let byte = "dependencies {\n    implementation(libs.androidx.co".len();
        let offered = script_completions(&script, &text, byte);
        let labels: Vec<&str> = offered.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["core.ktx"]);
        assert_eq!(offered[0].description, "1.19.0");
        assert_eq!(offered[0].range, byte - 2..byte);
        let text = bedtime_code::editor::TextBuffer::from("    alias(libs.plugins.");
        let offered = script_completions(&script, &text, text.len());
        assert_eq!(offered[0].label, "android.application");
        let text = bedtime_code::editor::TextBuffer::from("    implementation(projects.");
        let offered = script_completions(&script, &text, text.len());
        assert_eq!(offered[0].label, "app");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_newest_stable_version_is_suggested() {
        assert!(newer("1.10.0", "1.9.2"));
        assert!(newer("2.0.0", "2.0.0-rc01"));
        assert!(!newer("2.0.0-rc01", "2.0.0"));
        assert!(newer("1.0.1", "1.0"));
        assert!(!newer("1.0", "1.0.0"));
        let versions = ["1.18.0", "1.19.0", "1.20.0-alpha01", "1.19.1"];
        assert_eq!(latest("1.19.0", versions), Some("1.19.1".into()));
        assert_eq!(latest("1.20.0-alpha01", versions), None);
        assert_eq!(latest("1.19.1", versions), None);
        assert_eq!(latest("2.3.0-alpha.4", ["2.3.0-alpha.5", "2.2.0"]), Some("2.3.0-alpha.5".into()));
        assert_eq!(
            metadata_versions("<metadata><versioning><versions><version>1.0</version><version>1.1</version></versions></versioning></metadata>"),
            ["1.0", "1.1"]
        );
    }
}
