//! What was changed in the running game, and saving it: each change is
//! written into the Rust code it came from, where that code writes it down
//! (see `source`), or reverted.
use crate::{
    BevyEditor, Step,
    inspector::Target,
    session::{Level, Line, Pending, Source},
    source::{self, Site},
    transform_message,
};
use serde_json::{Value, json};
use std::time::Instant;

#[derive(Clone, Debug)]
pub enum Kind {
    /// A field of a component, resource or asset.
    Field {
        target: Target,
        ty: String,
        path: String,
    },
    /// Where an entity is: its whole `Transform`.
    Transform { entity: u64 },
}

#[derive(Clone, Debug)]
pub struct Change {
    pub key: String,
    /// Whose it is: the entity, resource or asset.
    pub owner: String,
    /// What: `Spinner.speed`.
    pub what: String,
    pub old: Value,
    pub new: Value,
    pub kind: Kind,
    /// Messages that put it back as it was.
    revert: Vec<Value>,
}

/// `a::b::Type<c::D>` → `Type`.
pub fn short_type(path: &str) -> String {
    let base = path.split('<').next().unwrap_or(path);
    base.rsplit("::").next().unwrap_or(base).to_string()
}

fn is_transform(target: &Target) -> Option<u64> {
    match target {
        Target::Component { entity, component } if short_type(component) == "Transform" => {
            Some(*entity)
        }
        _ => None,
    }
}

pub fn show_value(value: &Value) -> String {
    match value {
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() != 0.0 => format!("{}", (f * 1e4).round() / 1e4),
            _ => n.to_string(),
        },
        Value::Object(map) if map.contains_key("$srgba") => {
            let c: Vec<f64> = map["$srgba"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            if c.len() >= 3 {
                format!(
                    "#{:02x}{:02x}{:02x}",
                    (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c[2].clamp(0.0, 1.0) * 255.0).round() as u8
                )
            } else {
                "colour".into()
            }
        }
        Value::Object(map) if map.contains_key("$variant") => {
            map["$variant"].as_str().unwrap_or("").to_string()
        }
        Value::Object(_) => "…".into(),
        other => other.to_string(),
    }
}

