//! Link recognition uses terminal cells, so hit testing follows grapheme widths
//! and soft-wrapped rows rather than treating the viewport as unrelated strings.

use std::path::PathBuf;

pub struct LinkCell<'a> {
    pub text: &'a str,
    /// Continuation cells have width zero and are skipped.
    pub width: u8,
    pub explicit: Option<&'a str>,
}

pub struct LinkRow<'a> {
    pub cells: Vec<LinkCell<'a>>,
    /// This row continues onto the next row without a newline.
    pub wrapped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub row: usize,
    pub col: usize,
    pub end_col: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLink {
    pub target: String,
    pub spans: Vec<LinkSpan>,
    pub explicit: bool,
}

impl TerminalLink {
    pub fn contains(&self, row: usize, col: usize) -> bool {
        self.spans
            .iter()
            .any(|span| span.row == row && span.col <= col && col < span.end_col)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    External(String),
    File {
        host: Option<String>,
        path: PathBuf,
        /// Zero-based line and byte column, matching editor coordinates.
        position: Option<(i32, i32)>,
    },
    /// A JVM stack frame's source, `at com.foo.Bar.baz(Bar.kt:42)`: a file
    /// name only, found in the project (preferring one in `package`'s
    /// folders), as IntelliJ's console does.
    Source {
        file: String,
        package: Vec<String>,
        position: Option<(i32, i32)>,
    },
}

/// Only schemes with a defined opening action cross the host boundary. In
/// particular an OSC 8 label cannot launch an arbitrary executable URI scheme.
pub fn classify_link(target: &str) -> Option<LinkTarget> {
    if target.chars().any(char::is_control) {
        return None;
    }
    let (scheme, remainder) = target.split_once(':').unwrap_or(("", ""));
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let authority = remainder
            .strip_prefix("//")?
            .split(['/', '?', '#'])
            .next()?;
        return (!authority.is_empty()).then(|| LinkTarget::External(target.into()));
    }
    if scheme.eq_ignore_ascii_case("mailto") {
        return (!remainder.is_empty()).then(|| LinkTarget::External(target.into()));
    }
    if !scheme.eq_ignore_ascii_case("file") {
        return classify_frame(target).or_else(|| classify_path(target));
    }
    // `file:///path`, `file://host/path`, or Java's `file:/C:/path`.
    let (host, path) = match remainder.strip_prefix("//") {
        Some(path_and_host) => path_and_host.split_once('/')?,
        None => ("", remainder.strip_prefix('/')?),
    };
    let path = format!("/{path}");
    // A fragment identifies a location within a file; it is not part of its path.
    let mut position = path
        .split_once('#')
        .and_then(|(_, fragment)| parse_position(fragment.strip_prefix('L').unwrap_or(fragment)));
    let mut path = decode_percent(path.split(['?', '#']).next()?)?;
    if path.as_bytes().contains(&0) {
        return None;
    }
    // `/C:/Users/...`: a Windows drive, after the URI's root.
    if is_drive(&path[1..]) {
        path.remove(0);
    }
    // Kotlin's and Gradle's `file:///C:/A.kt:12:5`: the location follows the
    // path, as it does a plain one.
    if position.is_none()
        && let Some((file, location)) = split_location(&path)
    {
        position = Some(location);
        path = file.to_owned();
    }
    Some(LinkTarget::File {
        host: if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
            None
        } else {
            Some(host.into())
        },
        path: PathBuf::from(path),
        position,
    })
}

/// `C:\` or `C:/`: a Windows path's drive.
fn is_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// A path's `:line` or `:line:col` suffix, split off.
fn split_location(path: &str) -> Option<(&str, (i32, i32))> {
    let start = if is_drive(path) { 2 } else { 0 };
    let colon = start + path[start..].find(':')?;
    Some((&path[..colon], parse_position(&path[colon + 1..])?))
}

