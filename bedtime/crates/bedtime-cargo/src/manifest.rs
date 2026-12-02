//! A Cargo manifest read as it's being typed: its key/value lines, with
//! where every key and string is, so a half-written line (`serde = "1.`,
//! `features = ["de`) is still understood. Not a TOML validator: it reads
//! what a manifest's dependencies need and skips past the rest.
use std::ops::Range;

/// A key, unquoted, and where it is (inside its quotes, if quoted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    pub range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// A string: its text and where it is, inside the quotes. An unclosed
    /// one (being typed) runs to the end of its line.
    Str { text: String, range: Range<usize> },
    Array { items: Vec<Value>, range: Range<usize> },
    Table { entries: Vec<Entry>, range: Range<usize> },
    /// A number, a boolean, a date: as written.
    Other { text: String, range: Range<usize> },
}

impl Value {
    pub fn range(&self) -> Range<usize> {
        match self {
            Value::Str { range, .. }
            | Value::Array { range, .. }
            | Value::Table { range, .. }
            | Value::Other { range, .. } => range.clone(),
        }
    }

    pub fn as_str(&self) -> Option<(&str, Range<usize>)> {
        match self {
            Value::Str { text, range } => Some((text, range.clone())),
            _ => None,
        }
    }
}

/// `a.b = value`, or a key typed with no `=` yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub keys: Vec<Key>,
    pub value: Option<Value>,
}

impl Entry {
    /// Its value, if it's at `keys`.
    pub fn at(&self, keys: &[&str]) -> Option<&Value> {
        let matches = self.keys.len() == keys.len()
            && self.keys.iter().zip(keys).all(|(key, want)| key.name == *want);
        matches.then_some(self.value.as_ref()).flatten()
    }
}

/// A line of the manifest: an entry in the table its header names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub table: Vec<Key>,
    pub entry: Entry,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub items: Vec<Item>,
    /// Every `[header]`: its keys.
    pub headers: Vec<Vec<Key>>,
}

