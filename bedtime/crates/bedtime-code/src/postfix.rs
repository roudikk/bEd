//! Postfix completion, as IntelliJ's: after an expression, `.if`, `.not`,
//! `.val`, `.for`, `.return`, `.println`… turn it into the statement around
//! it (`user.isBot.if` → `if (user.isBot) { }`). Offered with the other
//! completions in Kotlin and Java files (rust-analyzer has Rust's).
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

/// Each template's name, what it's for, and its snippet (`$expr` the
/// expression, `$indent` the line's indentation).
type Template = (&'static str, &'static str, &'static str);

const KOTLIN: &[Template] = &[
    ("if", "if (expr) { }", "if ($expr) {\n$indent    $0\n$indent}"),
    ("else", "if (!expr) { }", "if (!($expr)) {\n$indent    $0\n$indent}"),
    ("not", "!expr", "!$expr$0"),
    ("notnull", "if (expr != null) { }", "if ($expr != null) {\n$indent    $0\n$indent}"),
    ("null", "if (expr == null) { }", "if ($expr == null) {\n$indent    $0\n$indent}"),
    ("val", "val name = expr", "val ${1:value} = $expr$0"),
    ("var", "var name = expr", "var ${1:value} = $expr$0"),
    ("let", "expr?.let { }", "$expr?.let { ${1:it} -> $0 }"),
    ("for", "for (item in expr) { }", "for (${1:item} in $expr) {\n$indent    $0\n$indent}"),
    ("return", "return expr", "return $expr$0"),
    ("println", "println(expr)", "println($expr)$0"),
    ("par", "(expr)", "($expr)$0"),
];

const JAVA: &[Template] = &[
    ("if", "if (expr) { }", "if ($expr) {\n$indent    $0\n$indent}"),
    ("not", "!expr", "!$expr$0"),
    ("notnull", "if (expr != null) { }", "if ($expr != null) {\n$indent    $0\n$indent}"),
    ("var", "var name = expr;", "var ${1:value} = $expr;$0"),
    ("for", "for (var item : expr) { }", "for (var ${1:item} : $expr) {\n$indent    $0\n$indent}"),
    ("return", "return expr;", "return $expr;$0"),
    ("sout", "System.out.println(expr);", "System.out.println($expr);$0"),
];

const RUST: &[Template] = &[
    ("if", "if expr { }", "if $expr {\n$indent    $0\n$indent}"),
    ("not", "!expr", "!$expr$0"),
    ("let", "let name = expr;", "let ${1:value} = $expr;$0"),
    ("match", "match expr { }", "match $expr {\n$indent    $0\n$indent}"),
    ("for", "for item in expr { }", "for ${1:item} in $expr {\n$indent    $0\n$indent}"),
    ("return", "return expr;", "return $expr;$0"),
    ("println", "println!(\"{:?}\", expr);", "println!(\"{:?}\", $expr);$0"),
    ("dbg", "dbg!(expr)", "dbg!($expr)$0"),
    ("ref", "&expr", "&$expr$0"),
    ("some", "Some(expr)", "Some($expr)$0"),
    ("ok", "Ok(expr)", "Ok($expr)$0"),
    ("box", "Box::new(expr)", "Box::new($expr)$0"),
];

fn complete(file: &Path, text: &TextBuffer, byte: usize) -> Vec<LocalCompletion> {
    let templates = match file.extension().and_then(|e| e.to_str()) {
        Some("kt" | "kts") => KOTLIN,
        Some("java") => JAVA,
        // rust-analyzer has its own.
        Some("rs") if false => RUST,
        _ => return Vec::new(),
    };
    let line = text.line_of(byte.min(text.len()));
    let start = text.line_start(line);
    let before = text.range_text(start..byte.min(text.len()));
    let Some((expression, typed)) = postfix(&before) else {
        return Vec::new();
    };
    let indent: String = before.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let expr_text = &before[expression.clone()];
    templates
        .iter()
        .filter(|(name, _, _)| name.starts_with(typed))
        .map(|(name, what, snippet)| LocalCompletion {
            label: (*name).to_owned(),
            detail: (*what).to_owned(),
            description: "Postfix".to_owned(),
            kind: SNIPPET,
            insert: snippet
                .replace("$expr", &escape(expr_text))
                .replace("$indent", &indent),
            range: start + expression.start..byte,
            snippet: true,
        })
        .collect()
}

/// `$`, `}` and `\` in the expression, as a snippet's text.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

/// In `before` (a line up to the caret): the expression before `.word` and
/// the word typed so far, when the caret is in one.
fn postfix(before: &str) -> Option<(std::ops::Range<usize>, &str)> {
    let bytes = before.as_bytes();
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut word = bytes.len();
    while word > 0 && ident(bytes[word - 1]) {
        word -= 1;
    }
    if word == 0 || bytes[word - 1] != b'.' {
        return None;
    }
    let dot = word - 1;
    // Back over the expression: names, dots, `?.`, `!!`, calls and indexes.
    let mut at = dot;
    while at > 0 {
        let b = bytes[at - 1];
        if ident(b) || b == b'.' || b == b'?' || b == b'!' && at >= 2 && bytes[at - 2] == b'!' {
            at -= 1;
        } else if b == b'!' && at < dot && bytes[at] == b'!' {
            at -= 1;
        } else if b == b'"' {
            // To the string's opening quote.
            at = bytes[..at - 1].iter().rposition(|&c| c == b'"')?;
        } else if b == b')' || b == b']' {
            // To its opener.
            let (open, close) = if b == b')' { (b'(', b')') } else { (b'[', b']') };
            let mut depth = 0i32;
            let mut found = None;
            for i in (0..at).rev() {
                if bytes[i] == close {
                    depth += 1;
                } else if bytes[i] == open {
                    depth -= 1;
                    if depth == 0 {
                        found = Some(i);
                        break;
                    }
                }
            }
            at = found?;
        } else {
            break;
        }
    }
    // A leading `.` or `?` isn't part of it.
    while at < dot && matches!(bytes[at], b'.' | b'?') {
        at += 1;
    }
    (at < dot).then(|| (at..dot, &before[word..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_expression_before_the_dot() {
        fn at(line: &str) -> Option<(&str, &str)> {
            postfix(line).map(|(r, typed)| (&line[r], typed))
        }
        assert_eq!(at("    user.isBot.if"), Some(("user.isBot", "if")));
        assert_eq!(at("x = list.filter { it > 1 }.size.v"), Some(("size", "v")));
        assert_eq!(at("    items(a, b)[0].fo"), Some(("items(a, b)[0]", "fo")));
        assert_eq!(at("    value?.name.n"), Some(("value?.name", "n")));
        assert_eq!(at("    \"text\".println"), Some(("\"text\"", "println")));
        assert_eq!(at("    no dot here"), None);
        assert_eq!(at("    .if"), None);
    }

    #[test]
    fn templates_wrap_it_indented() {
        let text = TextBuffer::from("fun f() {\n    user.isBot.if\n}\n");
        let byte = text.line_start(1) + "    user.isBot.if".len();
        let found = complete(Path::new("A.kt"), &text, byte);
        let item = found.iter().find(|c| c.label == "if").unwrap();
        assert_eq!(item.insert, "if (user.isBot) {\n        $0\n    }");
        assert_eq!(item.range, text.line_start(1) + 4..byte);
        assert!(found.iter().all(|c| c.label.starts_with("if")));
    }
}
