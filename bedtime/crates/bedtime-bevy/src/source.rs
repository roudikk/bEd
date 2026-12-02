//! Edits made in the editor, written back into the game's Rust code: the
//! literal a value comes from is found and rewritten. Values a game computes
//! (rather than writes down) can't be: those are reported, with where the
//! type is defined.
use std::path::{Path, PathBuf};

/// A place in a file: byte range of the text to replace, and its line.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub file: PathBuf,
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub text: String,
}

/// The game's Rust files: under each package's folder, not in `target`.
pub fn rust_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = dirs.to_vec();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if !matches!(name.as_str(), "target" | ".git" | "node_modules" | "assets")
                    && !name.starts_with('.')
                {
                    stack.push(path);
                }
            } else if name.ends_with(".rs") {
                out.push(path);
            }
            if out.len() > 20_000 {
                return out;
            }
        }
    }
    out.sort();
    out
}

fn line_of(text: &str, at: usize) -> u32 {
    text[..at.min(text.len())]
        .bytes()
        .filter(|b| *b == b'\n')
        .count() as u32
        + 1
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Where `struct Name` or `enum Name` is declared.
pub fn find_definition(files: &[PathBuf], name: &str) -> Option<(PathBuf, u32)> {
    let name = name.split('<').next().unwrap_or(name);
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for keyword in ["struct ", "enum "] {
            let mut from = 0;
            while let Some(found) = text[from..].find(keyword) {
                let at = from + found;
                from = at + keyword.len();
                let before_ok = at == 0 || !is_ident(text.as_bytes()[at - 1]);
                let rest = &text[at + keyword.len()..];
                if before_ok
                    && rest.starts_with(name)
                    && rest
                        .as_bytes()
                        .get(name.len())
                        .is_none_or(|c| !is_ident(*c))
                {
                    return Some((file.clone(), line_of(&text, at)));
                }
            }
        }
    }
    None
}