/// Read `text`.
pub fn parse(text: &str) -> Manifest {
    let mut parser = Parser { s: text.as_bytes(), text, i: 0 };
    let mut manifest = Manifest::default();
    let mut table: Vec<Key> = Vec::new();
    loop {
        parser.skip_blank(true);
        if parser.eof() {
            break;
        }
        let start = parser.i;
        if parser.peek() == Some(b'[') {
            parser.i += 1;
            let array = parser.peek() == Some(b'[');
            if array {
                parser.i += 1;
            }
            table = parser.keys();
            manifest.headers.push(table.clone());
            parser.skip_line();
            continue;
        }
        let keys = parser.keys();
        if keys.is_empty() {
            parser.skip_line();
            if parser.i == start {
                parser.i += 1;
            }
            continue;
        }
        parser.skip_spaces();
        let value = if parser.peek() == Some(b'=') {
            parser.i += 1;
            parser.skip_spaces();
            parser.value(0)
        } else {
            None
        };
        manifest.items.push(Item { table: table.clone(), entry: Entry { keys, value } });
        // The rest of its line (an array left open stops at a line of its
        // own: that one's next).
        if !parser.at_line_start() {
            parser.skip_line();
        }
    }
    manifest
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn at(&self, what: &str) -> bool {
        self.s[self.i.min(self.s.len())..].starts_with(what.as_bytes())
    }

    /// Past spaces and tabs.
    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.i += 1;
        }
    }

    /// Past spaces, comments and (with `lines`) line breaks.
    fn skip_blank(&mut self, lines: bool) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t') => self.i += 1,
                Some(b'\r' | b'\n') if lines => self.i += 1,
                Some(b'#') => {
                    while !matches!(self.peek(), None | Some(b'\n')) {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    /// Whether only blanks are before `i` on its line.
    fn at_line_start(&self) -> bool {
        let line_start = self.text[..self.i].rfind('\n').map_or(0, |at| at + 1);
        self.text[line_start..self.i].trim().is_empty()
    }

    /// To the next line.
    fn skip_line(&mut self) {
        while !matches!(self.peek(), None | Some(b'\n')) {
            self.i += 1;
        }
    }

    /// The end of the line at `i`, before its `\r\n`.
    fn line_end(&self, from: usize) -> usize {
        let mut end = from;
        while end < self.s.len() && self.s[end] != b'\n' {
            end += 1;
        }
        if end > from && self.s[end - 1] == b'\r' {
            end -= 1;
        }
        end
    }

    /// Dotted keys: `a.b."c"`.
    fn keys(&mut self) -> Vec<Key> {
        let mut keys = Vec::new();
        loop {
            self.skip_spaces();
            match self.peek() {
                Some(q @ (b'"' | b'\'')) => {
                    let open = self.i + 1;
                    let mut end = open;
                    while end < self.s.len() && self.s[end] != q && self.s[end] != b'\n' {
                        end += 1;
                    }
                    keys.push(Key { name: self.text[open..end].to_owned(), range: open..end });
                    self.i = if self.s.get(end) == Some(&q) { end + 1 } else { end };
                }
                Some(c) if bare(c) => {
                    let start = self.i;
                    while self.peek().is_some_and(bare) {
                        self.i += 1;
                    }
                    keys.push(Key { name: self.text[start..self.i].to_owned(), range: start..self.i });
                }
                _ => break,
            }
            self.skip_spaces();
            if self.peek() == Some(b'.') {
                self.i += 1;
            } else {
                break;
            }
        }
        keys
    }

    fn value(&mut self, depth: u32) -> Option<Value> {
        let start = self.i;
        match self.peek()? {
            b'"' | b'\'' => Some(self.string()),
            b'[' if depth < 16 => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_blank(true);
                    match self.peek() {
                        None => break,
                        Some(b']') => {
                            self.i += 1;
                            break;
                        }
                        Some(b',') => self.i += 1,
                        _ => {
                            // An array left open while typing: the next
                            // line that's a `key =` or `[header]` isn't in it.
                            if self.starts_statement() {
                                break;
                            }
                            let before = self.i;
                            match self.value(depth + 1) {
                                Some(item) => items.push(item),
                                None => {}
                            }
                            if self.i == before {
                                self.i += 1;
                            }
                        }
                    }
                }
                Some(Value::Array { items, range: start..self.i })
            }
            b'{' if depth < 16 => {
                self.i += 1;
                let mut entries = Vec::new();
                loop {
                    self.skip_blank(false);
                    match self.peek() {
                        None | Some(b'\n' | b'\r') => break,
                        Some(b'}') => {
                            self.i += 1;
                            break;
                        }
                        Some(b',') => self.i += 1,
                        _ => {
                            let before = self.i;
                            let keys = self.keys();
                            self.skip_spaces();
                            let value = if self.peek() == Some(b'=') {
                                self.i += 1;
                                self.skip_spaces();
                                self.value(depth + 1)
                            } else {
                                None
                            };
                            if !keys.is_empty() {
                                entries.push(Entry { keys, value });
                            }
                            if self.i == before {
                                self.i += 1;
                            }
                        }
                    }
                }
                Some(Value::Table { entries, range: start..self.i })
            }
            _ => {
                while !matches!(self.peek(), None | Some(b',' | b']' | b'}' | b'\n' | b'\r' | b'#')) {
                    self.i += 1;
                }
                let text = self.text[start..self.i].trim_end();
                (!text.is_empty()).then(|| Value::Other {
                    text: text.to_owned(),
                    range: start..start + text.len(),
                })
            }
        }
    }

    fn string(&mut self) -> Value {
        let quote = self.s[self.i];
        let triple = if quote == b'"' { "\"\"\"" } else { "'''" };
        if self.at(triple) {
            let open = self.i + 3;
            let close = self.text[open..].find(triple).map_or(self.s.len(), |at| open + at);
            self.i = (close + 3).min(self.s.len());
            return Value::Str { text: self.text[open..close].to_owned(), range: open..close };
        }
        let open = self.i + 1;
        let mut end = open;
        let mut text = String::new();
        let line_end = self.line_end(open);
        while end < line_end && self.s[end] != quote {
            if quote == b'"' && self.s[end] == b'\\' && end + 1 < line_end {
                end += 2;
                continue;
            }
            end += 1;
        }
        text.push_str(&self.text[open..end]);
        self.i = if end < line_end { end + 1 } else { end };
        Value::Str { text, range: open..end }
    }

    /// Whether the line at `i` (blank before it) starts a `key =` or a
    /// `[header]`.
    fn starts_statement(&self) -> bool {
        let line_start = self.text[..self.i].rfind('\n').map_or(0, |at| at + 1);
        if !self.text[line_start..self.i].trim().is_empty() {
            return false;
        }
        let rest = &self.text[self.i..self.line_end(self.i)];
        if let Some(after) = rest.strip_prefix('[') {
            return after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '[')
                && rest.trim_end().ends_with(']');
        }
        let key: usize = rest.bytes().take_while(|c| bare(*c) || *c == b'.').count();
        key > 0 && rest[key..].trim_start().starts_with('=')
    }
}