impl BevyEditor {
    fn owner(&self, target: &Target) -> String {
        match target {
            Target::Component { entity, .. } => self
                .row(*entity)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| crate::inspector::entity_label(*entity)),
            Target::Asset { ty, .. } => ty.clone(),
            Target::Resource { resource } => short_type(resource),
        }
    }

    /// This run's changes, one per field (first value, last value), in the
    /// order they were first made. Undone ones aren't here.
    pub fn changes(&self) -> Vec<Change> {
        let mut out: Vec<Change> = Vec::new();
        let push = |change: Change, out: &mut Vec<Change>| match out
            .iter_mut()
            .find(|c| c.key == change.key)
        {
            Some(existing) => {
                existing.new = change.new;
                for message in change.revert {
                    // The first value of each part is what to go back to.
                    if !existing.revert.iter().any(|m| {
                        m["edits"][0]["p"] == message["edits"][0]["p"] && m["t"] == message["t"]
                    }) {
                        existing.revert.push(message);
                    }
                }
            }
            None => out.push(change),
        };
        for step in &self.undo {
            match step {
                Step::Edit(edit) => {
                    if let Some(entity) = is_transform(&edit.target) {
                        push(
                            self.transform_change(entity, edit.message(&edit.old)),
                            &mut out,
                        );
                        continue;
                    }
                    let ty = match &edit.target {
                        Target::Component { component, .. } => short_type(component),
                        Target::Asset { ty, .. } => ty.clone(),
                        Target::Resource { resource } => short_type(resource),
                    };
                    push(
                        Change {
                            key: format!("{:?}{}", edit.target, edit.path),
                            owner: self.owner(&edit.target),
                            what: format!("{ty}{}", edit.path),
                            old: edit.old.clone(),
                            new: edit.new.clone(),
                            kind: Kind::Field {
                                target: edit.target.clone(),
                                ty,
                                path: edit.path.clone(),
                            },
                            revert: vec![edit.message(&edit.old)],
                        },
                        &mut out,
                    );
                }
                Step::Transform { entity, old, .. } => {
                    push(
                        self.transform_change(*entity, transform_message(*entity, old)),
                        &mut out,
                    );
                }
                _ => {}
            }
        }
        out
    }

    fn transform_change(&self, entity: u64, revert: Value) -> Change {
        Change {
            key: format!("transform{entity}"),
            owner: self
                .row(entity)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| crate::inspector::entity_label(entity)),
            what: "Transform".into(),
            old: Value::Null,
            new: Value::Null,
            kind: Kind::Transform { entity },
            revert: vec![revert],
        }
    }

    pub fn revert_change(&mut self, change: &Change) {
        for message in change.revert.iter().rev() {
            self.send(message.clone());
        }
        let key = change.key.clone();
        let changes_key = |step: &Step| match step {
            Step::Edit(edit) => match is_transform(&edit.target) {
                Some(entity) => format!("transform{entity}") == key,
                None => format!("{:?}{}", edit.target, edit.path) == key,
            },
            Step::Transform { entity, .. } => format!("transform{entity}") == key,
            _ => false,
        };
        self.undo.retain(|step| !changes_key(step));
        self.send(json!({"t": "refresh"}));
    }

    /// The project's Rust files. Listed once, then kept (and listed again
    /// in the background now and then, for files added since): listing a
    /// big project on every click stalls the UI.
    fn files(&mut self) -> Option<(std::path::PathBuf, Vec<std::path::PathBuf>)> {
        let root = self.project()?.root.clone();
        let mut cache = self.source_files.lock().unwrap();
        let fresh = cache.as_ref().is_some_and(|(r, _, _)| *r == root);
        if !fresh {
            let files = source::rust_files(std::slice::from_ref(&root));
            *cache = Some((root.clone(), files, Instant::now()));
        } else if cache
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() > std::time::Duration::from_secs(15))
        {
            // Stale: used as it is, and listed again for next time.
            if let Some((_, _, at)) = cache.as_mut() {
                *at = Instant::now();
            }
            let shared = self.source_files.clone();
            let again = root.clone();
            std::thread::spawn(move || {
                let files = source::rust_files(std::slice::from_ref(&again));
                *shared.lock().unwrap() = Some((again, files, Instant::now()));
            });
        }
        let files = cache
            .as_ref()
            .map(|(_, f, _)| f.clone())
            .unwrap_or_default();
        Some((root, files))
    }

    /// Said in the console and as a notification: what a code action did is
    /// seen whichever tab is showing.
    fn tell(&mut self, text: impl Into<String>, level: Level) {
        let text = text.into();
        self.notices.push((text.clone(), level));
        self.say(text, level);
    }

    fn point_at(&mut self, text: String, level: Level, site: Option<(&std::path::Path, u32)>) {
        if !text.starts_with("    ") {
            self.notices
                .push((text.lines().next().unwrap_or("").to_string(), level));
        }
        self.console.push(Line {
            text,
            level,
            source: Source::Editor,
            location: site.map(|(f, l)| (f.to_path_buf(), l, 1)),
            at: Instant::now(),
        });
    }

    /// Writes a change into the code. Says where, or why it couldn't.
    pub fn write_change(&mut self, change: &Change) {
        self.bottom_tab = crate::BottomTab::Changes;
        match &change.kind {
            Kind::Transform { entity } => {
                let Some(name) = self
                    .row(*entity)
                    .filter(|r| r.named)
                    .map(|r| r.name.clone())
                else {
                    self.tell(
                        format!(
                            "{} has no Name, so its spawn can't be found in the code",
                            change.owner
                        ),
                        Level::Warning,
                    );
                    return;
                };
                self.request(
                    json!({"t": "transform_of", "e": entity}),
                    Pending::WriteTransform {
                        name,
                        key: change.key.clone(),
                    },
                );
            }
            Kind::Field { ty, path, .. } => {
                let Some((root, files)) = self.files() else {
                    return;
                };
                let sites = source::find_field(&files, ty, path);
                let matching: Vec<Site> = sites
                    .iter()
                    .filter(|s| matches_old(&s.text, &change.old))
                    .cloned()
                    .collect();
                // The one place it's written; or, when the game has moved it
                // on since, the only place of all.
                let chosen = match (matching.len(), sites.len()) {
                    (1, _) => Some(matching[0].clone()),
                    (0, 1) => Some(sites[0].clone()),
                    _ => None,
                };
                if let Some(site) = chosen {
                    let Some(text) = replacement(&site.text, &change.new) else {
                        self.tell(
                            format!("bEd can't write {} as code yet", show_value(&change.new)),
                            Level::Warning,
                        );
                        return;
                    };
                    let line = site.line;
                    let file = site.file.clone();
                    let old = site.text.clone();
                    match source::apply(&mut [(site, text.clone())]) {
                        Ok(_) => {
                            self.point_at(
                                format!(
                                    "Wrote {}: {old} → {text} in {}:{line}",
                                    change.what,
                                    source::relative(&root, &file)
                                ),
                                Level::Info,
                                Some((&file, line)),
                            );
                            self.written.insert(written_key(change));
                        }
                        Err(error) => self.tell(
                            format!("Couldn't write {}: {error}", change.what),
                            Level::Error,
                        ),
                    }
                    return;
                }
                if sites.len() > 1 {
                    self.tell(
                        format!(
                            "{} is written in {} places; open the one to change:",
                            change.what,
                            sites.len()
                        ),
                        Level::Warning,
                    );
                    for site in sites {
                        let text = format!(
                            "    {}:{}  {}",
                            source::relative(&root, &site.file),
                            site.line,
                            site.text
                        );
                        self.point_at(text, Level::Warning, Some((&site.file, site.line)));
                    }
                    return;
                }
                let definition = source::find_definition(&files, ty);
                self.point_at(
                    format!(
                        "{} isn't written down in the code as a value (the game works it out, or it comes from Bevy), so there's nothing to change there.{}",
                        change.what,
                        if definition.is_some() { " Click to see the type." } else { "" }
                    ),
                    Level::Warning,
                    definition.as_ref().map(|(f, l)| (f.as_path(), *l)),
                );
            }
        }
    }

    /// The reply to `transform_of`: the entity's Transform, written where
    /// it's spawned.
    pub(crate) fn write_transform(&mut self, name: &str, key: &str, value: &Value) {
        let Some((root, files)) = self.files() else {
            return;
        };
        let get = |k: &str, n: usize| -> Vec<f32> {
            value[k]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_f64)
                        .map(|v| v as f32)
                        .collect()
                })
                .filter(|v: &Vec<f32>| v.len() == n)
                .unwrap_or_default()
        };
        let (t, r, s) = (get("translation", 3), get("rotation", 4), get("scale", 3));
        if t.is_empty() || r.is_empty() || s.is_empty() {
            return;
        }
        let code = source::transform_code(
            [t[0], t[1], t[2]],
            [r[0], r[1], r[2], r[3]],
            [s[0], s[1], s[2]],
        );
        let sites = source::find_transform(&files, name);
        match sites.len() {
            1 => {
                let site = sites[0].clone();
                let (file, line) = (site.file.clone(), site.line);
                match source::apply(&mut [(site, code.clone())]) {
                    Ok(_) => {
                        self.point_at(
                            format!(
                                "Wrote {name}'s Transform in {}:{line}",
                                source::relative(&root, &file)
                            ),
                            Level::Info,
                            Some((&file, line)),
                        );
                        self.written.insert(format!("{key}=written"));
                    }
                    Err(error) => self.tell(
                        format!("Couldn't write {name}'s Transform: {error}"),
                        Level::Error,
                    ),
                }
            }
            0 => {
                let spawn = find_name(&files, name);
                self.point_at(
                    format!(
                        "No Transform::… beside Name::new(\"{name}\") in the code to change. Here's what to paste:\n{code}"
                    ),
                    Level::Warning,
                    spawn.as_ref().map(|(f, l)| (f.as_path(), *l)),
                );
            }
            n => {
                self.tell(
                    format!("\"{name}\" is spawned in {n} places; open the one to change:"),
                    Level::Warning,
                );
                for site in sites {
                    let text = format!("    {}:{}", source::relative(&root, &site.file), site.line);
                    self.point_at(text, Level::Warning, Some((&site.file, site.line)));
                }
            }
        }
    }

    pub fn is_written(&self, change: &Change) -> bool {
        match change.kind {
            Kind::Transform { .. } => self.written.contains(&format!("{}=written", change.key)),
            Kind::Field { .. } => self.written.contains(&written_key(change)),
        }
    }

    /// Opens a type's definition in the code; false when it isn't the
    /// game's (Bevy's, a dependency's).
    pub fn go_to_type(&mut self, ty: &str) -> bool {
        let Some((_, files)) = self.files() else {
            return false;
        };
        match source::find_definition(&files, &short_type(ty)) {
            Some((file, line)) => {
                self.open_requests.push((file, Some((line, 1))));
                true
            }
            None => {
                self.tell(
                    format!(
                        "{} isn't defined in this project (it's Bevy's or a dependency's)",
                        short_type(ty)
                    ),
                    Level::Info,
                );
                false
            }
        }
    }

    /// Opens the code that spawns an entity: its `Name::new("…")`, else its
    /// main component's type.
    pub fn go_to_entity(&mut self, entity: u64) {
        let Some(row) = self.row(entity).cloned() else {
            return;
        };
        if row.named {
            if let Some((_, files)) = self.files() {
                if let Some((file, line)) = find_name(&files, &row.name) {
                    self.open_requests.push((file, Some((line, 1))));
                    return;
                }
            }
        }
        self.go_to_type(&row.name);
    }

    pub(crate) fn pending_reply(&mut self, pending: &Pending, ok: &Value) -> bool {
        if let Pending::WriteTransform { name, key } = pending {
            let (name, key) = (name.clone(), key.clone());
            self.write_transform(&name, &key, ok);
            return true;
        }
        false
    }
}