/// The index just past the bracket matching the one at `open`, skipping
/// strings, chars and comments.
fn matching(text: &[u8], open: usize) -> Option<usize> {
    let (o, c) = match text[open] {
        b'{' => (b'{', b'}'),
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let mut depth = 0i32;
    let mut i = open;
    while i < text.len() {
        match text[i] {
            b'"' => {
                i += 1;
                while i < text.len() && text[i] != b'"' {
                    if text[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'/') => {
                while i < text.len() && text[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'*') => {
                while i + 1 < text.len() && !(text[i] == b'*' && text[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            x if x == o => depth += 1,
            x if x == c => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The top-level items of a bracketed list (`{ a: 1, b: X { .. } }` or
/// `(1.0, 2.0)`), as byte ranges of each item, trimmed.
fn items(text: &[u8], open: usize) -> Vec<(usize, usize)> {
    let Some(close) = matching(text, open) else {
        return Vec::new();
    };
    let inner_end = close - 1;
    let mut out = Vec::new();
    let mut start = open + 1;
    let mut i = open + 1;
    while i < inner_end {
        match text[i] {
            b'{' | b'(' | b'[' => {
                i = matching(text, i).unwrap_or(inner_end);
                continue;
            }
            b'"' => {
                i += 1;
                while i < inner_end && text[i] != b'"' {
                    if text[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'/') => {
                while i < inner_end && text[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b',' => {
                out.push(trim(text, start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let last = trim(text, start, inner_end);
    if last.0 < last.1 {
        out.push(last);
    }
    out.retain(|(s, e)| s < e);
    out
}

fn trim(text: &[u8], mut start: usize, mut end: usize) -> (usize, usize) {
    // Leading whitespace and line comments.
    loop {
        while start < end && text[start].is_ascii_whitespace() {
            start += 1;
        }
        if start + 1 < end && text[start] == b'/' && text[start + 1] == b'/' {
            while start < end && text[start] != b'\n' {
                start += 1;
            }
            continue;
        }
        break;
    }
    while end > start && text[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    (start, end)
}

/// Inside a struct literal's braces at `open`, the value of `field`.
fn field_value(text: &[u8], open: usize, field: &str) -> Option<(usize, usize)> {
    for (start, end) in items(text, open) {
        let item = std::str::from_utf8(&text[start..end]).ok()?;
        let Some(colon) = item.find(':') else {
            continue;
        };
        if item[..colon].trim() == field && !item[colon..].starts_with("::") {
            let (s, e) = trim(text, start + colon + 1, end);
            return Some((s, e));
        }
    }
    None
}

/// Follows `path` (`.a.b`, `.0`) into the expression at `range`: struct
/// literals by field, and the arguments of `Vec3::new(x, y, z)`-like calls by
/// `x`/`y`/`z`/`w` or index.
fn descend(text: &[u8], range: (usize, usize), path: &[&str]) -> Option<(usize, usize)> {
    let Some((first, rest)) = path.split_first() else {
        return Some(range);
    };
    let expr = std::str::from_utf8(&text[range.0..range.1]).ok()?;
    // `Type { .. }`
    if let Some(brace) = expr.find('{') {
        let head = expr[..brace].trim();
        if !head.contains('(')
            && head
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
        {
            let open = range.0 + brace;
            let value = field_value(text, open, first)?;
            return descend(text, value, rest);
        }
    }
    // `f(a, b, c)`
    if let Some(paren) = expr.find('(') {
        let open = range.0 + paren;
        let args = items(text, open);
        let index = match *first {
            "x" | "red" | "0" => 0,
            "y" | "green" | "1" => 1,
            "z" | "blue" | "2" => 2,
            "w" | "alpha" | "3" => 3,
            other => other.parse().ok()?,
        };
        let arg = *args.get(index)?;
        return descend(text, arg, rest);
    }
    None
}

/// Every struct literal of `ty` in `text` (and `Self { .. }` inside
/// `impl Default for ty`): the index of its opening brace.
fn literals(text: &str, ty: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(ty) {
        let at = from + found;
        from = at + ty.len();
        if at > 0 && (is_ident(bytes[at - 1]) || bytes[at - 1] == b'\'') {
            continue;
        }
        let after = &text[at + ty.len()..];
        if after.as_bytes().first().is_some_and(|c| is_ident(*c)) {
            continue;
        }
        let spaces = after.len() - after.trim_start().len();
        if !after.trim_start().starts_with('{') {
            continue;
        }
        // Not its declaration.
        let before = text[..at].trim_end();
        if before.ends_with("struct")
            || before.ends_with("enum")
            || before.ends_with("for")
            || before.ends_with("impl")
        {
            continue;
        }
        out.push(at + ty.len() + spaces);
    }
    // `impl Default for Ty { fn default() -> Self { Self { .. } } }`
    let header = format!("impl Default for {ty}");
    let mut from = 0;
    while let Some(found) = text[from..].find(&header) {
        let at = from + found;
        from = at + header.len();
        let Some(open) = text[at..].find('{').map(|o| at + o) else {
            continue;
        };
        let Some(close) = matching(bytes, open) else {
            continue;
        };
        let body = &text[open..close];
        let mut inner = 0;
        while let Some(found) = body[inner..].find("Self") {
            let s = inner + found;
            inner = s + 4;
            let after = body[s + 4..].trim_start();
            if after.starts_with('{') {
                let spaces = body[s + 4..].len() - after.len();
                out.push(open + s + 4 + spaces);
            }
        }
    }
    out
}

/// Where `ty`'s `path` (`.speed`, `.translation.x`) is written as a literal.
pub fn find_field(files: &[PathBuf], ty: &str, path: &str) -> Vec<Site> {
    let ty = ty.split('<').next().unwrap_or(ty);
    let segments: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        if !text.contains(ty) {
            continue;
        }
        let bytes = text.as_bytes();
        for open in literals(&text, ty) {
            let Some(value) = field_value(bytes, open, segments[0]) else {
                continue;
            };
            if let Some((s, e)) = descend(bytes, value, &segments[1..]) {
                out.push(Site {
                    file: file.clone(),
                    start: s,
                    end: e,
                    line: line_of(&text, s),
                    text: text[s..e].to_string(),
                });
            }
        }
    }
    out
}

/// An entity's `Transform` in the code that spawns it, found by its name:
/// the `Transform::…(…)` in the same `spawn(…)` as `Name::new("name")`.
pub fn find_transform(files: &[PathBuf], name: &str) -> Vec<Site> {
    let needle = format!(
        "Name::new(\"{}\")",
        name.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let mut out = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let bytes = text.as_bytes();
        let mut from = 0;
        while let Some(found) = text[from..].find(&needle) {
            let at = from + found;
            from = at + needle.len();
            // The tuple or call holding the name.
            let Some(open) = enclosing_open(bytes, at) else {
                continue;
            };
            for (s, e) in items(bytes, open) {
                let item = &text[s..e];
                if item.starts_with("Transform::") || item.starts_with("Transform {") {
                    out.push(Site {
                        file: file.clone(),
                        start: s,
                        end: e,
                        line: line_of(&text, s),
                        text: item.to_string(),
                    });
                }
            }
        }
    }
    out
}

/// The `(` or `[` that opens the list `at` is an item of.
fn enclosing_open(text: &[u8], at: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = at;
    while i > 0 {
        i -= 1;
        match text[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    return (text[i] != b'{').then_some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// A literal's value, for matching against what the game had.
pub fn literal_number(text: &str) -> Option<f64> {
    let t: String = text.chars().filter(|c| *c != '_').collect();
    let t = t
        .trim_end_matches("f32")
        .trim_end_matches("f64")
        .trim_end_matches("usize")
        .trim_end_matches("isize")
        .trim_end_matches("u8")
        .trim_end_matches("u16")
        .trim_end_matches("u32")
        .trim_end_matches("u64")
        .trim_end_matches("i8")
        .trim_end_matches("i16")
        .trim_end_matches("i32")
        .trim_end_matches("i64");
    let (negative, t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest.trim()),
        None => (false, t),
    };
    let v: f64 = t.parse().ok()?;
    Some(if negative { -v } else { v })
}

/// `value` written the way `old` was: a float stays a float (with its
/// suffix), an integer an integer.
pub fn format_like(old: &str, value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::String(s) => Some(format!("{s:?}")),
        serde_json::Value::Number(n) => {
            let v = n.as_f64()?;
            let suffix = [
                "f32", "f64", "usize", "isize", "u8", "u16", "u32", "u64", "i8", "i16", "i32",
                "i64",
            ]
            .into_iter()
            .find(|s| old.ends_with(s))
            .unwrap_or("");
            let float =
                old.contains('.') || suffix.starts_with('f') || n.is_f64() && v.fract() != 0.0;
            let body = if float {
                let mut s = format!("{}", (v * 1e6).round() / 1e6);
                if !s.contains('.') && !s.contains('e') {
                    s.push_str(".0");
                }
                s
            } else {
                format!("{}", v.round() as i64)
            };
            Some(format!("{body}{suffix}"))
        }
        _ => None,
    }
}

/// Replaces each site's text (sites in one file, from the end, so earlier
/// offsets hold).
pub fn apply(sites: &mut [(Site, String)]) -> Result<Vec<PathBuf>, String> {
    sites.sort_by(|a, b| (&a.0.file, b.0.start).cmp(&(&b.0.file, a.0.start)));
    let mut changed = Vec::new();
    let mut i = 0;
    while i < sites.len() {
        let file = sites[i].0.file.clone();
        let mut text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        while i < sites.len() && sites[i].0.file == file {
            let (site, new) = &sites[i];
            if text.get(site.start..site.end) != Some(site.text.as_str()) {
                return Err(format!("{} changed since it was read", file.display()));
            }
            text.replace_range(site.start..site.end, new);
            i += 1;
        }
        std::fs::write(&file, text).map_err(|e| e.to_string())?;
        changed.push(file);
    }
    Ok(changed)
}

/// A `Transform` written out: `from_xyz`, with rotation and scale when
/// they aren't the identity.
pub fn transform_code(translation: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> String {
    let f = |v: f32| {
        let mut s = format!("{}", (v as f64 * 1e4).round() / 1e4);
        if !s.contains('.') {
            s.push_str(".0");
        }
        s
    };
    let mut code = format!(
        "Transform::from_xyz({}, {}, {})",
        f(translation[0]),
        f(translation[1]),
        f(translation[2])
    );
    let q = bevy::math::Quat::from_array(rotation);
    if !q.abs_diff_eq(bevy::math::Quat::IDENTITY, 1e-5) {
        let (y, x, z) = q.to_euler(bevy::math::EulerRot::YXZ);
        code.push_str(&format!(
            "\n            .with_rotation(Quat::from_euler(EulerRot::YXZ, {}_f32.to_radians(), {}_f32.to_radians(), {}_f32.to_radians()))",
            f(y.to_degrees()),
            f(x.to_degrees()),
            f(z.to_degrees())
        ));
    }
    if (scale[0] - 1.0).abs() > 1e-5
        || (scale[1] - 1.0).abs() > 1e-5
        || (scale[2] - 1.0).abs() > 1e-5
    {
        if (scale[0] - scale[1]).abs() < 1e-5 && (scale[1] - scale[2]).abs() < 1e-5 {
            code.push_str(&format!(
                "\n            .with_scale(Vec3::splat({}))",
                f(scale[0])
            ));
        } else {
            code.push_str(&format!(
                "\n            .with_scale(Vec3::new({}, {}, {}))",
                f(scale[0]),
                f(scale[1]),
                f(scale[2])
            ));
        }
    }
    code
}

/// `Color::srgba(..)` for a colour picked in the editor.
pub fn color_code(rgba: [f64; 4]) -> String {
    let f = |v: f64| {
        let mut s = format!("{}", (v * 1000.0).round() / 1000.0);
        if !s.contains('.') {
            s.push_str(".0");
        }
        s
    };
    if (rgba[3] - 1.0).abs() < 1e-4 {
        format!(
            "Color::srgb({}, {}, {})",
            f(rgba[0]),
            f(rgba[1]),
            f(rgba[2])
        )
    } else {
        format!(
            "Color::srgba({}, {}, {}, {})",
            f(rgba[0]),
            f(rgba[1]),
            f(rgba[2]),
            f(rgba[3])
        )
    }
}

pub fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = r#"
#[derive(Component, Reflect, Default)]
struct Spinner {
    speed: f32,
}

struct Bob { height: f32, rate: f32 }

impl Default for Bob {
    fn default() -> Self {
        Self { height: 0.5, rate: 2.0 }
    }
}

fn setup(mut commands: Commands) {
    // A comment with Spinner { speed: 9.0 } in it is code too, but fine.
    commands.spawn((
        Name::new("Turntable"),
        Spinner { speed: 0.6 },
        Transform::from_xyz(0.0, 0.5, 0.0),
        Visibility::default(),
    ));
    commands.spawn((
        Name::new("Ball"),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.9, 0.9, 1.0),
            metallic: 0.8,
            ..default()
        })),
        Transform::from_translation(Vec3::new(1.0, 2.0, 3.0)),
    ));
}
"#;

    fn file() -> (tempdir::Dir, PathBuf) {
        let dir = tempdir::Dir::new();
        let path = dir.0.join("main.rs");
        std::fs::write(&path, GAME).unwrap();
        (dir, path)
    }

    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                let path = std::env::temp_dir().join(format!(
                    "bed-source-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn finds_struct_literal_fields() {
        let (_dir, path) = file();
        let sites = find_field(&[path.clone()], "Spinner", ".speed");
        let texts: Vec<&str> = sites.iter().map(|s| s.text.as_str()).collect();
        assert!(texts.contains(&"0.6"), "{texts:?}");
        let sites = find_field(&[path.clone()], "StandardMaterial", ".metallic");
        assert_eq!(sites[0].text, "0.8");
        let sites = find_field(&[path.clone()], "StandardMaterial", ".base_color");
        assert_eq!(sites[0].text, "Color::srgb(0.9, 0.9, 1.0)");
        let sites = find_field(&[path.clone()], "StandardMaterial", ".base_color.1");
        assert_eq!(sites[0].text, "0.9");
    }

    #[test]
    fn finds_defaults() {
        let (_dir, path) = file();
        let sites = find_field(&[path], "Bob", ".rate");
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].text, "2.0");
    }

    #[test]
    fn finds_transforms_by_name() {
        let (_dir, path) = file();
        let sites = find_transform(&[path.clone()], "Turntable");
        assert_eq!(sites[0].text, "Transform::from_xyz(0.0, 0.5, 0.0)");
        let sites = find_transform(&[path], "Ball");
        assert_eq!(
            sites[0].text,
            "Transform::from_translation(Vec3::new(1.0, 2.0, 3.0))"
        );
    }

    #[test]
    fn finds_definitions() {
        let (_dir, path) = file();
        let (_, line) = find_definition(&[path], "Bob").unwrap();
        assert_eq!(line, 7);
    }

    #[test]
    fn rewrites_in_place() {
        let (_dir, path) = file();
        let site = find_field(&[path.clone()], "StandardMaterial", ".metallic").remove(0);
        let new = format_like(&site.text, &serde_json::json!(0.25)).unwrap();
        apply(&mut [(site, new)]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("metallic: 0.25,"));
        assert!(text.contains("base_color: Color::srgb(0.9, 0.9, 1.0),"));
    }

    #[test]
    fn formats_like_the_original() {
        use serde_json::json;
        assert_eq!(format_like("0.6", &json!(2)).unwrap(), "2.0");
        assert_eq!(format_like("3", &json!(4.0)).unwrap(), "4");
        assert_eq!(format_like("1.5f32", &json!(0.25)).unwrap(), "0.25f32");
        assert_eq!(format_like("true", &json!(false)).unwrap(), "false");
        assert_eq!(literal_number("1_000.5f32"), Some(1000.5));
        assert_eq!(literal_number("-2"), Some(-2.0));
    }

    #[test]
    fn writes_transforms() {
        assert_eq!(
            transform_code([1.0, 2.0, 0.5], [0.0, 0.0, 0.0, 1.0], [1.0; 3]),
            "Transform::from_xyz(1.0, 2.0, 0.5)"
        );
        let code = transform_code([0.0; 3], [0.0, 0.0, 0.0, 1.0], [2.0; 3]);
        assert!(code.ends_with(".with_scale(Vec3::splat(2.0))"), "{code}");
    }
}
