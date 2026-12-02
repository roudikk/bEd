//! What crates.io knows of crates: their versions and features, and names
//! for a search. Read first from Cargo's own cache of the index (every
//! crate a build here has resolved, offline and at once), then from
//! crates.io's sparse index; searched with crates.io's API. All of it on
//! threads: asking never waits, and what's found later is announced
//! (`generation` moves on, open completion lists are asked again).
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A crate's releases, newest first.
#[derive(Clone, Debug, Default)]
pub struct Crate {
    pub releases: Vec<Release>,
    /// Read from crates.io now (else from Cargo's cache, maybe old).
    pub fresh: bool,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub num: String,
    pub version: Option<semver::Version>,
    pub yanked: bool,
    /// Its features and what each enables.
    pub features: BTreeMap<String, Vec<String>>,
    /// Its optional dependencies: features of their own unless a feature
    /// names them as `dep:name`.
    pub optional: Vec<String>,
    pub rust_version: Option<String>,
}

impl Crate {
    /// The newest release that isn't yanked or a pre-release.
    pub fn latest(&self) -> Option<&Release> {
        self.releases
            .iter()
            .find(|r| !r.yanked && r.version.as_ref().is_some_and(|v| v.pre.is_empty()))
            .or_else(|| self.releases.iter().find(|r| !r.yanked))
    }

    /// The newest release `requirement` (as Cargo reads one) takes.
    pub fn matching(&self, requirement: &str) -> Option<&Release> {
        let requirement = parse_requirement(requirement)?;
        let pre_ok = |r: &Release| r.version.as_ref().is_some_and(|v| requirement.matches(v));
        self.releases.iter().find(|r| !r.yanked && pre_ok(r))
    }

    /// Whether `requirement` takes any release, yanked or not.
    pub fn matches_any(&self, requirement: &str) -> bool {
        let Some(requirement) = parse_requirement(requirement) else {
            return true;
        };
        self.releases
            .iter()
            .any(|r| r.version.as_ref().is_some_and(|v| requirement.matches(v)))
    }
}

/// A requirement as Cargo reads it: a bare `1.2` is `^1.2`.
pub fn parse_requirement(text: &str) -> Option<semver::VersionReq> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    semver::VersionReq::parse(text).ok()
}

impl Release {
    /// Every feature it offers: its own, and its optional dependencies not
    /// hidden behind `dep:`.
    pub fn all_features(&self) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> =
            self.features.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let hidden = |name: &str| {
            self.features
                .values()
                .flatten()
                .any(|enabled| enabled.strip_prefix("dep:") == Some(name))
        };
        for dependency in &self.optional {
            if !self.features.contains_key(dependency) && !hidden(dependency) {
                out.push((dependency.clone(), vec![format!("dep:{dependency}")]));
            }
        }
        out.sort_by(|a, b| (a.0 != "default", &a.0).cmp(&(b.0 != "default", &b.0)));
        out
    }

    pub fn has_feature(&self, name: &str) -> bool {
        self.all_features().iter().any(|(feature, _)| feature == name)
    }
}

/// A crate found by a search.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub version: String,
    pub description: String,
}

enum Lookup {
    Pending,
    Known(Arc<Crate>),
    /// crates.io has no such crate.
    Missing,
    /// Couldn't ask (offline): asked again after a while.
    Failed(Instant),
}

#[derive(Default)]
struct State {
    crates: HashMap<String, Lookup>,
    searches: HashMap<String, Option<Arc<Vec<Found>>>>,
    /// A search running, and the one wanted after it.
    searching: bool,
    wanted_search: Option<String>,
    descriptions: HashMap<String, String>,
    local_names: Option<Arc<Vec<String>>>,
    listing_names: bool,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Moves on whenever something new is known.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// How to wake the app when something's found.
pub fn set_waker(wake: Arc<dyn Fn() + Send + Sync>) {
    state().lock().unwrap().wake = Some(wake);
}

fn announce() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    bedtime_code::lsp::anchored_changed();
    let wake = state().lock().unwrap().wake.clone();
    if let Some(wake) = wake {
        wake();
    }
}