fn bare(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

/// What kind of dependency table `table` is, if it is one (`[dependencies]`,
/// `[target.'cfg(unix)'.dev-dependencies]`, `[workspace.dependencies]`):
/// how many of its keys name it.
pub fn dependency_table(table: &[Key]) -> Option<usize> {
    let names: Vec<&str> = table.iter().map(|key| key.name.as_str()).collect();
    let is = |name: &str| {
        matches!(
            name,
            "dependencies" | "dev-dependencies" | "build-dependencies" | "dev_dependencies" | "build_dependencies"
        )
    };
    match names.as_slice() {
        [name] if is(name) => Some(1),
        ["workspace", "dependencies"] => Some(2),
        ["target", _, name] if is(name) => Some(3),
        _ => None,
    }
}

/// `dependency_table` of `table` or of its parent (`[dependencies.serde]`).
fn dependency_prefix(table: &[Key]) -> Option<usize> {
    dependency_table(table).or_else(|| {
        let parent = table.len().checked_sub(1)?;
        dependency_table(&table[..parent]).filter(|n| *n == parent)
    })
}

/// One dependency as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    /// Its key: the name it's known by in the code.
    pub key: Key,
    /// The crate's name: `package = "..."`, else the key's.
    pub package: Option<String>,
    pub version: Option<(String, Range<usize>)>,
    pub features: Vec<(String, Range<usize>)>,
    /// Not from crates.io: a path, a git repository, another registry.
    pub elsewhere: bool,
    /// `workspace = true`: its version is the workspace's.
    pub workspace: bool,
    /// Under `[workspace.dependencies]`.
    pub in_workspace_table: bool,
}

impl Dependency {
    pub fn name(&self) -> &str {
        self.package.as_deref().unwrap_or(&self.key.name)
    }
}

