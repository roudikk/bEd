//! What the editor shows of the debugger (`bedtime_code::debugging`): the
//! breakpoints, the line the program is suspended at, and the values of
//! the shown frame's variables, at the ends of the lines above it that
//! name them (IntelliJ's inline values) and for hovering.
use crate::{Debugger, breakpoints::Breakpoints};
use bedtime_code::debugging::{DebugLines, LineBreakpoint, file_key};
use bedtime_workbench::BedtimeWorldExt as _;
use bevy::prelude::*;
use std::collections::HashMap;

/// Lines looked at above the execution line for inline values.
const INLINE_REACH: usize = 60;
/// An inline value's length, at most.
const INLINE_VALUE: usize = 48;

/// The values to show at the ends of `text`'s lines up to `line` (from 0),
/// back to the start of its function: each line's variables, as
/// `name: value`.
pub fn inline_values(text: &str, line: usize, values: &[(String, String)]) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut shown = Vec::new();
    let first = line.saturating_sub(INLINE_REACH);
    for at in (first..=line.min(lines.len().saturating_sub(1))).rev() {
        let code = lines[at].split("//").next().unwrap_or_default();
        let mut names: Vec<&str> = Vec::new();
        for word in code.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if !word.is_empty() && !names.contains(&word) && values.iter().any(|(name, _)| name == word) {
                names.push(word);
            }
        }
        if !names.is_empty() {
            let text: Vec<String> = names
                .iter()
                .filter_map(|name| values.iter().find(|(n, _)| n == name))
                .map(|(name, value)| {
                    let mut value: String = value.chars().take(INLINE_VALUE).collect();
                    if value.len() < values.iter().find(|(n, _)| n == name).map_or(0, |(_, v)| v.len()) {
                        value.push('…');
                    }
                    format!("{name}: {value}")
                })
                .collect();
            shown.push((at, text.join("   ")));
        }
        // The function's first line: its parameters are its last.
        let trimmed = code.trim_start();
        let declares = ["fn ", "fun ", "pub fn ", "pub(crate) fn ", "private fun ", "override fun ", "internal fun ", "suspend fun "]
            .iter()
            .any(|start| trimmed.starts_with(start));
        if declares {
            break;
        }
    }
    shown.reverse();
    shown
}

/// Fill `DebugLines` from the breakpoints and the session.
pub(crate) fn feed(world: &mut World) {
    let mut lines = DebugLines {
        extensions: world.resource::<DebugLines>().extensions.clone(),
        ..default()
    };
    let debugger = world.resource::<Debugger>();
    let unverified: Vec<(std::path::PathBuf, usize)> = debugger
        .live()
        .map(|s| s.unverified.iter().map(|(f, l)| (file_key(f), *l)).collect())
        .unwrap_or_default();
    let breakpoints = world.resource::<Breakpoints>();
    lines.muted = breakpoints.muted;
    for breakpoint in &breakpoints.list {
        let key = file_key(&breakpoint.file);
        let invalid = unverified.iter().any(|(f, l)| *f == key && *l == breakpoint.line);
        lines.breakpoints.entry(key).or_default().push(LineBreakpoint {
            line: breakpoint.line,
            enabled: breakpoint.enabled,
            condition: breakpoint.condition.clone(),
            log: breakpoint.log.trim().to_owned(),
            invalid,
        });
    }
    if let Some(session) = debugger.live().filter(|s| s.is_suspended())
        && let Some(frame) = session.current_frame()
        && let (Some(file), Some(line)) = (frame.file.clone(), frame.line)
    {
        lines.execution = Some((file_key(&file), line));
        let values: Vec<(String, String)> = session
            .locals
            .iter()
            .filter(|v| !v.name.is_empty())
            .map(|v| (v.name.clone(), v.value.clone()))
            .collect();
        lines.values = values.iter().cloned().collect::<HashMap<_, _>>();
        let workbench = world.bedtime();
        let text = crate::breakpoints::open_document(world, &file)
            .and_then(|handle| workbench.read_document(handle).ok().map(|t| t.to_string()))
            .or_else(|| std::fs::read_to_string(&file).ok())
            .unwrap_or_default();
        lines.inline = inline_values(&text, line, &values);
    }
    let current = world.resource::<DebugLines>();
    let same = current.breakpoints == lines.breakpoints
        && current.muted == lines.muted
        && current.execution == lines.execution
        && current.inline == lines.inline
        && current.values == lines.values;
    if !same {
        world.insert_resource(lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_show_on_the_lines_that_name_them_back_to_the_function() {
        let text = "fn other() {}\nfn main() {\n    let name = \"bEd\";\n    let sum = total(&numbers);\n    // sum here\n    println!(\"{name}\");\n}\n";
        let values = vec![
            ("name".to_owned(), "\"bEd\"".to_owned()),
            ("sum".to_owned(), "10".to_owned()),
        ];
        assert_eq!(
            inline_values(text, 3, &values),
            [(2, "name: \"bEd\"".to_owned()), (3, "sum: 10".to_owned())]
        );
        // Not past the function's start; comments don't count.
        assert_eq!(inline_values(text, 4, &values).len(), 2);
    }

    #[test]
    fn kotlin_functions_bound_them_too() {
        let text = "class A {\n    fun area(width: Int, height: Int): Int {\n        val result = width * height\n        return result\n    }\n}\n";
        let values = vec![
            ("width".to_owned(), "3".to_owned()),
            ("height".to_owned(), "4".to_owned()),
            ("result".to_owned(), "12".to_owned()),
        ];
        assert_eq!(
            inline_values(text, 3, &values),
            [
                (1, "width: 3   height: 4".to_owned()),
                (2, "result: 12   width: 3   height: 4".to_owned()),
                (3, "result: 12".to_owned()),
            ]
        );
    }
}
