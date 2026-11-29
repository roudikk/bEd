//! Live templates, as IntelliJ's: an abbreviation typed as a word (`main`,
//! `sout`, `fun`, `iter`…) offers its code with the other completions,
//! its fields to fill in turn (Tab). Kotlin's and Java's; rust-analyzer has
//! Rust's.
//!
//! Your own, as VS Code's user snippets: `snippets.toml` in bEd's data
//! folder for every workspace, and `.bed/snippets.toml` in a workspace's,
//! checked in for everyone working on it. Edit Snippets opens one.
use crate::editor::TextBuffer;
use crate::lsp::{LocalCompletion, LocalCompletions};
use bedtime_workbench::{
    Action, ActionAppExt as _, ActionInvocation, ActionResult, BedtimeWorldExt as _, Handler,
    PathOptions, Placement,
};
use bevy::prelude::*;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{Duration, Instant, SystemTime};

pub struct EditSnippets;
impl Action for EditSnippets {
    const KEY: &'static str = "code.edit_snippets";
    const LABEL: &'static str = "Edit Snippets";
}

pub struct EditProjectSnippets;
impl Action for EditProjectSnippets {
    const KEY: &'static str = "code.edit_project_snippets";
    const LABEL: &'static str = "Edit Project Snippets";
}

pub(crate) fn install(app: &mut App) {
    app.world_mut()
        .get_resource_or_init::<LocalCompletions>()
        .0
        .push(complete);
    app.init_resource::<SnippetFiles>()
        .add_systems(Update, read_snippets)
        .add_action_handler::<EditSnippets>(Handler::new(|world, _: ActionInvocation| {
            let path = global_file(world).ok_or("bEd has no data folder for snippets")?;
            edit(world, &path)
        }))
        .add_action_handler::<EditProjectSnippets>(
            Handler::new(|world, _: ActionInvocation| {
                let path = project_file(world).ok_or("No folder is open")?;
                edit(world, &path)
            })
            .available_when(|world, _| project_file(world).is_some()),
        );
}

/// One of your snippets, as its file has it.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct UserSnippet {
    /// What's typed for it (`log`).
    pub prefix: String,
    /// The code: `$1`, `${1:name}` fields in turn, `$0` where the caret ends.
    /// Lines after the first take the first's indentation.
    pub body: String,
    #[serde(default)]
    pub description: String,
    /// The files it's for, by extension (`["kt", "kts"]`); all when empty.
    #[serde(default)]
    pub languages: Vec<String>,
}

#[derive(Deserialize, Default)]
struct SnippetsFile {
    #[serde(default)]
    snippet: Vec<UserSnippet>,
}

/// Your snippets, both files', for `complete` (which has no world).
static USER: RwLock<Vec<UserSnippet>> = RwLock::new(Vec::new());

/// The files' times when last read, and when they were last looked at.
#[derive(Resource, Default)]
struct SnippetFiles {
    seen: Vec<(PathBuf, Option<SystemTime>)>,
    checked: Option<Instant>,
}

const FILE_EXAMPLE: &str = r#"# Your snippets: type the prefix as a word and pick it from the completions.
# `$1`, `${1:name}` are fields filled in turn (Tab); `$0` is where the caret
# ends. Lines after the first take the line's indentation.
# `languages` are file extensions; leave it out for every file.

[[snippet]]
prefix = "logd"
description = "Log a value"
languages = ["kt", "kts"]
body = """Log.d("${1:TAG}", "${2:value} = $${2:value}")$0"""

[[snippet]]
prefix = "dbg"
description = "Print a value"
languages = ["rs"]
body = """eprintln!("{:?}", ${1:value});$0"""
"#;

fn global_file(world: &World) -> Option<PathBuf> {
    let base = world
        .get_resource::<bedtime_workbench::persistence::PersistenceDirectory>()?
        .0
        .clone()?;
    Some(base.join("snippets.toml"))
}

fn project_file(world: &World) -> Option<PathBuf> {
    Some(world.get_resource::<bedtime_workbench::Root>()?.0.join(".bed").join("snippets.toml"))
}