/// The manifest's dependencies, in order.
pub fn dependencies(manifest: &Manifest) -> Vec<Dependency> {
    let mut found: Vec<Dependency> = Vec::new();
    let index_of = |found: &mut Vec<Dependency>, key: &Key, in_workspace_table: bool| -> usize {
        let same = found.iter().position(|d| d.key.range == key.range);
        match same {
            Some(at) => at,
            None => {
                found.push(Dependency {
                    key: key.clone(),
                    package: None,
                    version: None,
                    features: Vec::new(),
                    elsewhere: false,
                    workspace: false,
                    in_workspace_table,
                });
                found.len() - 1
            }
        }
    };
    let mut header_deps: Vec<(Vec<String>, usize)> = Vec::new();
    for item in &manifest.items {
        let names: Vec<String> = item.table.iter().map(|key| key.name.clone()).collect();
        if let Some(n) = dependency_prefix(&item.table) {
            if item.table.len() == n {
                // `name = "1.0"`, `name = { ... }`, `name.version = "1"`.
                let Some(key) = item.entry.keys.first() else { continue };
                let in_ws = names.first().is_some_and(|n| n == "workspace");
                // Dotted keys refer to an earlier one of the same name.
                let at = if item.entry.keys.len() > 1 {
                    match found.iter().position(|d| d.key.name == key.name && d.in_workspace_table == in_ws) {
                        Some(at) => at,
                        None => index_of(&mut found, key, in_ws),
                    }
                } else {
                    index_of(&mut found, key, in_ws)
                };
                let rest: Vec<&str> = item.entry.keys[1..].iter().map(|k| k.name.as_str()).collect();
                match (&item.entry.value, rest.as_slice()) {
                    (Some(Value::Str { text, range }), []) => found[at].version = Some((text.clone(), range.clone())),
                    (Some(Value::Table { entries, .. }), []) => {
                        for entry in entries {
                            apply(&mut found[at], entry, 0);
                        }
                    }
                    (Some(_), [_]) => apply(&mut found[at], &item.entry, 1),
                    _ => {}
                }
                continue;
            }
            if item.table.len() == n + 1 {
                // `[dependencies.name]`: its fields.
                let key = &item.table[n];
                let in_ws = names.first().is_some_and(|n| n == "workspace");
                let at = match header_deps.iter().find(|(t, _)| *t == names) {
                    Some((_, at)) => *at,
                    None => {
                        let at = index_of(&mut found, key, in_ws);
                        header_deps.push((names.clone(), at));
                        at
                    }
                };
                apply(&mut found[at], &item.entry, 0);
            }
        }
    }
    found
}

/// A dependency's field (`version = ...`), from the entry's keys at `skip`.
fn apply(dependency: &mut Dependency, entry: &Entry, skip: usize) {
    let Some(field) = entry.keys.get(skip) else { return };
    if entry.keys.len() != skip + 1 {
        return;
    }
    match (field.name.as_str(), &entry.value) {
        ("version", Some(Value::Str { text, range })) => dependency.version = Some((text.clone(), range.clone())),
        ("package", Some(Value::Str { text, .. })) => dependency.package = Some(text.clone()),
        ("features", Some(Value::Array { items, .. })) => {
            dependency.features = items
                .iter()
                .filter_map(|item| item.as_str().map(|(text, range)| (text.to_owned(), range)))
                .collect();
        }
        ("path" | "git" | "registry" | "registry-index", Some(_)) => dependency.elsewhere = true,
        ("workspace", Some(Value::Other { text, .. })) if text == "true" => dependency.workspace = true,
        _ => {}
    }
}

/// What's being typed at a caret, for completions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot {
    /// A dependency's name (its key). `bare`: nothing after it yet (no `=`).
    Name { range: Range<usize>, bare: bool },
    /// A version string of `name` (a crate's).
    Version { name: String, range: Range<usize> },
    /// A feature string of `name`'s, at `version` (as required).
    Feature { name: String, version: Option<String>, range: Range<usize>, listed: Vec<String> },
    /// A key in a dependency's table (`default-features`), and those it has.
    Field { range: Range<usize>, present: Vec<String> },
}

