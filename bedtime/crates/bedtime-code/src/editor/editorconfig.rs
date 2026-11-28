//! EditorConfig: a file's `indent_style`, `indent_size`,
//! `trim_trailing_whitespace` and `insert_final_newline`, from the
//! `.editorconfig` files in its folder and those above it (up to one with
//! `root = true`), nearer files and later sections winning.
use super::Indentation;
use std::path::Path;

/// What `.editorconfig` says of a file (`None` where it says nothing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditorConfig {
    pub indentation: Option<Indentation>,
    pub trim_trailing_whitespace: Option<bool>,
    pub insert_final_newline: Option<bool>,
    /// `max_line_length` (`off`: none), or for Kotlin detekt's
    /// `maxLineLength`: where the right margin's guide goes.
    pub max_line_length: Option<usize>,
}

impl EditorConfig {
    /// `file`'s properties, read from disk.
    pub fn of(file: &Path) -> Self {
        let mut files = Vec::new();
        let mut folder = file.parent();
        while let Some(at) = folder {
            if let Ok(text) = std::fs::read_to_string(at.join(".editorconfig")) {
                let root = text.lines().any(|line| {
                    let line = line.trim().to_ascii_lowercase().replace(' ', "");
                    line == "root=true"
                });
                files.push((at.to_owned(), text));
                if root {
                    break;
                }
            }
            folder = at.parent();
        }
        // Farthest first, so nearer files override.
        let mut config = EditorConfig::default();
        let (mut style, mut size) = (None, None);
        for (folder, text) in files.iter().rev() {
            let relative = file
                .strip_prefix(folder)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            apply(text, &relative, &mut style, &mut size, &mut config);
        }
        if config.max_line_length.is_none()
            && file.extension().is_some_and(|e| e == "kt" || e == "kts")
        {
            config.max_line_length = detekt_line_length(file);
        }
        config.indentation = match (style.as_deref(), size) {
            (Some("tab"), _) => Some(Indentation::Tabs),
            (_, Some(2)) => Some(Indentation::TwoSpaces),
            (_, Some(4)) => Some(Indentation::FourSpaces),
            (_, Some(8)) => Some(Indentation::EightSpaces),
            (Some("space"), _) => Some(Indentation::FourSpaces),
            _ => None,
        };
        config
    }
}

/// detekt's `MaxLineLength` for a Kotlin file: from the nearest folder above
/// it with `config/detekt/detekt.yml` (or `detekt.yml`), when it's active.
fn detekt_line_length(file: &Path) -> Option<usize> {
    let text = file.ancestors().skip(1).find_map(|folder| {
        ["config/detekt/detekt.yml", "detekt.yml", "config/detekt.yml"]
            .iter()
            .find_map(|name| std::fs::read_to_string(folder.join(name)).ok())
    })?;
    detekt_max_line_length(&text)
}

/// `MaxLineLength`'s `maxLineLength` in a detekt config, unless it's off.
fn detekt_max_line_length(text: &str) -> Option<usize> {
    let mut lines = text.lines().skip_while(|line| line.trim() != "MaxLineLength:");
    let header = lines.next()?;
    let indent = header.len() - header.trim_start().len();
    let mut length = None;
    for line in lines {
        let depth = line.len() - line.trim_start().len();
        if !line.trim().is_empty() && depth <= indent {
            break;
        }
        match line.trim().split_once(':') {
            Some(("active", value)) if value.trim() == "false" => return None,
            Some(("maxLineLength", value)) => length = value.trim().parse().ok(),
            _ => {}
        }
    }
    length
}

/// Apply one file's sections that match `relative` (a path from its folder).
fn apply(
    text: &str,
    relative: &str,
    style: &mut Option<String>,
    size: &mut Option<u32>,
    config: &mut EditorConfig,
) {
    let mut matching = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            matching = section_matches(section, relative);
            continue;
        }
        if !matching {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim().to_ascii_lowercase());
        let flag = match value.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        match key.as_str() {
            "indent_style" => *style = Some(value),
            "indent_size" | "tab_width" if key == "indent_size" || size.is_none() => {
                *size = value.parse().ok().or(*size);
            }
            "trim_trailing_whitespace" => config.trim_trailing_whitespace = flag,
            "insert_final_newline" => config.insert_final_newline = flag,
            "max_line_length" => config.max_line_length = value.parse().ok(),
            _ => {}
        }
    }
}

