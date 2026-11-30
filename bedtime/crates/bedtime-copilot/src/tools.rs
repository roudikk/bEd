//! What Copilot can do to the files in Agent mode, done by bEd: the
//! server's own tools only read; editing tools are the editor's
//! (`conversation/registerTools`), called with
//! `conversation/invokeClientTool`, and so is running a command
//! (`run_in_terminal`, in `commands`). Each asks first (Allow or Deny, in the
//! chat panel). An open file is edited through its document (its history,
//! its editors); another is written on disk.
use bedtime_code::editor::TextBuffer;
use bedtime_workbench::BedtimeWorldExt as _;
use bevy::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The tools, for `conversation/registerTools`.
pub fn definitions() -> Value {
    let path = json!({ "type": "string", "description": "The absolute path of the file." });
    json!({ "tools": [
        {
            "name": "create_file",
            "description": "Create a new file in the workspace with the specified content.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filePath": path,
                    "content": { "type": "string", "description": "The content to write to the new file." }
                },
                "required": ["filePath", "content"]
            },
            "confirmationMessages": { "title": "Create a file?", "message": "Copilot wants to create a file." }
        },
        {
            "name": "insert_edit_into_file",
            "description": "Edit an existing file: replace it all (content), or replace ranges of lines (edits, 1-based, inclusive).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filePath": path,
                    "content": { "type": "string", "description": "The new content for the whole file." },
                    "edits": {
                        "type": "array",
                        "description": "Line ranges to replace, 1-based and inclusive.",
                        "items": { "type": "object", "properties": {
                            "startLine": { "type": "number", "description": "The starting line number (1-based)." },
                            "endLine": { "type": "number", "description": "The ending line number (1-based)." },
                            "newContent": { "type": "string", "description": "The new content to replace the range with." }
                        } }
                    }
                },
                "required": ["filePath"]
            },
            "confirmationMessages": { "title": "Edit a file?", "message": "Copilot wants to edit a file." }
        },
        {
            "name": "replace_string_in_file",
            "description": "Replace a specific string (found exactly once) in a file with a new string.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filePath": path,
                    "oldString": { "type": "string", "description": "The string to find and replace." },
                    "newString": { "type": "string", "description": "The string to replace it with." }
                },
                "required": ["filePath", "oldString", "newString"]
            },
            "confirmationMessages": { "title": "Edit a file?", "message": "Copilot wants to change a file." }
        },
        crate::commands::definition()
    ] })
}

/// Run tool `name` with `input`; the answer for the server, as it wants it
/// (`[result, error]`).
pub fn invoke(world: &mut World, name: &str, input: &Value) -> Value {
    answer(run(world, name, input))
}

/// A tool's outcome as the server wants it (`[result, error]`).
pub(crate) fn answer(result: Result<String, String>) -> Value {
    let (text, status) = match result {
        Ok(text) => (text, "success"),
        Err(error) => (error, "error"),
    };
    json!([{ "content": [{ "value": text }], "status": status }, null])
}

fn run(world: &mut World, name: &str, input: &Value) -> Result<String, String> {
    let path = input
        .get("filePath")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or("filePath is missing")?;
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    match name {
        "create_file" => {
            let content = text("content").unwrap_or_default();
            // Over a file that's there (models fall back to it): as an edit.
            if path.exists() {
                let old = read(world, &path)?;
                let new = same_endings(content, &old);
                write(world, &path, &old, &new)?;
                return Ok(format!("Replaced {}", path.display()));
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, content).map_err(|error| error.to_string())?;
            Ok(format!("Created {}", path.display()))
        }
        "insert_edit_into_file" => {
            let old = read(world, &path)?;
            // The server's own edit tools (insert_edit_into_file, apply_patch)
            // send `code`: the file as it should be, where `...existing code...`
            // comments stand for what's kept.
            let new = if let Some(code) = text("code") {
                merge_code(&old, &same_endings(code, &old))?
            } else if let Some(content) = text("content") {
                same_endings(content, &old)
            } else {
                let edits = input
                    .get("edits")
                    .and_then(Value::as_array)
                    .ok_or("Give code: the file as it should be")?;
                replace_lines(&old, edits)?
            };
            // The file keeps its last line ending (models often drop it).
            let eol = if old.contains("\r\n") { "\r\n" } else { "\n" };
            let new = if old.ends_with(eol) && !new.ends_with(eol) { new + eol } else { new };
            if new == old {
                return Err("That changes nothing in the file".into());
            }
            write(world, &path, &old, &new)?;
            Ok(format!("Edited {}", path.display()))
        }
        "replace_string_in_file" => {
            let old = read(world, &path)?;
            let find = text("oldString").ok_or("oldString is missing")?;
            let with = text("newString").unwrap_or_default();
            match old.matches(find).count() {
                0 => return Err("oldString isn't in the file".into()),
                1 => {}
                n => return Err(format!("oldString is in the file {n} times: give more of it")),
            }
            let new = old.replacen(find, with, 1);
            write(world, &path, &old, &new)?;
            Ok(format!("Edited {}", path.display()))
        }
        other => Err(format!("bEd has no tool {other}")),
    }
}