/// A JVM stack frame, `com.foo.Bar.baz(Bar.kt:42)` (`at` before it is a
/// word of its own): the source file it names, to be found in the project.
fn classify_frame(target: &str) -> Option<LinkTarget> {
    let (method, location) = target.strip_suffix(')')?.split_once('(')?;
    let (file, line) = match location.split_once(':') {
        Some((file, line)) => (file, Some(parse_position(line)?)),
        None => (location, None),
    };
    let (_, extension) = file.rsplit_once('.')?;
    if file.is_empty()
        || extension.is_empty()
        || !extension.chars().all(|c| c.is_ascii_alphanumeric())
        || file.contains(['/', '\\', ' ', '(', ')'])
    {
        return None;
    }
    // `java.base/java.lang.Thread.run`: a module, then the class's package,
    // the class and the method.
    let qualified = method.rsplit('/').next()?;
    let parts: Vec<&str> = qualified.split('.').collect();
    if parts.len() < 2
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '<' | '>' | '-')))
    {
        return None;
    }
    Some(LinkTarget::Source {
        file: file.into(),
        package: parts[..parts.len() - 2].iter().map(|part| (*part).into()).collect(),
        position: line,
    })
}

/// Where in a stack frame's text its link is: the `Bar.kt:42` in its
/// parentheses, as IntelliJ underlines it.
fn frame_link_range(target: &str) -> Option<(usize, usize)> {
    classify_frame(target)?;
    Some((target.find('(')? + 1, target.len() - 1))
}

fn parse_position(text: &str) -> Option<(i32, i32)> {
    let (line, column) = text.split_once([':', 'C']).unwrap_or((text, "1"));
    let coordinate = |value: &str| {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value
            .parse::<i32>()
            .ok()?
            .checked_sub(1)
            .filter(|value| *value >= 0)
    };
    Some((coordinate(line)?, coordinate(column)?))
}

fn classify_path(target: &str) -> Option<LinkTarget> {
    // A colon is allowed only in a numeric location suffix (and a Windows
    // drive, `C:\`). This also keeps unsupported URI schemes from being
    // interpreted as local paths.
    let drive = if is_drive(target) { 2 } else { 0 };
    let (path, position) = if target[drive..].contains(':') {
        let (path, location) = split_location(target)?;
        (path, Some(location))
    } else {
        (target, None)
    };
    // Windows separates with either slash (rustc prints `src\main.rs`).
    let separators = ['/', '\\'];
    if path.is_empty()
        || path.ends_with(separators)
        || path
            .chars()
            .any(|character| matches!(character, '?' | '#' | '*' | '=' | '|'))
        || path
            .split(separators)
            .all(|part| part.is_empty() || matches!(part, "." | ".." | "~"))
    {
        return None;
    }
    let name = path.rsplit(separators).next()?;
    if !path.contains(separators)
        && (!name
            .chars()
            .any(|character| character.is_alphabetic() || character == '_')
            || (!name.contains('.')
                && !matches!(
                    name,
                    "Makefile"
                        | "Dockerfile"
                        | "Justfile"
                        | "Gemfile"
                        | "Rakefile"
                        | "README"
                        | "LICENSE"
                        | "NOTICE"
                )))
    {
        return None;
    }
    Some(LinkTarget::File {
        host: None,
        path: PathBuf::from(path),
        position,
    })
}

/// The file a printed path names: as it is when absolute (`~` is home),
/// else in the shell's directory, else in the project's, else the project
/// file whose path ends with it (a tool may print paths from another
/// folder of the build, as rustc does from a workspace member).
pub fn resolve_file(
    path: &std::path::Path,
    directory: Option<&std::path::Path>,
    root: Option<&std::path::Path>,
) -> Option<PathBuf> {
    let text = path.to_string_lossy();
    let path = match text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        Some(rest) => std::env::home_dir()?.join(rest),
        None => path.to_path_buf(),
    };
    let found = if path.is_absolute() {
        Some(path.clone()).filter(|path| path.is_file())
    } else {
        [directory, root]
            .into_iter()
            .flatten()
            .map(|folder| folder.join(&path))
            .find(|candidate| candidate.is_file())
            .or_else(|| {
                let wanted: Vec<_> = normal_components(&path);
                let mut found = None;
                walk_project(root?, &mut |candidate| {
                    let parts = normal_components(candidate);
                    if parts.ends_with(&wanted) {
                        found = Some(candidate.to_path_buf());
                    }
                    found.is_some()
                });
                found
            })
    };
    // One spelling of a path (`C:\a\b.rs`, not `C:/a/./b.rs`), so it's the
    // same document as when opened otherwise.
    found.map(|path| path.components().collect())
}