/// Whether a section's glob matches `relative`: one without `/` matches
/// the file's name at any depth.
fn section_matches(section: &str, relative: &str) -> bool {
    let (pattern, subject) = if section.contains('/') {
        (section.trim_start_matches('/').to_owned(), relative.to_owned())
    } else {
        (section.to_owned(), relative.rsplit('/').next().unwrap_or(relative).to_owned())
    };
    expand_braces(&pattern)
        .iter()
        .any(|alternative| glob(alternative.as_bytes(), subject.as_bytes()))
}

/// `*.{kt,kts}` as `*.kt` and `*.kts`.
fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_owned()];
    };
    let Some(close) = pattern[open..].find('}').map(|c| open + c) else {
        return vec![pattern.to_owned()];
    };
    let (head, tail) = (&pattern[..open], &pattern[close + 1..]);
    pattern[open + 1..close]
        .split(',')
        .flat_map(|choice| expand_braces(&format!("{head}{choice}{tail}")))
        .collect()
}

/// `*` (not across `/`), `**` (across), `?`, and `[...]` sets.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') if pattern.get(1) == Some(&b'*') => {
            let rest = &pattern[2..];
            (0..=text.len()).any(|skip| glob(rest, &text[skip..]))
        }
        Some(b'*') => {
            let rest = &pattern[1..];
            (0..=text.len())
                .take_while(|&skip| skip == 0 || text[skip - 1] != b'/')
                .any(|skip| glob(rest, &text[skip..]))
        }
        Some(b'?') => !text.is_empty() && text[0] != b'/' && glob(&pattern[1..], &text[1..]),
        Some(b'[') => {
            let Some(close) = pattern.iter().position(|&b| b == b']') else {
                return !text.is_empty() && text[0] == b'[' && glob(&pattern[1..], &text[1..]);
            };
            let set = &pattern[1..close];
            let (negated, set) = match set.first() {
                Some(b'!') => (true, &set[1..]),
                _ => (false, set),
            };
            !text.is_empty() && (set.contains(&text[0]) != negated) && glob(&pattern[close + 1..], &text[1..])
        }
        Some(&byte) => !text.is_empty() && text[0] == byte && glob(&pattern[1..], &text[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_match_as_editorconfig_globs() {
        assert!(section_matches("*", "src/main.kt"));
        assert!(section_matches("*.{kt,kts}", "build.gradle.kts"));
        assert!(!section_matches("*.{kt,kts}", "main.rs"));
        assert!(section_matches("src/**.rs", "src/a/b.rs"));
        assert!(!section_matches("src/*.rs", "src/a/b.rs"));
        assert!(section_matches("Makefile", "sub/Makefile"));
        assert!(section_matches("[Mm]akefile", "makefile"));
    }

    #[test]
    fn nearer_files_and_later_sections_win() {
        let dir = std::env::temp_dir().join(format!("bed-editorconfig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::write(
            dir.join(".editorconfig"),
            "root = true\n[*]\nindent_style = space\nindent_size = 4\ninsert_final_newline = true\n[*.md]\ntrim_trailing_whitespace = false\n",
        )
        .unwrap();
        std::fs::write(dir.join("app/.editorconfig"), "[*.kt]\nindent_size = 2\ntrim_trailing_whitespace = true\n").unwrap();
        let kotlin = EditorConfig::of(&dir.join("app/Main.kt"));
        assert_eq!(kotlin.indentation, Some(Indentation::TwoSpaces));
        assert_eq!(kotlin.trim_trailing_whitespace, Some(true));
        assert_eq!(kotlin.insert_final_newline, Some(true));
        let markdown = EditorConfig::of(&dir.join("README.md"));
        assert_eq!(markdown.indentation, Some(Indentation::FourSpaces));
        assert_eq!(markdown.trim_trailing_whitespace, Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detekt_line_length() {
        let config = "style:\n  WildcardImport:\n    active: true\n  MaxLineLength:\n    active: true\n    maxLineLength: 140\n    excludePackageStatements: true\n  Other:\n    maxLineLength: 3\n";
        assert_eq!(super::detekt_max_line_length(config), Some(140));
        assert_eq!(super::detekt_max_line_length("  MaxLineLength:\n    active: false\n    maxLineLength: 99\n"), None);
    }
}