/// Open `path`, made with an example first.
fn edit(world: &mut World, path: &Path) -> ActionResult {
    if !path.exists() {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
        }
        std::fs::write(path, FILE_EXAMPLE).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    world
        .bedtime_mut()
        .open_path(
            path,
            PathOptions {
                place: Some(Placement::Largest),
                ..Default::default()
            },
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Your snippets in `text`, or what's wrong with them.
pub fn parse(text: &str) -> Result<Vec<UserSnippet>, String> {
    toml::from_str::<SnippetsFile>(text)
        .map(|file| file.snippet)
        .map_err(|error| error.to_string())
}

/// Read the snippet files again when they change (looked at every second).
fn read_snippets(world: &mut World) {
    let now = Instant::now();
    {
        let files = world.resource::<SnippetFiles>();
        if files.checked.is_some_and(|at| now - at < Duration::from_secs(1)) {
            return;
        }
    }
    let paths: Vec<PathBuf> = [global_file(world), project_file(world)].into_iter().flatten().collect();
    let seen: Vec<(PathBuf, Option<SystemTime>)> = paths
        .iter()
        .map(|path| (path.clone(), std::fs::metadata(path).and_then(|m| m.modified()).ok()))
        .collect();
    let mut files = world.resource_mut::<SnippetFiles>();
    files.checked = Some(now);
    if files.seen == seen {
        return;
    }
    files.seen = seen;
    let mut all = Vec::new();
    let mut errors = Vec::new();
    for path in &paths {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        match parse(&text) {
            Ok(found) => all.extend(found),
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    if let Ok(mut user) = USER.write() {
        *user = all;
    }
    for error in errors {
        world
            .bedtime_mut()
            .notify(bedtime_workbench::Notification::warning(format!("Snippets: {error}")));
    }
}

/// LSP's `CompletionItemKind.Snippet`.
const SNIPPET: u64 = 15;

/// Each abbreviation, what it makes, and its snippet (`$indent` the line's
/// indentation).
type Template = (&'static str, &'static str, &'static str);

const KOTLIN: &[Template] = &[
    ("main", "fun main() { }", "fun main() {\n$indent    $0\n$indent}"),
    ("fun", "fun name() { }", "fun ${1:name}($2) {\n$indent    $0\n$indent}"),
    ("sout", "println()", "println($0)"),
    ("soutv", "println(\"value = $value\")", "println(\"${1:value} = \\$${1:value}\")$0"),
    ("iter", "for (item in items) { }", "for (${1:item} in ${2:items}) {\n$indent    $0\n$indent}"),
    ("fori", "for (i in 0 until n) { }", "for (${1:i} in 0 until ${2:n}) {\n$indent    $0\n$indent}"),
    ("ifn", "if (x == null) { }", "if (${1:x} == null) {\n$indent    $0\n$indent}"),
    ("inn", "if (x != null) { }", "if (${1:x} != null) {\n$indent    $0\n$indent}"),
    ("todo", "TODO()", "TODO(\"$0\")"),
    ("void", "fun name(): Unit { }", "fun ${1:name}(): Unit {\n$indent    $0\n$indent}"),
    ("komp", "@Composable fun Name() { }", "@Composable\n${indent}fun ${1:Name}(modifier: Modifier = Modifier) {\n$indent    $0\n$indent}"),
    ("test", "@Test fun name() { }", "@Test\n${indent}fun `${1:does something}`() {\n$indent    $0\n$indent}"),
];

const JAVA: &[Template] = &[
    ("psvm", "public static void main(String[] args)", "public static void main(String[] args) {\n$indent    $0\n$indent}"),
    ("main", "public static void main(String[] args)", "public static void main(String[] args) {\n$indent    $0\n$indent}"),
    ("sout", "System.out.println();", "System.out.println($0);"),
    ("fori", "for (int i = 0; i < n; i++) { }", "for (int ${1:i} = 0; ${1:i} < ${2:n}; ${1:i}++) {\n$indent    $0\n$indent}"),
    ("iter", "for (var item : items) { }", "for (var ${1:item} : ${2:items}) {\n$indent    $0\n$indent}"),
    ("ifn", "if (x == null) { }", "if (${1:x} == null) {\n$indent    $0\n$indent}"),
];

fn complete(file: &Path, text: &TextBuffer, byte: usize) -> Vec<LocalCompletion> {
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or("");
    let user = USER.read().map(|user| user.clone()).unwrap_or_default();
    complete_with(extension, &user, text, byte)
}

fn complete_with(extension: &str, user: &[UserSnippet], text: &TextBuffer, byte: usize) -> Vec<LocalCompletion> {
    let templates = match extension {
        "kt" | "kts" => KOTLIN,
        "java" => JAVA,
        _ => &[],
    };
    let user: Vec<&UserSnippet> = user
        .iter()
        .filter(|snippet| {
            snippet.languages.is_empty()
                || snippet.languages.iter().any(|l| l.trim_start_matches('.') == extension)
        })
        .collect();
    if templates.is_empty() && user.is_empty() {
        return Vec::new();
    }
    let byte = byte.min(text.len());
    let line = text.line_of(byte);
    let start = text.line_start(line);
    let before = text.range_text(start..byte);
    // A word on its own: what's typed since the indentation (or a space).
    let word_start = before
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |at| at + 1);
    let word = &before[word_start..];
    if word.is_empty() || before[..word_start].ends_with('.') {
        return Vec::new();
    }
    let indent: String = before.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    templates
        .iter()
        .filter(|(name, _, _)| name.starts_with(word))
        .map(|(name, what, snippet)| LocalCompletion {
            label: (*name).to_owned(),
            detail: (*what).to_owned(),
            description: "Live template".to_owned(),
            kind: SNIPPET,
            insert: snippet.replace("${indent}", &indent).replace("$indent", &indent),
            range: start + word_start..byte,
            snippet: true,
        })
        .chain(
            user.into_iter()
                .filter(|snippet| snippet.prefix.starts_with(word))
                .map(|snippet| LocalCompletion {
                    label: snippet.prefix.clone(),
                    detail: if snippet.description.is_empty() {
                        snippet.body.lines().next().unwrap_or("").to_owned()
                    } else {
                        snippet.description.clone()
                    },
                    description: "Your snippet".to_owned(),
                    kind: SNIPPET,
                    insert: snippet
                        .body
                        .replace("\r\n", "\n")
                        .replace('\n', &format!("\n{indent}"))
                        .replace("${indent}", &indent)
                        .replace("$indent", &indent),
                    range: start + word_start..byte,
                    snippet: true,
                }),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviations_expand_indented() {
        let text = TextBuffer::from("class A {\n    mai\n}\n");
        let byte = text.line_start(1) + "    mai".len();
        let found = complete(Path::new("A.kt"), &text, byte);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].insert, "fun main() {\n        $0\n    }");
        assert_eq!(found[0].range, text.line_start(1) + 4..byte);
        // After a dot it's a member, not a template.
        let text = TextBuffer::from("x.ma");
        assert!(complete(Path::new("A.kt"), &text, 4).is_empty());
        assert!(complete(Path::new("a.rs"), &TextBuffer::from("main"), 4).is_empty());
    }

    #[test]
    fn your_snippets_for_their_languages_take_the_line_indentation() {
        let user = parse(FILE_EXAMPLE).unwrap();
        assert_eq!(user.len(), 2);
        let mine = vec![UserSnippet {
            prefix: "block".into(),
            body: "if ($1) {\n    $0\n}".into(),
            description: String::new(),
            languages: vec![],
        }];
        let text = TextBuffer::from("    blo");
        let found = complete_with("txt", &mine, &text, 7);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].insert, "if ($1) {\n        $0\n    }");
        assert_eq!(found[0].range, 4..7);
        // Kotlin's only in Kotlin files.
        let text = TextBuffer::from("logd");
        assert_eq!(complete_with("kt", &user, &text, 4).iter().filter(|c| c.label == "logd").count(), 1);
        assert!(complete_with("rs", &user, &text, 4).is_empty());
    }
}