/// crates.io treats `-` and `_` alike, and case.
pub fn normalized(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

/// What's known of `name`: `None` while it's being found (asked for now if
/// it wasn't), or when crates.io has no such crate (`missing`).
pub fn lookup(name: &str) -> Option<Arc<Crate>> {
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
        return None;
    }
    let key = name.to_ascii_lowercase();
    let mut state = state().lock().unwrap();
    match state.crates.get(&key) {
        Some(Lookup::Known(known)) => return Some(known.clone()),
        Some(Lookup::Pending | Lookup::Missing) => return None,
        Some(Lookup::Failed(at)) if at.elapsed() < Duration::from_secs(60) => return None,
        _ => {}
    }
    state.crates.insert(key.clone(), Lookup::Pending);
    drop(state);
    std::thread::spawn(move || fetch_crate(key));
    None
}

/// Whether crates.io said it has no crate `name`.
pub fn missing(name: &str) -> bool {
    matches!(state().lock().unwrap().crates.get(&name.to_ascii_lowercase()), Some(Lookup::Missing))
}

/// A crate's description, if a search has brought it.
pub fn description(name: &str) -> Option<String> {
    state().lock().unwrap().descriptions.get(&normalized(name)).cloned()
}

/// Where the index keeps `name` (crates.io's layout, Cargo's cache's too).
fn index_path(name: &str) -> String {
    match name.len() {
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    }
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(|h| PathBuf::from(h).join(".cargo")))
}

/// Cargo's caches of crates.io's index (`registry/index/index.crates.io-*/.cache`).
fn cache_folders() -> Vec<PathBuf> {
    let Some(home) = cargo_home() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(home.join("registry").join("index")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("index.crates.io-"))
        .map(|e| e.path().join(".cache"))
        .filter(|p| p.is_dir())
        .collect()
}

/// A crate's entries in Cargo's cache: a header, then each version and its
/// JSON line, all NUL-separated.
pub fn read_cache_entry(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 5 {
        return Vec::new();
    }
    let mut parts = bytes[5..].split(|b| *b == 0);
    let _header = parts.next();
    let mut lines = Vec::new();
    while let (Some(_version), Some(json)) = (parts.next(), parts.next()) {
        if let Ok(line) = std::str::from_utf8(json) {
            lines.push(line.to_owned());
        }
    }
    lines
}

