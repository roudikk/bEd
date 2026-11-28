//! Markdown tables on Tab, as VS Code's and IntelliJ's Markdown editing has
//! them: Tab in a table row lines the whole table up (every column as wide
//! as its widest cell, the separator row's alignment kept) and goes to the
//! next cell; past the last cell, a new row. Shift+Tab goes back a cell.
use std::ops::Range;

/// Whether a line is one of a table's rows.
fn is_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

/// A row's cells, trimmed (without the outer pipes).
fn cells(line: &str) -> Vec<String> {
    let inner = line.trim();
    let inner = inner.strip_prefix('|').unwrap_or(inner);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    let mut code = false;
    for c in inner.chars() {
        match c {
            '|' if !escaped && !code => {
                cells.push(current.trim().to_owned());
                current.clear();
                continue;
            }
            '`' => code = !code,
            _ => {}
        }
        escaped = c == '\\' && !escaped;
        current.push(c);
    }
    cells.push(current.trim().to_owned());
    cells
}

/// `---`, `:--`, `--:`, `:-:`: a separator cell, and its alignment
/// (left colon, right colon).
fn separator(cell: &str) -> Option<(bool, bool)> {
    let trimmed = cell.trim();
    let left = trimmed.starts_with(':');
    let right = trimmed.ends_with(':') && trimmed.len() > 1;
    let dashes = trimmed.trim_matches(':');
    (!dashes.is_empty() && dashes.chars().all(|c| c == '-')).then_some((left, right))
}

/// Tab (or Shift+Tab, `back`) at `caret` in `text`: the table's lines
/// to replace, what with, and where the caret goes in that; `None` outside
/// a table.
pub(super) fn tab(text: &str, caret: usize, back: bool) -> Option<(Range<usize>, String, usize)> {
    let caret = caret.min(text.len());
    let line_start = text[..caret].rfind('\n').map_or(0, |at| at + 1);
    let line_end = text[caret..].find('\n').map_or(text.len(), |at| caret + at);
    if !is_row(&text[line_start..line_end]) {
        return None;
    }
    // The whole table: its rows above and below.
    let mut start = line_start;
    while start > 0 {
        let previous = text[..start - 1].rfind('\n').map_or(0, |at| at + 1);
        if !is_row(&text[previous..start - 1]) {
            break;
        }
        start = previous;
    }
    let mut end = line_end;
    while end < text.len() {
        let next_end = text[end + 1..].find('\n').map_or(text.len(), |at| end + 1 + at);
        if !is_row(&text[end + 1..next_end]) {
            break;
        }
        end = next_end;
    }
    let lines: Vec<&str> = text[start..end].split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let newline = if text[start..end].contains("\r\n") { "\r\n" } else { "\n" };
    let indent: String = lines[0].chars().take_while(|c| c.is_whitespace()).collect();
    let row_index = text[start..line_start].matches('\n').count();
    // Which cell the caret's in: the pipes before it on its line.
    let before = &text[line_start..caret];
    let cell_index = before.matches('|').count().saturating_sub(1);
    let mut rows: Vec<Vec<String>> = lines.iter().map(|line| cells(line)).collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    for row in &mut rows {
        row.resize(columns, String::new());
    }
    let aligns: Option<(usize, Vec<(bool, bool)>)> = rows.iter().enumerate().find_map(|(index, row)| {
        let all: Option<Vec<(bool, bool)>> = row.iter().map(|cell| separator(cell)).collect();
        all.map(|aligns| (index, aligns))
    });
    let separator_row = aligns.as_ref().map(|(index, _)| *index);
    // Where to go: the next (or previous) cell, past the separator row; past
    // the end, a new row.
    let mut target = (row_index, cell_index);
    let mut added = false;
    loop {
        if back {
            if target.1 > 0 {
                target.1 -= 1;
            } else if target.0 > 0 {
                target = (target.0 - 1, columns - 1);
            } else {
                break;
            }
        } else if target.1 + 1 < columns {
            target.1 += 1;
        } else if target.0 + 1 < rows.len() {
            target = (target.0 + 1, 0);
        } else {
            rows.push(vec![String::new(); columns]);
            target = (rows.len() - 1, 0);
            added = true;
        }
        if Some(target.0) != separator_row || added {
            break;
        }
    }
    let width = |column: usize| {
        rows.iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != separator_row)
            .map(|(_, row)| row[column].chars().count())
            .max()
            .unwrap_or(0)
            .max(3)
    };
    let widths: Vec<usize> = (0..columns).map(width).collect();
    let mut out = String::new();
    let mut caret_at = 0;
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            out.push_str(newline);
        }
        out.push_str(&indent);
        out.push('|');
        for (column, cell) in row.iter().enumerate() {
            out.push(' ');
            if (index, column) == target {
                caret_at = out.len();
            }
            let w = widths[column];
            if Some(index) == separator_row {
                let (left, right) = aligns.as_ref().unwrap().1[column];
                let dashes = w - usize::from(left) - usize::from(right);
                out.push_str(if left { ":" } else { "" });
                out.push_str(&"-".repeat(dashes));
                out.push_str(if right { ":" } else { "" });
            } else {
                out.push_str(cell);
                out.push_str(&" ".repeat(w - cell.chars().count()));
            }
            out.push_str(" |");
        }
    }
    Some((start..end, out, caret_at))
}

#[cfg(test)]
mod tests {
    use super::tab;

    #[test]
    fn tab_lines_up_and_moves_on() {
        let text = "Intro\n|a|bb|\n|-|:-:|\n|ccc|d|\nafter\n";
        let caret = text.find("|a").unwrap() + 2; // in "a"
        let (range, out, at) = tab(text, caret, false).unwrap();
        assert_eq!(&text[range.clone()], "|a|bb|\n|-|:-:|\n|ccc|d|");
        assert_eq!(out, "| a   | bb  |\n| --- | :-: |\n| ccc | d   |");
        // To "bb".
        assert_eq!(&out[at..at + 2], "bb");
        // From the last cell of a row: the next row's first, past the
        // separator.
        let caret = text.find("bb|").unwrap() + 1;
        let (_, out, at) = tab(text, caret, false).unwrap();
        assert_eq!(&out[at..at + 3], "ccc");
        // Past the last cell: a new row.
        let caret = text.find("|d|").unwrap() + 2;
        let (_, out, at) = tab(text, caret, false).unwrap();
        assert!(out.ends_with("| ccc | d   |\n|     |     |"), "{out}");
        assert_eq!(at, out.rfind("|     |     |").unwrap() + 2);
        // Back from "ccc": "bb".
        let caret = text.find("|ccc").unwrap() + 2;
        let (_, out, at) = tab(text, caret, true).unwrap();
        assert_eq!(&out[at..at + 2], "bb");
        // Not in a table.
        assert_eq!(tab(text, 2, false), None);
    }
}
