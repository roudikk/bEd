//! Optimize Imports for Kotlin and Java, as IntelliJ lays them out: the
//! imports the language server marks unused go, the rest are sorted, and
//! none is folded into a `*` (kotlin-lsp's own action does that, which
//! detekt's WildcardImport rejects).
use std::ops::Range;

/// The import block's range in `text` and what replaces it, or `None` with
/// nothing to change. `unused`: where the server says code is unused.
pub fn optimize(text: &str, java: bool, unused: &[Range<usize>]) -> Option<(Range<usize>, String)> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // Each line with where it starts and ends (without its line break).
    let mut lines = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        lines.push((start, start + body.len(), body));
        start += line.len();
    }
    let is_import = |body: &str| body.starts_with("import ");
    let first = lines.iter().position(|(_, _, body)| is_import(body))?;
    let mut last = first;
    for (index, (_, _, body)) in lines.iter().enumerate().skip(first) {
        if is_import(body) {
            last = index;
        } else if !body.trim().is_empty() {
            break;
        }
    }
    let block = lines[first].0..lines[last].1;
    // The code outside the imports, for names used in it.
    let rest = format!("{}\n{}", &text[..block.start], &text[block.end..]);
    let mut kept: Vec<&str> = lines[first..=last]
        .iter()
        .filter(|(_, _, body)| is_import(body))
        .filter(|(from, to, _)| !unused.iter().any(|r| r.start < *to && r.end > *from))
        .filter(|(_, _, body)| used(body, &rest))
        .map(|(_, _, body)| body.trim_end().trim_end_matches(';').trim_end())
        .collect();
    kept.sort_by_key(|line| (group(line, java), line.to_string()));
    kept.dedup();
    let semicolon = if java { ";" } else { "" };
    let mut out = String::new();
    let mut previous = None;
    for line in &kept {
        let group = group(line, java);
        if !out.is_empty() {
            out.push_str(newline);
            if java && previous.is_some_and(|p| p != group) {
                out.push_str(newline);
            }
        }
        out.push_str(line);
        out.push_str(semicolon);
        previous = Some(group);
    }
    (text[block.clone()] != out).then_some((block, out))
}

/// Whether the import on `line` is used in `rest` (the code around the
/// imports): its name (or alias) is there as a word. Wildcards, and Kotlin's
/// operator and delegate functions (used without being written), stay.
fn used(line: &str, rest: &str) -> bool {
    const IMPLICIT: &[&str] = &[
        "getValue", "setValue", "provideDelegate", "invoke", "get", "set", "contains",
        "iterator", "next", "hasNext", "compareTo", "equals", "plus", "minus", "times",
        "div", "rem", "rangeTo", "rangeUntil", "inc", "dec", "unaryPlus", "unaryMinus",
        "not", "plusAssign", "minusAssign", "timesAssign", "divAssign", "remAssign",
    ];
    let path = line
        .trim_start_matches("import ")
        .trim_start_matches("static ")
        .trim()
        .trim_end_matches(';');
    let name = match path.split_once(" as ") {
        Some((_, alias)) => alias.trim(),
        None => path.rsplit('.').next().unwrap_or(path),
    }
    .trim_matches('`');
    if name == "*" || IMPLICIT.contains(&name) || name.starts_with("component") {
        return true;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    rest.match_indices(name).any(|(at, _)| {
        !rest[..at].chars().next_back().is_some_and(word)
            && !rest[at + name.len()..].chars().next().is_some_and(word)
    })
}

/// IntelliJ's default order: Kotlin's others, `java`, `javax`, `kotlin`,
/// aliases; Java's others, `javax`, `java`, statics.
fn group(line: &str, java: bool) -> u8 {
    let path = line.trim_start_matches("import ").trim_start();
    if java {
        if path.starts_with("static ") {
            3
        } else if path.starts_with("javax.") {
            1
        } else if path.starts_with("java.") {
            2
        } else {
            0
        }
    } else if path.contains(" as ") {
        4
    } else if path.starts_with("java.") {
        1
    } else if path.starts_with("javax.") {
        2
    } else if path.starts_with("kotlin.") {
        3
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::optimize;

    #[test]
    fn unused_go_the_rest_sorted_without_wildcards() {
        // Not named in the code: gone, without the server saying so;
        // `getValue` stays (a delegate's `by` uses it).
        let quiet = "package a\n\nimport b.Gone\nimport b.Kept\nimport androidx.compose.runtime.getValue\n\nval k = Kept() // Gone_ish\n";
        let (_, out) = optimize(quiet, false, &[]).unwrap();
        assert_eq!(out, "import androidx.compose.runtime.getValue\nimport b.Kept");
        let text = "package a\n\nimport kotlin.math.abs\nimport b.Zed\nimport java.io.File\nimport b.Alpha\nimport x.Y as Z\nimport b.Alpha\n\nfun f() = Zed(Alpha(), File(\"\"), Z)\n";
        let at = text.find("kotlin.math.abs").unwrap();
        let (range, out) = optimize(text, false, &[at..at + 3]).unwrap();
        assert_eq!(
            &text[range],
            "import kotlin.math.abs\nimport b.Zed\nimport java.io.File\nimport b.Alpha\nimport x.Y as Z\nimport b.Alpha"
        );
        assert_eq!(out, "import b.Alpha\nimport b.Zed\nimport java.io.File\nimport x.Y as Z");
        // Already tidy: nothing to do.
        let tidy = "package a\n\nimport b.A\nimport b.B\n\nval x = A + B\n";
        assert_eq!(optimize(tidy, false, &[]), None);
        // Java: groups apart, semicolons kept; CRLF kept.
        let java = "package a;\r\n\r\nimport static org.X.y;\r\nimport java.util.List;\r\nimport com.b.C;\r\n\r\nclass A { List<C> c = y(); }\r\n";
        let (_, out) = optimize(java, true, &[]).unwrap();
        assert_eq!(out, "import com.b.C;\r\n\r\nimport java.util.List;\r\n\r\nimport static org.X.y;");
    }
}