fn written_key(change: &Change) -> String {
    format!("{}={}", change.key, change.new)
}

fn find_name(files: &[std::path::PathBuf], name: &str) -> Option<(std::path::PathBuf, u32)> {
    let needle = format!("\"{}\"", name.replace('"', "\\\""));
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        if let Some(at) = text.find(&needle) {
            return Some((file.clone(), text[..at].lines().count().max(1) as u32));
        }
    }
    None
}

/// Whether a literal in the code holds the value the game had.
fn matches_old(text: &str, old: &Value) -> bool {
    match old {
        Value::Number(n) => match (source::literal_number(text), n.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-4 * b.abs().max(1.0),
            _ => false,
        },
        Value::Bool(b) => text == b.to_string(),
        Value::String(s) => text == format!("{s:?}"),
        Value::Object(map) if map.contains_key("$srgba") => text.starts_with("Color::"),
        Value::Object(map) if map.contains_key("$variant") => {
            let variant = map["$variant"].as_str().unwrap_or("");
            text == variant || text.ends_with(&format!("::{variant}"))
        }
        _ => false,
    }
}

/// What to write in place of `text` for `new`.
fn replacement(text: &str, new: &Value) -> Option<String> {
    match new {
        Value::Object(map) if map.contains_key("$srgba") => {
            let c: Vec<f64> = map["$srgba"]
                .as_array()?
                .iter()
                .filter_map(Value::as_f64)
                .collect();
            (c.len() == 4).then(|| source::color_code([c[0], c[1], c[2], c[3]]))
        }
        Value::Object(map) if map.contains_key("$variant") => {
            let variant = map["$variant"].as_str()?;
            Some(match text.rfind("::") {
                Some(at) => format!("{}::{variant}", &text[..at]),
                None => variant.to_string(),
            })
        }
        Value::Object(_) | Value::Array(_) | Value::Null => None,
        value => source::format_like(text, value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_match_their_literals() {
        assert!(matches_old("0.6", &json!(0.6000000238418579)));
        assert!(matches_old("2_000", &json!(2000)));
        assert!(!matches_old("0.5", &json!(0.6)));
        assert!(matches_old(
            "Visibility::Inherited",
            &json!({"$variant": "Inherited"})
        ));
        assert!(matches_old(
            "Color::hsl(72.0, 0.7, 0.55)",
            &json!({"$srgba": [1, 0, 0, 1]})
        ));
    }

    #[test]
    fn replacements() {
        assert_eq!(replacement("0.6", &json!(2.0)).unwrap(), "2.0");
        assert_eq!(
            replacement("Visibility::Inherited", &json!({"$variant": "Hidden"})).unwrap(),
            "Visibility::Hidden"
        );
        assert_eq!(
            replacement(
                "Color::hsl(72.0, 0.7, 0.55)",
                &json!({"$srgba": [1.0, 0.5, 0.0, 1.0]})
            )
            .unwrap(),
            "Color::srgb(1.0, 0.5, 0.0)"
        );
    }

    #[test]
    fn short_types() {
        assert_eq!(short_type("sample::Spinner"), "Spinner");
        assert_eq!(
            short_type("bevy_pbr::MeshMaterial3d<bevy_pbr::StandardMaterial>"),
            "MeshMaterial3d"
        );
    }

    /// The editor's changes written into a copy of a game's code.
    #[test]
    fn writes_changes_into_the_code() {
        use crate::{Detected, Row, inspector::Edit, project::Project};
        let dir = std::env::temp_dir().join(format!("bed-changes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let main = dir.join("src/main.rs");
        std::fs::write(
            &main,
            r#"fn setup(mut commands: Commands) {
    commands.spawn((
        Name::new("Turntable"),
        Spinner { speed: 0.6 },
        Transform::from_xyz(0.0, 0.5, 0.0),
    ));
    commands.spawn((
        Mesh3d(mesh),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::hsl(72.0, 0.7, 0.55),
            ..default()
        })),
    ));
}
"#,
        )
        .unwrap();
        let mut editor = BevyEditor::default();
        editor.detected = Detected::Bevy(Project {
            root: dir.clone(),
            target_dir: dir.join("target"),
            games: Vec::new(),
            bevy_version: "0.20.1".into(),
            bevy_manifest: dir.join("Cargo.toml"),
        });
        editor.rows.push(Row {
            entity: 7,
            parent: None,
            name: "Turntable".into(),
            kind: "entity".into(),
            internal: false,
            order: 0,
            visible: None,
            named: true,
        });
        editor.reindex();
        let spinner = Target::Component {
            entity: 7,
            component: "game::Spinner".into(),
        };
        for (old, new) in [(0.6, 1.0), (1.0, 2.5)] {
            editor.apply_edits(vec![Edit {
                target: spinner.clone(),
                path: ".speed".into(),
                old: json!(old),
                new: json!(new),
                continuing: false,
            }]);
        }
        editor.apply_edits(vec![Edit {
            target: Target::Asset {
                handle: 0,
                ty: "StandardMaterial".into(),
            },
            path: ".base_color".into(),
            old: json!({"$srgba": [0.5, 0.8, 0.2, 1.0]}),
            new: json!({"$srgba": [1.0, 0.0, 0.5, 1.0]}),
            continuing: false,
        }]);
        editor.apply_edits(vec![Edit {
            target: Target::Component {
                entity: 7,
                component: "game::Ghost".into(),
            },
            path: ".level".into(),
            old: json!(3),
            new: json!(4),
            continuing: false,
        }]);
        let changes = editor.changes();
        assert_eq!(changes.len(), 3, "{changes:#?}");
        assert_eq!(changes[0].old, json!(0.6));
        assert_eq!(changes[0].new, json!(2.5));
        for change in &changes {
            editor.write_change(change);
        }
        editor.write_transform(
            "Turntable",
            "transform7",
            &json!({"translation": [1.0, 2.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}),
        );
        let text = std::fs::read_to_string(&main).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(text.contains("Spinner { speed: 2.5 }"), "{text}");
        assert!(
            text.contains("base_color: Color::srgb(1.0, 0.0, 0.5),"),
            "{text}"
        );
        assert!(
            text.contains("Transform::from_xyz(1.0, 2.0, 0.0),"),
            "{text}"
        );
        assert!(editor.is_written(&changes[0]));
        assert!(!editor.is_written(&changes[2]));
        assert!(
            editor
                .console
                .iter()
                .any(|l| l.text.contains("isn't written down"))
        );
    }
}