/// What's at `caret` in `manifest`.
pub fn spot(manifest: &Manifest, caret: usize) -> Option<Spot> {
    let inside = |range: &Range<usize>| range.start <= caret && caret <= range.end;
    let dependencies = dependencies(manifest);
    let dependency_at = |key: &Key| dependencies.iter().find(|d| d.key.range == key.range);
    for item in &manifest.items {
        let Some(n) = dependency_prefix(&item.table) else { continue };
        let entry = &item.entry;
        if item.table.len() == n {
            let key = entry.keys.first()?;
            if entry.keys.len() == 1 && inside(&key.range) {
                return Some(Spot::Name { range: key.range.clone(), bare: entry.value.is_none() });
            }
            let dependency = dependencies.iter().find(|d| d.key.name == key.name);
            let name = dependency.map_or(key.name.clone(), |d| d.name().to_owned());
            let version = dependency.and_then(|d| d.version.as_ref().map(|v| v.0.clone()));
            match (&entry.value, entry.keys.len()) {
                (Some(Value::Str { range, .. }), 1) if inside(range) => {
                    return Some(Spot::Version { name, range: range.clone() });
                }
                (Some(Value::Table { entries, range }), 1) if inside(range) => {
                    let dependency = dependency_at(key);
                    let name = dependency.map_or(key.name.clone(), |d| d.name().to_owned());
                    let version = dependency.and_then(|d| d.version.as_ref().map(|v| v.0.clone()));
                    return field_spot(entries, caret, &name, version);
                }
                (Some(value), 2) => {
                    let single = Entry { keys: entry.keys[1..].to_vec(), value: Some(value.clone()) };
                    if let Some(spot) = field_spot(std::slice::from_ref(&single), caret, &name, version) {
                        return Some(spot);
                    }
                }
                _ => {}
            }
        } else if item.table.len() == n + 1 {
            let key = item.table[n].clone();
            let dependency = dependencies.iter().find(|d| d.key.name == key.name);
            let name = dependency.map_or(key.name.clone(), |d| d.name().to_owned());
            let version = dependency.and_then(|d| d.version.as_ref().map(|v| v.0.clone()));
            // This table's own fields, for which are present.
            let fields: Vec<Entry> = manifest
                .items
                .iter()
                .filter(|other| other.table == item.table)
                .map(|other| other.entry.clone())
                .collect();
            if let Some(spot) = field_spot(std::slice::from_ref(entry), caret, &name, version) {
                return Some(match spot {
                    Spot::Field { range, .. } => Spot::Field {
                        range,
                        present: fields.iter().filter(|e| e.value.is_some()).filter_map(|e| e.keys.first().map(|k| k.name.clone())).collect(),
                    },
                    other => other,
                });
            }
        }
    }
    None
}