/// A JVM stack frame's source file in the project at `root`: named `file`,
/// in `package`'s folders if there is one (`com/foo/Bar.kt`), else the
/// first one found.
pub fn find_source(root: &std::path::Path, file: &str, package: &[String]) -> Option<PathBuf> {
    let mut first = None;
    let mut packaged = None;
    walk_project(root, &mut |candidate| {
        if candidate.file_name().is_some_and(|name| name == file) {
            let folders = normal_components(candidate.parent().unwrap_or(candidate));
            if folders.ends_with(package) {
                packaged = Some(candidate.to_path_buf());
            } else if first.is_none() {
                first = Some(candidate.to_path_buf());
            }
        }
        packaged.is_some()
    });
    packaged
        .or(first)
        .map(|path| path.components().collect())
}

fn normal_components(path: &std::path::Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// Every file under `root`, but in hidden folders and build output, until
/// `visit` says it's done (or a great many files have been seen).
fn walk_project(root: &std::path::Path, visit: &mut dyn FnMut(&std::path::Path) -> bool) {
    const SKIPPED: [&str; 5] = ["build", "target", "node_modules", "out", "bin"];
    let mut folders = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            seen += 1;
            if seen > 200_000 {
                return;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !name.starts_with('.') && !SKIPPED.contains(&name.as_ref()) {
                    folders.push(entry.path());
                }
            } else if visit(&entry.path()) {
                return;
            }
        }
    }
}