/// `text` with the line endings `like` uses.
fn same_endings(text: &str, like: &str) -> String {
    let unix = text.replace("\r\n", "\n");
    if like.contains("\r\n") {
        unix.replace('\n', "\r\n")
    } else {
        unix
    }
}

/// Whether `line` stands for code kept as it is (`// ...existing code...`,
/// `# ... existing code ...`).
fn is_kept(line: &str) -> bool {
    let line = line.trim().to_lowercase();
    line.contains("existing code") && line.contains("...")
}

/// `code`, the file as the model wants it, onto `old`: without
/// `...existing code...` markers it's the whole file; with them, each part
/// between markers replaces the stretch of `old` from its first line to its
/// last (found in order), the rest kept.
fn merge_code(old: &str, code: &str) -> Result<String, String> {
    let eol = if old.contains("\r\n") { "\r\n" } else { "\n" };
    let code_lines: Vec<&str> = code.split(eol).collect();
    if !code_lines.iter().any(|line| is_kept(line)) {
        return Ok(code.to_owned());
    }
    let old_lines: Vec<&str> = old.split(eol).collect();
    let parts: Vec<&[&str]> = code_lines
        .split(|line| is_kept(line))
        .filter(|part| part.iter().any(|line| !line.trim().is_empty()))
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    for part in parts {
        let mut lines: Vec<&str> = part.iter().copied().skip_while(|l| l.trim().is_empty()).collect();
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        let first = lines.first().map(|l| l.trim()).unwrap_or_default();
        let last = lines.iter().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim()).unwrap_or_default();
        let start = (at..old_lines.len())
            .find(|&i| old_lines[i].trim() == first)
            .ok_or_else(|| format!("Couldn't find `{first}` in the file: send the whole file as code"))?;
        let end = (start..old_lines.len())
            .find(|&i| old_lines[i].trim() == last)
            .unwrap_or(start);
        out.extend(old_lines[at..start].iter().map(|l| l.to_string()));
        out.extend(lines.iter().map(|l| l.to_string()));
        at = end + 1;
    }
    out.extend(old_lines[at.min(old_lines.len())..].iter().map(|l| l.to_string()));
    Ok(out.join(eol))
}

/// Lines `startLine..=endLine` (1-based) replaced, the last range first.
fn replace_lines(text: &str, edits: &[Value]) -> Result<String, String> {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let mut ranges: Vec<(usize, usize, String)> = edits
        .iter()
        .map(|edit| {
            let line = |key: &str| edit.get(key).and_then(Value::as_f64).map(|n| n as usize);
            let start = line("startLine").ok_or("startLine is missing")?.max(1);
            let end = line("endLine").unwrap_or(start).max(start - 1);
            let new = edit.get("newContent").and_then(Value::as_str).unwrap_or_default().to_owned();
            Ok((start, end, new))
        })
        .collect::<Result<_, String>>()?;
    ranges.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    for (start, end, new) in ranges {
        let from = (start - 1).min(lines.len());
        let to = end.min(lines.len()).max(from);
        let replacement: Vec<String> = if new.is_empty() {
            Vec::new()
        } else {
            new.trim_end_matches('\n').split('\n').map(str::to_owned).collect()
        };
        lines.splice(from..to, replacement);
    }
    Ok(lines.join("\n"))
}