/// What's at `caret` among a dependency's fields (an inline table's, or
/// `[dependencies.name]`'s).
fn field_spot(entries: &[Entry], caret: usize, name: &str, version: Option<String>) -> Option<Spot> {
    let inside = |range: &Range<usize>| range.start <= caret && caret <= range.end;
    let present: Vec<String> = entries
        .iter()
        .filter(|e| e.value.is_some())
        .filter_map(|e| e.keys.first().map(|k| k.name.clone()))
        .collect();
    for entry in entries {
        let Some(key) = entry.keys.first() else { continue };
        if entry.keys.len() == 1 && inside(&key.range) {
            return Some(Spot::Field {
                range: key.range.clone(),
                present: present.iter().filter(|p| **p != key.name).cloned().collect(),
            });
        }
        if entry.keys.len() != 1 {
            continue;
        }
        match (key.name.as_str(), &entry.value) {
            ("version", Some(Value::Str { range, .. })) if inside(range) => {
                return Some(Spot::Version { name: name.to_owned(), range: range.clone() });
            }
            ("features", Some(Value::Array { items, .. })) => {
                for item in items {
                    if let Value::Str { range, .. } = item
                        && inside(range)
                    {
                        let listed = items
                            .iter()
                            .filter(|other| other.range() != item.range())
                            .filter_map(|other| other.as_str().map(|(text, _)| text.to_owned()))
                            .collect();
                        return Some(Spot::Feature {
                            name: name.to_owned(),
                            version: version.clone(),
                            range: range.clone(),
                            listed,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// The line (from 0) `byte` is on.
pub fn line_of(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].bytes().filter(|b| *b == b'\n').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> (String, usize) {
        let caret = text.find('|').unwrap();
        (text.replacen('|', "", 1), caret)
    }

    #[test]
    fn reads_every_way_of_writing_a_dependency() {
        let text = r#"[package]
name = "demo"
version = "0.1.0"

[dependencies]
serde = "1.0"
tokio = { version = "1", features = ["rt", "macros"] }
local = { path = "../local" }
json = { package = "serde_json", version = "1.0.100" }
bevy.workspace = true
anyhow.version = "1"

[dependencies.regex]
version = "1.10"
features = [
    "unicode",
    "perf",
]

[target.'cfg(windows)'.dev-dependencies]
winapi = "0.3"

[workspace.dependencies]
rand = "0.8"
"#;
        let deps = dependencies(&parse(text));
        let summary: Vec<(String, Option<String>, Vec<String>, bool, bool, bool)> = deps
            .iter()
            .map(|d| {
                (
                    d.name().to_owned(),
                    d.version.as_ref().map(|v| v.0.clone()),
                    d.features.iter().map(|f| f.0.clone()).collect(),
                    d.elsewhere,
                    d.workspace,
                    d.in_workspace_table,
                )
            })
            .collect();
        let s = |x: &str| x.to_owned();
        assert_eq!(
            summary,
            vec![
                (s("serde"), Some(s("1.0")), vec![], false, false, false),
                (s("tokio"), Some(s("1")), vec![s("rt"), s("macros")], false, false, false),
                (s("local"), None, vec![], true, false, false),
                (s("serde_json"), Some(s("1.0.100")), vec![], false, false, false),
                (s("bevy"), None, vec![], false, true, false),
                (s("anyhow"), Some(s("1")), vec![], false, false, false),
                (s("regex"), Some(s("1.10")), vec![s("unicode"), s("perf")], false, false, false),
                (s("winapi"), Some(s("0.3")), vec![], false, false, false),
                (s("rand"), Some(s("0.8")), vec![], false, false, true),
            ]
        );
        // Ranges point at the text.
        let tokio = &deps[1];
        assert_eq!(&text[tokio.key.range.clone()], "tokio");
        assert_eq!(&text[tokio.version.as_ref().unwrap().1.clone()], "1");
        assert_eq!(&text[tokio.features[1].1.clone()], "macros");
    }

    #[test]
    fn knows_what_is_typed_at_the_caret() {
        let cases = [
            ("[dependencies]\nser|", "name"),
            ("[dependencies]\nserde-j|\n[features]\n", "name"),
            ("[dependencies]\nserde = \"1.|", "version serde"),
            ("[dependencies]\nserde = \"|\"\n", "version serde"),
            ("[dependencies]\ntokio = { version = \"1.4|\" }", "version tokio"),
            ("[dependencies]\ntokio = { version = \"1\", features = [\"rt\", \"ma|\"] }", "feature tokio 1 rt"),
            ("[dependencies]\ntokio = { version = \"1\", features = [\"|", "feature tokio 1 "),
            ("[dependencies]\ntokio = { version = \"1\", def| }", "field version"),
            ("[dependencies.regex]\nversion = \"1|\"\n", "version regex"),
            ("[dependencies.regex]\nversion = \"1\"\nfeatures = [\n  \"un|\",\n]\n", "feature regex 1 "),
            ("[dependencies]\njson = { package = \"serde_json\", version = \"|\" }", "version serde_json"),
            ("[dependencies]\nanyhow.version = \"1|\"", "version anyhow"),
            ("[package]\nname = \"x|\"", "none"),
            ("[features]\ndefault = [\"st|\"]", "none"),
        ];
        for (case, want) in cases {
            let (text, caret) = at(case);
            let got = match spot(&parse(&text), caret) {
                None => "none".to_owned(),
                Some(Spot::Name { .. }) => "name".to_owned(),
                Some(Spot::Version { name, .. }) => format!("version {name}"),
                Some(Spot::Feature { name, version, listed, .. }) => {
                    format!("feature {name} {} {}", version.unwrap_or_default(), listed.join(","))
                }
                Some(Spot::Field { present, .. }) => format!("field {}", present.join(",")),
            };
            assert_eq!(got, want, "{case:?}");
        }
    }

    #[test]
    fn an_unclosed_array_stops_at_the_next_key() {
        let text = "[dependencies]\nfoo = { version = \"1\" }\n[dependencies.bar]\nfeatures = [\"a\"\nversion = \"2\"\n";
        let deps = dependencies(&parse(text));
        let bar = deps.iter().find(|d| d.name() == "bar").unwrap();
        assert_eq!(bar.version.as_ref().map(|v| v.0.as_str()), Some("2"));
        assert_eq!(bar.features.len(), 1);
    }
}
