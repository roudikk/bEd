//! Live templates, as IntelliJ's: an abbreviation typed as a word (`main`,
//! `sout`, `fun`, `iter`…) offers its code with the other completions,
//! its fields to fill in turn (Tab). Kotlin's and Java's; rust-analyzer has
//! Rust's.
use crate::editor::TextBuffer;
use crate::lsp::{LocalCompletion, LocalCompletions};
use bevy::prelude::*;
use std::path::Path;

pub(crate) fn install(app: &mut App) {
    app.world_mut()
        .get_resource_or_init::<LocalCompletions>()
        .0
        .push(complete);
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
    let templates = match file.extension().and_then(|e| e.to_str()) {
        Some("kt" | "kts") => KOTLIN,
        Some("java") => JAVA,
        _ => return Vec::new(),
    };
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
}