/// The file's text: its open document's, else what's on disk.
fn read(world: &World, path: &Path) -> Result<String, String> {
    let workbench = world.bedtime();
    if let Some(handle) = workbench.document_for_file::<TextBuffer>(path)
        && let Ok(text) = workbench.read_document(handle)
    {
        return Ok(text.to_string());
    }
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// `old` made `new`: one edit over what differs, through the open document
/// (its history, its editors' carets kept), else on disk.
fn write(world: &mut World, path: &Path, old: &str, new: &str) -> Result<(), String> {
    if world.bedtime().document_for_file::<TextBuffer>(path).is_none() {
        return std::fs::write(path, new).map_err(|error| error.to_string());
    }
    let prefix = old
        .char_indices()
        .zip(new.chars())
        .find(|((_, a), b)| a != b)
        .map_or(old.len().min(new.len()), |((at, _), _)| at);
    let prefix = (0..=prefix).rev().find(|&i| old.is_char_boundary(i) && new.is_char_boundary(i)).unwrap_or(0);
    let mut suffix = 0;
    let (a, b) = (&old.as_bytes()[prefix..], &new.as_bytes()[prefix..]);
    while suffix < a.len() && suffix < b.len() && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0 && !(old.is_char_boundary(old.len() - suffix) && new.is_char_boundary(new.len() - suffix)) {
        suffix -= 1;
    }
    let start = position(old, prefix);
    let end = position(old, old.len() - suffix);
    let replacement = &new[prefix..new.len() - suffix];
    let uri = bedtime_code::lsp::FileUri::from_path(path)?;
    let edit = json!({ "changes": { uri.as_str(): [{
        "range": { "start": start, "end": end },
        "newText": replacement,
    }] } });
    let edit = bedtime_code::lsp::parse_workspace_edit(&edit, bedtime_code::lsp::Encoding::Utf16)?;
    bedtime_code::lsp::apply_workspace_edit(world, &edit, "Copilot").map(|_| ())
}

/// A byte offset as an LSP position (UTF-16 columns).
fn position(text: &str, byte: usize) -> Value {
    let before = &text[..byte];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    let character: usize = before[start..].chars().map(char::len_utf16).sum();
    json!({ "line": line, "character": character })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ranges_are_replaced_last_first() {
        let text = "one\ntwo\nthree\nfour";
        let edits = [
            json!({ "startLine": 1, "endLine": 1, "newContent": "ONE" }),
            json!({ "startLine": 3, "endLine": 4, "newContent": "THREE\nFOUR\nFIVE\n" }),
        ];
        assert_eq!(replace_lines(text, &edits).unwrap(), "ONE\ntwo\nTHREE\nFOUR\nFIVE");
        let removed = [json!({ "startLine": 2, "endLine": 2, "newContent": "" })];
        assert_eq!(replace_lines(text, &removed).unwrap(), "one\nthree\nfour");
    }

    #[test]
    fn code_is_the_whole_file_or_parts_between_kept_markers() {
        let old = "fn main() {\n    println!(\"hi\");\n}\n";
        let whole = "fn main() {\r\n    // added\r\n    println!(\"hi\");\r\n}\r\n";
        assert_eq!(merge_code(old, &same_endings(whole, old)).unwrap(), "fn main() {\n    // added\n    println!(\"hi\");\n}\n");
        let old = "use a;\n\nfn one() {\n    1\n}\n\nfn two() {\n    2\n}\n";
        let code = "// ...existing code...\nfn two() {\n    22\n}\n";
        assert_eq!(merge_code(old, code).unwrap(), "use a;\n\nfn one() {\n    1\n}\n\nfn two() {\n    22\n}\n");
    }

    #[test]
    fn positions_count_utf16() {
        assert_eq!(position("ab\nçé😀x", 3 + 2 + 2 + 4), json!({ "line": 1, "character": 4 }));
    }
}