fn decode_percent(text: &str) -> Option<String> {
    let source = text.as_bytes();
    let mut bytes = Vec::with_capacity(source.len());
    let mut at = 0;
    while at < source.len() {
        if source[at] == b'%' {
            let high = char::from(*source.get(at + 1)?).to_digit(16)?;
            let low = char::from(*source.get(at + 2)?).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
            at += 3;
        } else {
            bytes.push(source[at]);
            at += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

struct CellBytes {
    start: usize,
    end: usize,
    span: LinkSpan,
    explicit: bool,
}

pub fn collect_links(rows: &[LinkRow<'_>]) -> Vec<TerminalLink> {
    let mut links: Vec<TerminalLink> = Vec::new();
    let mut text = String::new();
    let mut mapping: Vec<CellBytes> = Vec::new();
    let mut explicit: Option<TerminalLink> = None;
    for (row_index, row) in rows.iter().enumerate() {
        for (col, cell) in row.cells.iter().enumerate() {
            if cell.width == 0 {
                continue;
            }
            let span = LinkSpan {
                row: row_index,
                col,
                end_col: col + usize::from(cell.width),
            };
            match (cell.explicit, explicit.as_mut()) {
                (Some(target), Some(link)) if link.target == target => {
                    append_span(&mut link.spans, span)
                }
                (Some(target), _) => {
                    if let Some(link) = explicit.take() {
                        links.push(link);
                    }
                    explicit = Some(TerminalLink {
                        target: target.into(),
                        spans: vec![span],
                        explicit: true,
                    });
                }
                (None, _) => {
                    if let Some(link) = explicit.take() {
                        links.push(link);
                    }
                }
            }
            let start = text.len();
            text.push_str(cell.text);
            mapping.push(CellBytes {
                start,
                end: text.len(),
                span,
                explicit: cell.explicit.is_some(),
            });
        }
        if !row.wrapped || row_index + 1 == rows.len() {
            recognize_plain(&text, &mapping, &mut links);
            text.clear();
            mapping.clear();
            if let Some(link) = explicit.take() {
                links.push(link);
            }
        }
    }
    links
}

fn append_span(spans: &mut Vec<LinkSpan>, span: LinkSpan) {
    if let Some(previous) = spans.last_mut()
        && previous.row == span.row
        && previous.end_col == span.col
    {
        previous.end_col = span.end_col;
    } else {
        spans.push(span);
    }
}

fn recognize_plain(text: &str, mapping: &[CellBytes], links: &mut Vec<TerminalLink>) {
    let mut at = 0;
    while at < text.len() {
        let character = text[at..].chars().next().unwrap();
        if character.is_whitespace()
            || character.is_control()
            || matches!(character, '<' | '>' | '`' | '(' | '[' | '{' | '=')
        {
            at += character.len_utf8();
            continue;
        }
        let quote = matches!(character, '"' | '\'').then_some(character);
        if quote.is_some() {
            at += character.len_utf8();
        }
        let uri = ["https://", "http://", "mailto:", "file:/"]
            .iter()
            .any(|scheme| {
                text[at..]
                    .get(..scheme.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
            });
        let mut end = at;
        for character in text[end..].chars() {
            let delimiter = if let Some(quote) = quote {
                character == quote || character.is_control()
            } else {
                character.is_whitespace()
                    || character.is_control()
                    || matches!(character, '<' | '>' | '"' | '\'' | '`')
                    || (!uri && character == '=')
            };
            if delimiter {
                break;
            }
            end += character.len_utf8();
        }
        let scanned_end = end;
        let end = if quote.is_some() {
            end
        } else {
            trim_punctuation(text, at, end)
        };
        let candidate = &text[at..end];
        // A stack frame's link is its `Bar.kt:42`, not the method before it.
        let (shown_start, shown_end) = frame_link_range(candidate)
            .map_or((at, end), |(start, finish)| (at + start, at + finish));
        let cells = mapping
            .iter()
            .filter(|cell| cell.start < shown_end && shown_start < cell.end)
            .collect::<Vec<_>>();
        if classify_link(candidate).is_some() && !cells.iter().any(|cell| cell.explicit) {
            let mut spans = Vec::new();
            for cell in cells {
                append_span(&mut spans, cell.span);
            }
            links.push(TerminalLink {
                target: candidate.into(),
                spans,
                explicit: false,
            });
        }
        // Advance beyond the whole scanned token, including trailing punctuation.
        at = scanned_end;
        if at < text.len() {
            at += text[at..].chars().next().unwrap().len_utf8();
        }
    }
}

fn trim_punctuation(text: &str, start: usize, mut end: usize) -> usize {
    while end > start {
        let candidate = &text[start..end];
        let character = candidate.chars().next_back().unwrap();
        let unmatched = match character {
            ')' => candidate.matches(')').count() > candidate.matches('(').count(),
            ']' => candidate.matches(']').count() > candidate.matches('[').count(),
            '}' => candidate.matches('}').count() > candidate.matches('{').count(),
            _ => false,
        };
        if unmatched || matches!(character, '.' | ',' | ';' | ':' | '!' | '?') {
            end -= character.len_utf8();
        } else {
            break;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, wrapped: bool) -> LinkRow<'_> {
        LinkRow {
            cells: text
                .char_indices()
                .map(|(offset, character)| LinkCell {
                    text: &text[offset..offset + character.len_utf8()],
                    width: 1,
                    explicit: None,
                })
                .collect(),
            wrapped,
        }
    }

    #[test]
    fn links_continue_over_soft_wraps_but_not_hard_newlines() {
        let rows = [
            row("see https://example.", true),
            row("com/path end", false),
        ];
        let links = collect_links(&rows);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target, "https://example.com/path");
        assert!(links[0].contains(0, 4));
        assert!(links[0].contains(1, 7));
        assert!(!links[0].contains(1, 8));
        let rows = [row("https://example.com", false), row("/unrelated", false)];
        assert_eq!(collect_links(&rows)[0].target, "https://example.com");
    }

    #[test]
    fn explicit_labels_take_priority_and_cover_wide_graphemes() {
        let mut rows = vec![row("https://example.com", false)];
        for cell in &mut rows[0].cells {
            cell.explicit = Some("https://different.example");
        }
        let links = collect_links(&rows);
        assert_eq!(links.len(), 1);
        assert!(links[0].explicit);
        assert_eq!(links[0].target, "https://different.example");
        let rows = [LinkRow {
            cells: vec![
                LinkCell {
                    text: "👩‍💻",
                    width: 2,
                    explicit: Some("https://example.com"),
                },
                LinkCell {
                    text: "",
                    width: 0,
                    explicit: None,
                },
                LinkCell {
                    text: "!",
                    width: 1,
                    explicit: None,
                },
            ],
            wrapped: false,
        }];
        let links = collect_links(&rows);
        assert!(links[0].contains(0, 1));
        assert!(!links[0].contains(0, 2));
    }

    #[test]
    fn prose_punctuation_and_balanced_url_parentheses_are_distinguished() {
        let rows = [row(
            "(https://example.com/a_(b)). https://other.example/!",
            false,
        )];
        let links = collect_links(&rows);
        assert_eq!(
            links
                .iter()
                .map(|link| link.target.as_str())
                .collect::<Vec<_>>(),
            ["https://example.com/a_(b)", "https://other.example/",]
        );
        let links = collect_links(&[row("URL=https://example.com/?a=1 FILE=src/main.rs", false)]);
        assert_eq!(
            links
                .iter()
                .map(|link| link.target.as_str())
                .collect::<Vec<_>>(),
            ["https://example.com/?a=1", "src/main.rs"]
        );
    }

    #[test]
    fn files_decode_paths_and_preserve_remote_host_for_workbench_routing() {
        assert_eq!(
            classify_link("file:///tmp/a%20b.rs#L10"),
            Some(LinkTarget::File {
                host: None,
                path: "/tmp/a b.rs".into(),
                position: Some((9, 0)),
            })
        );
        assert_eq!(
            classify_link("file://devbox/home/user/main.rs"),
            Some(LinkTarget::File {
                host: Some("devbox".into()),
                path: "/home/user/main.rs".into(),
                position: None,
            })
        );
        assert!(classify_link("file:///tmp/%00").is_none());
        assert!(classify_link("javascript:alert(1)").is_none());
        assert!(classify_link("https:///path").is_none());
        assert!(classify_link("file:///tmp/%XX").is_none());
    }

    #[test]
    fn bare_paths_and_locations_are_detected_in_diagnostic_output() {
        let rows = [row(
            "--> src/main.rs:42:7: error; (/tmp/log.txt:3), ./readme.md ../lib.rs ~/notes.txt main.rs Makefile:2 1.23 ordinary words",
            false,
        )];
        let links = collect_links(&rows);
        assert_eq!(
            links
                .iter()
                .map(|link| link.target.as_str())
                .collect::<Vec<_>>(),
            [
                "src/main.rs:42:7",
                "/tmp/log.txt:3",
                "./readme.md",
                "../lib.rs",
                "~/notes.txt",
                "main.rs",
                "Makefile:2",
            ]
        );
        assert_eq!(
            classify_link(&links[0].target),
            Some(LinkTarget::File {
                host: None,
                path: "src/main.rs".into(),
                position: Some((41, 6)),
            })
        );
        for invalid in [
            "main.rs:0",
            "main.rs:2:0",
            "main.rs:2147483648",
            "main.rs:2:3:4",
            "main.rs:no",
            "javascript:1",
            "data:text/plain,x",
            ".",
            "..",
            "/",
            "~/",
            "1.23",
        ] {
            assert!(classify_link(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn paths_wrap_and_quoted_paths_keep_spaces_and_literal_percent_signs() {
        let rows = [
            row("src/long/", true),
            row("main.rs:12:4 \"my files/100%.rs:2\"", false),
        ];
        let links = collect_links(&rows);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].target, "src/long/main.rs:12:4");
        assert!(links[0].contains(1, 0));
        assert_eq!(
            classify_link(&links[1].target),
            Some(LinkTarget::File {
                host: None,
                path: "my files/100%.rs".into(),
                position: Some((1, 0)),
            })
        );
        assert_eq!(
            collect_links(&[row("src/long/", false), row("main.rs:12", false)]).len(),
            1
        );
    }

    fn targets(text: &str) -> Vec<String> {
        collect_links(&[row(text, false)])
            .into_iter()
            .map(|link| link.target)
            .collect()
    }

    fn file(path: &str, position: Option<(i32, i32)>) -> Option<LinkTarget> {
        Some(LinkTarget::File {
            host: None,
            path: path.into(),
            position,
        })
    }

    #[test]
    fn windows_paths_rustc_and_kotlin_diagnostics_are_links_with_locations() {
        // rustc on Windows, PowerShell's errors, absolute paths either way.
        assert_eq!(
            targets(r"  --> src\main.rs:12:5 At C:\work\b.ps1:3 char:1 D:/x/y.kt:4"),
            [r"src\main.rs:12:5", r"C:\work\b.ps1:3", "D:/x/y.kt:4"]
        );
        assert_eq!(classify_link(r"src\main.rs:12:5"), file(r"src\main.rs", Some((11, 4))));
        assert_eq!(classify_link(r"C:\work\b.ps1:3"), file(r"C:\work\b.ps1", Some((2, 0))));
        assert_eq!(classify_link(r"C:\work\b.ps1"), file(r"C:\work\b.ps1", None));
        // Kotlin (Gradle): `e: file:///C:/.../A.kt:12:5 message`.
        let line = "e: file:///C:/Users/me/My%20App/A.kt:12:5 Unresolved reference 'x'.";
        assert_eq!(targets(line), ["file:///C:/Users/me/My%20App/A.kt:12:5"]);
        assert_eq!(
            classify_link("file:///C:/Users/me/My%20App/A.kt:12:5"),
            file("C:/Users/me/My App/A.kt", Some((11, 4)))
        );
        // Java's own `file:/C:/...`, and a Unix one with its location.
        assert_eq!(classify_link("file:/C:/a/B.java"), file("C:/a/B.java", None));
        assert_eq!(classify_link("file:///tmp/a.kt:3"), file("/tmp/a.kt", Some((2, 0))));
        for invalid in ["C:", r"C:\", "C:/x/y.kt:no", "e:"] {
            assert!(classify_link(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn stack_frames_link_their_source_file_found_by_name() {
        let line = "\tat com.foo.Bar$Inner.baz(Bar.kt:42) at java.base/java.lang.Thread.run(Thread.java:1583) (Native Method)";
        let links = collect_links(&[row(line, false)]);
        assert_eq!(links.len(), 2);
        assert_eq!(
            classify_link(&links[0].target),
            Some(LinkTarget::Source {
                file: "Bar.kt".into(),
                package: vec!["com".into(), "foo".into()],
                position: Some((41, 0)),
            })
        );
        // Only `Bar.kt:42` is the link, as IntelliJ underlines it.
        let start = line.find("Bar.kt").unwrap();
        assert_eq!(
            links[0].spans,
            [LinkSpan { row: 0, col: start, end_col: start + "Bar.kt:42".len() }]
        );
        assert_eq!(
            classify_link(&links[1].target),
            Some(LinkTarget::Source {
                file: "Thread.java".into(),
                package: vec!["java".into(), "lang".into()],
                position: Some((1582, 0)),
            })
        );
        assert!(classify_link("foo(bar)").is_none());
        assert!(classify_link("a.b(c d.kt:1)").is_none());
    }

    #[test]
    fn printed_paths_and_frames_resolve_in_the_shell_folder_then_the_project() {
        let root = std::env::temp_dir().join(format!("bed-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in [
            "app/src/main.rs",
            "lib/src/com/foo/Bar.kt",
            "other/Bar.kt",
            "build/gen/com/foo/Gen.kt",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x\n").unwrap();
        }
        let canonical = |file: &str| -> PathBuf { root.join(file).components().collect() };
        let app = root.join("app");
        // In the shell's folder, in the project's, or ending a project path.
        assert_eq!(
            resolve_file("src/main.rs".as_ref(), Some(&app), Some(&root)),
            Some(canonical("app/src/main.rs"))
        );
        assert_eq!(
            resolve_file(r"app\src\main.rs".as_ref(), Some(&root.join("lib")), Some(&root)),
            Some(canonical("app/src/main.rs"))
        );
        assert_eq!(
            resolve_file("src/main.rs".as_ref(), Some(&root.join("lib")), Some(&root)),
            Some(canonical("app/src/main.rs"))
        );
        assert_eq!(resolve_file("src/none.rs".as_ref(), None, Some(&root)), None);
        // A frame's file: the one in its package's folder.
        let package = ["com".to_owned(), "foo".to_owned()];
        assert_eq!(find_source(&root, "Bar.kt", &package), Some(canonical("lib/src/com/foo/Bar.kt")));
        assert!(find_source(&root, "Bar.kt", &[]).is_some());
        // Not build output.
        assert_eq!(find_source(&root, "Gen.kt", &package), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_url_fragments_and_explicit_labels_retain_locations() {
        for (fragment, position) in [
            ("L10", Some((9, 0))),
            ("L10C3", Some((9, 2))),
            ("10:3", Some((9, 2))),
            ("L0", None),
            ("section", None),
        ] {
            assert_eq!(
                classify_link(&format!("file:///tmp/a.rs#{fragment}")),
                Some(LinkTarget::File {
                    host: None,
                    path: "/tmp/a.rs".into(),
                    position,
                })
            );
        }
        let mut label = row("source", false);
        for cell in &mut label.cells {
            cell.explicit = Some("file:///tmp/a.rs#L10C3");
        }
        let links = collect_links(&[label]);
        assert_eq!(links.len(), 1);
        assert!(links[0].explicit);
        assert_eq!(
            classify_link(&links[0].target),
            Some(LinkTarget::File {
                host: None,
                path: "/tmp/a.rs".into(),
                position: Some((9, 2)),
            })
        );
    }
}