/// A crate's releases from index lines (one JSON object per release).
pub fn releases(lines: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    for line in lines {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line.as_ref()) else {
            continue;
        };
        let Some(num) = value["vers"].as_str() else { continue };
        let mut features: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for key in ["features", "features2"] {
            if let Some(map) = value[key].as_object() {
                for (name, enabled) in map {
                    let list = enabled
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                        .unwrap_or_default();
                    features.insert(name.clone(), list);
                }
            }
        }
        let optional = value["deps"]
            .as_array()
            .map(|deps| {
                deps.iter()
                    .filter(|d| d["optional"].as_bool() == Some(true) && d["kind"].as_str() != Some("dev"))
                    .filter_map(|d| d["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        out.push(Release {
            num: num.to_owned(),
            version: semver::Version::parse(num).ok(),
            yanked: value["yanked"].as_bool().unwrap_or(false),
            features,
            optional,
            rust_version: value["rust_version"].as_str().map(str::to_owned),
        });
    }
    out.sort_by(|a, b| match (&a.version, &b.version) {
        (Some(x), Some(y)) => y.cmp(x),
        _ => b.num.cmp(&a.num),
    });
    out.dedup_by(|a, b| a.num == b.num);
    out
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent("bEd code editor (Cargo.toml completions)")
        .http_status_as_error(false)
        .build()
        .into()
}

fn fetch_crate(key: String) {
    // Cargo's cache: at once, offline.
    for folder in cache_folders() {
        if let Ok(bytes) = std::fs::read(folder.join(index_path(&key))) {
            let found = releases(read_cache_entry(&bytes));
            if !found.is_empty() {
                state().lock().unwrap().crates.insert(key.clone(), Lookup::Known(Arc::new(Crate { releases: found, fresh: false })));
                announce();
                break;
            }
        }
    }
    // crates.io's index: what's new since.
    let url = format!("https://index.crates.io/{}", index_path(&key));
    let outcome = agent().get(&url).call();
    let lookup = match outcome {
        Ok(mut response) if response.status() == 200 => match response.body_mut().with_config().limit(64 << 20).read_to_string() {
            Ok(text) => Some(Lookup::Known(Arc::new(Crate { releases: releases(text.lines()), fresh: true }))),
            Err(_) => None,
        },
        Ok(response) if matches!(response.status().as_u16(), 404 | 410 | 451) => Some(Lookup::Missing),
        _ => None,
    };
    let mut state = state().lock().unwrap();
    match lookup {
        Some(lookup) => {
            state.crates.insert(key, lookup);
        }
        None => {
            // Offline: what the cache had stays; else asked again later.
            if !matches!(state.crates.get(&key), Some(Lookup::Known(_))) {
                state.crates.insert(key, Lookup::Failed(Instant::now()));
            }
        }
    }
    drop(state);
    announce();
}

/// Crates whose names start with `typed`: those in Cargo's cache, and
/// crates.io's search (asked now if it wasn't). Best first.
pub fn search(typed: &str) -> Vec<Found> {
    let query = typed.to_ascii_lowercase();
    let mut out: Vec<Found> = Vec::new();
    {
        let mut state = state().lock().unwrap();
        // The search's own results: for this query, else the longest
        // earlier one it extends (filtered as typed).
        let mut best: Option<Arc<Vec<Found>>> = None;
        for cut in (1..=query.len()).rev() {
            if !query.is_char_boundary(cut) {
                continue;
            }
            if let Some(Some(found)) = state.searches.get(&query[..cut]) {
                best = Some(found.clone());
                break;
            }
        }
        if let Some(found) = best {
            out.extend(found.iter().cloned());
        }
        if query.len() >= 2 && !state.searches.contains_key(&query) {
            if state.searching {
                state.wanted_search = Some(query.clone());
            } else {
                state.searching = true;
                state.searches.insert(query.clone(), None);
                let q = query.clone();
                std::thread::spawn(move || run_search(q));
            }
        }
        if state.local_names.is_none() && !state.listing_names {
            state.listing_names = true;
            std::thread::spawn(list_local_names);
        }
        if let Some(names) = &state.local_names {
            let norm = normalized(&query);
            for name in names.iter().filter(|n| normalized(n).starts_with(&norm)).take(200) {
                if !out.iter().any(|f| normalized(&f.name) == normalized(name)) {
                    out.push(Found { name: name.clone(), version: String::new(), description: String::new() });
                }
            }
        }
    }
    // An exact name first, then names that start with what's typed, then
    // the rest (in the search's order: crates.io's relevance).
    let norm = normalized(&query);
    out.sort_by_key(|f| {
        let n = normalized(&f.name);
        if n == norm {
            0
        } else if n.starts_with(&norm) {
            1
        } else {
            2
        }
    });
    out
}

fn run_search(mut query: String) {
    loop {
        let url = format!("https://crates.io/api/v1/crates?q={query}&per_page=30");
        let found = agent()
            .get(&url)
            .call()
            .ok()
            .filter(|r| r.status() == 200)
            .and_then(|mut r| r.body_mut().read_to_string().ok())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .map(|json| {
                json["crates"]
                    .as_array()
                    .map(|crates| {
                        crates
                            .iter()
                            .filter_map(|c| {
                                Some(Found {
                                    name: c["name"].as_str()?.to_owned(),
                                    version: c["max_stable_version"]
                                        .as_str()
                                        .or_else(|| c["max_version"].as_str())
                                        .unwrap_or("")
                                        .to_owned(),
                                    description: c["description"].as_str().unwrap_or("").trim().to_owned(),
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            });
        let next = {
            let mut state = state().lock().unwrap();
            match found {
                Some(found) => {
                    for f in &found {
                        if !f.description.is_empty() {
                            state.descriptions.insert(normalized(&f.name), f.description.clone());
                        }
                    }
                    state.searches.insert(query.clone(), Some(Arc::new(found)));
                }
                // Asked again when typed again.
                None => {
                    state.searches.remove(&query);
                }
            }
            let next = state.wanted_search.take().filter(|q| !state.searches.contains_key(q));
            match &next {
                Some(q) => {
                    state.searches.insert(q.clone(), None);
                }
                None => state.searching = false,
            }
            next
        };
        announce();
        match next {
            Some(q) => {
                // crates.io asks for at most one request a second.
                std::thread::sleep(Duration::from_millis(1000));
                query = q;
            }
            None => break,
        }
    }
}

fn list_local_names() {
    let mut names = Vec::new();
    for folder in cache_folders() {
        let mut stack = vec![folder];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                match entry.file_type() {
                    Ok(t) if t.is_dir() => stack.push(entry.path()),
                    Ok(t) if t.is_file() => names.push(entry.file_name().to_string_lossy().into_owned()),
                    _ => {}
                }
            }
        }
    }
    names.sort();
    names.dedup();
    let mut state = state().lock().unwrap();
    state.local_names = Some(Arc::new(names));
    state.listing_names = false;
    drop(state);
    announce();
}

#[cfg(test)]
pub(crate) fn insert_for_test(name: &str, lines: &[&str]) {
    state()
        .lock()
        .unwrap()
        .crates
        .insert(name.to_owned(), Lookup::Known(Arc::new(Crate { releases: releases(lines), fresh: true })));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cargos_cache_and_index_lines() {
        let line1 = r#"{"name":"x","vers":"1.0.0","deps":[{"name":"serde","optional":true,"kind":"normal"}],"features":{"default":["std"],"std":[]},"yanked":false}"#;
        let line2 = r#"{"name":"x","vers":"1.1.0","deps":[{"name":"serde","optional":true,"kind":"normal"},{"name":"rayon","optional":true,"kind":"normal"}],"features":{"default":["std"],"std":[]},"features2":{"par":["dep:rayon"]},"yanked":false}"#;
        let line3 = r#"{"name":"x","vers":"2.0.0-rc.1","deps":[],"features":{},"yanked":false}"#;
        let line4 = r#"{"name":"x","vers":"1.2.0","deps":[],"features":{},"yanked":true}"#;
        let mut bytes = vec![3u8, 2, 0, 0, 0];
        bytes.extend_from_slice(b"etag: \"abc\"\0");
        for (v, l) in [("1.0.0", line1), ("1.1.0", line2), ("2.0.0-rc.1", line3), ("1.2.0", line4)] {
            bytes.extend_from_slice(v.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(l.as_bytes());
            bytes.push(0);
        }
        let krate = Crate { releases: releases(read_cache_entry(&bytes)), fresh: false };
        let nums: Vec<&str> = krate.releases.iter().map(|r| r.num.as_str()).collect();
        assert_eq!(nums, ["2.0.0-rc.1", "1.2.0", "1.1.0", "1.0.0"]);
        assert_eq!(krate.latest().unwrap().num, "1.1.0");
        assert_eq!(krate.matching("1").unwrap().num, "1.1.0");
        assert_eq!(krate.matching("=1.0.0").unwrap().num, "1.0.0");
        assert!(krate.matching("3").is_none());
        assert!(krate.matches_any("1.2"));
        let features: Vec<String> = krate.matching("1").unwrap().all_features().into_iter().map(|f| f.0).collect();
        // `rayon` is behind `dep:`, `serde` an implicit feature.
        assert_eq!(features, ["default", "par", "serde", "std"]);
    }
}
