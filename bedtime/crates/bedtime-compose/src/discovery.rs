//! Finding a Kotlin file's previews from its source, as Android Studio does:
//! top-level functions annotated `@Preview`, or with a multipreview
//! annotation (an annotation class itself annotated `@Preview`, like
//! `@MFPreviewScreen`). Their `Preview` annotations can't be read by
//! reflection (they're kept in the class files only), so the source is the
//! only place to learn the frames they ask for.
use std::collections::HashMap;

/// One frame to render a preview in.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewConfig {
    /// The annotation's `name`, if it has one ("Phone").
    pub name: Option<String>,
    /// The frame in dp; `None` hugs the content (a component).
    pub size: Option<(f32, f32)>,
    pub font_scale: f32,
    /// `showBackground`: the background drawn behind it, as `0xAARRGGBB`.
    pub background: Option<u32>,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            name: None,
            size: None,
            font_scale: 1.0,
            background: None,
        }
    }
}

/// A preview function and the frames it's shown in.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub function: String,
    /// Its line in the file (from 0).
    pub line: usize,
    pub configs: Vec<PreviewConfig>,
}

/// A file's previews, and the JVM class its top-level functions are in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilePreviews {
    pub class: String,
    pub previews: Vec<Preview>,
}

/// Multipreview annotations by simple name: the frames each stands for.
pub type Multipreviews = HashMap<String, Vec<PreviewConfig>>;

/// The previews in `text`, the source of the file `file_name` (`App.kt`).
pub fn previews(text: &str, file_name: &str, multipreviews: &Multipreviews) -> FilePreviews {
    let tokens = tokens(text);
    let package = package(&tokens);
    let class = jvm_name(&tokens).unwrap_or_else(|| {
        let stem = file_name.strip_suffix(".kt").unwrap_or(file_name);
        let mut chars = stem.chars();
        let first: String = chars
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default();
        format!("{first}{}Kt", chars.as_str())
    });
    let class = match package {
        Some(package) => format!("{package}.{class}"),
        None => class,
    };
    let previews = declarations(&tokens)
        .into_iter()
        .filter(|declaration| declaration.kind == "fun" && declaration.depth == 0)
        .filter_map(|declaration| {
            let configs = configs(&declaration.annotations, multipreviews);
            (!configs.is_empty()).then(|| Preview {
                function: declaration.name,
                line: declaration.line,
                configs,
            })
        })
        .collect();
    FilePreviews { class, previews }
}

/// The multipreview annotations declared in `text`, added to `found`. An
/// annotation whose frames come from another multipreview is resolved once
/// all are known (`resolve`).
pub fn collect_multipreviews(text: &str, found: &mut HashMap<String, Vec<Annotation>>) {
    if !text.contains("annotation class") {
        return;
    }
    for declaration in declarations(&tokens(text)) {
        if declaration.kind == "annotation class" && !declaration.annotations.is_empty() {
            found.insert(declaration.name, declaration.annotations);
        }
    }
}

/// Each multipreview's frames, following ones built of others.
pub fn resolve(found: &HashMap<String, Vec<Annotation>>) -> Multipreviews {
    let mut resolved = Multipreviews::new();
    for (name, annotations) in found {
        let configs = configs_with(annotations, found, &mut vec![name.clone()]);
        if !configs.is_empty() {
            resolved.insert(name.clone(), configs);
        }
    }
    resolved
}

fn configs(annotations: &[Annotation], multipreviews: &Multipreviews) -> Vec<PreviewConfig> {
    let mut configs = Vec::new();
    for annotation in annotations {
        if annotation.name == "Preview" {
            configs.push(config(&annotation.arguments));
        } else if let Some(more) = multipreviews.get(&annotation.name) {
            configs.extend(more.iter().cloned());
        }
    }
    configs
}

fn configs_with(
    annotations: &[Annotation],
    found: &HashMap<String, Vec<Annotation>>,
    seen: &mut Vec<String>,
) -> Vec<PreviewConfig> {
    let mut configs = Vec::new();
    for annotation in annotations {
        if annotation.name == "Preview" {
            configs.push(config(&annotation.arguments));
        } else if !seen.contains(&annotation.name)
            && let Some(more) = found.get(&annotation.name)
        {
            seen.push(annotation.name.clone());
            configs.extend(configs_with(more, found, seen));
            seen.pop();
        }
    }
    configs
}

/// A `@Preview(...)`'s frame, from its named arguments.
fn config(arguments: &[(String, String)]) -> PreviewConfig {
    let mut config = PreviewConfig::default();
    let mut width = None;
    let mut height = None;
    let mut device = None;
    let mut show_background = false;
    let mut background = None;
    for (name, value) in arguments {
        let value = value.trim();
        match name.as_str() {
            "name" => config.name = Some(unquote(value)),
            "widthDp" => width = number(value),
            "heightDp" => height = number(value),
            "fontScale" => config.font_scale = number(value).unwrap_or(1.0),
            "showBackground" => show_background = value == "true",
            "backgroundColor" => background = integer(value).map(|v| v as u32),
            "device" => device = Some(value.to_owned()),
            _ => {}
        }
    }
    let device_size = device.as_deref().and_then(device_size);
    // A size given overrides the device's; the other side is the device's,
    // or a phone's.
    config.size = match (width, height) {
        (Some(w), Some(h)) => Some((w, h)),
        (Some(w), None) => Some((w, device_size.map_or(891.0, |(_, h)| h))),
        (None, Some(h)) => Some((device_size.map_or(411.0, |(w, _)| w), h)),
        (None, None) => device_size,
    };
    if show_background {
        config.background = Some(background.unwrap_or(0xFFFF_FFFF));
    }
    config
}

/// A device's screen in dp: `Devices.PIXEL_4`, `"id:pixel_4"` or a
/// `"spec:width=411dp,height=891dp"`.
pub fn device_size(device: &str) -> Option<(f32, f32)> {
    let device = device.trim();
    let named = device.rsplit('.').next().unwrap_or(device);
    let text = unquote(device);
    if let Some(spec) = text.strip_prefix("spec:") {
        let mut width = None;
        let mut height = None;
        let mut landscape = false;
        for part in spec.split(',') {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            let dp = value.trim().trim_end_matches("dp").trim_end_matches("px");
            match key.trim() {
                "width" => width = dp.parse::<f32>().ok(),
                "height" => height = dp.parse::<f32>().ok(),
                "orientation" => landscape = value.trim() == "landscape",
                "parent" => return device_size(&format!("\"id:{}\"", value.trim())),
                _ => {}
            }
        }
        let (w, h) = (width?, height?);
        return Some(if landscape {
            (w.max(h), w.min(h))
        } else {
            (w, h)
        });
    }
    let id = text
        .strip_prefix("id:")
        .unwrap_or(named)
        .to_ascii_lowercase();
    // `Devices`' constants and the ids they stand for: pixels at their dpi.
    let (width, height, dpi) = match id.as_str() {
        "phone" | "default" => return Some((411.0, 891.0)),
        "foldable" => return Some((673.0, 841.0)),
        "tablet" => return Some((1280.0, 800.0)),
        "desktop" => return Some((1920.0, 1080.0)),
        "pixel" | "pixel_xl" => (1080.0, 1920.0, 420.0),
        "pixel_2" => (1080.0, 1920.0, 420.0),
        "pixel_3" => (1080.0, 2160.0, 440.0),
        "pixel_3a" => (1080.0, 2220.0, 440.0),
        "pixel_4" => (1080.0, 2280.0, 440.0),
        "pixel_4a" => (1080.0, 2340.0, 440.0),
        "pixel_4_xl" => (1440.0, 3040.0, 560.0),
        "pixel_5" => (1080.0, 2340.0, 440.0),
        "pixel_6" | "pixel_7" | "pixel_8" => (1080.0, 2400.0, 420.0),
        "pixel_6_pro" | "pixel_7_pro" => (1440.0, 3120.0, 560.0),
        "pixel_8_pro" | "pixel_9_pro_xl" => (1344.0, 2992.0, 480.0),
        "pixel_9" | "pixel_9_pro" => (1080.0, 2424.0, 420.0),
        "pixel_c" => (2560.0, 1800.0, 320.0),
        "pixel_tablet" => (2560.0, 1600.0, 320.0),
        "pixel_fold" => (2208.0, 1840.0, 420.0),
        "nexus_5" => (1080.0, 1920.0, 480.0),
        "nexus_7" | "nexus_7_2013" => (1200.0, 1920.0, 320.0),
        "nexus_10" => (2560.0, 1600.0, 320.0),
        "automotive_1024p" => return Some((1024.0, 768.0)),
        "wear_os_small_round" => return Some((192.0, 192.0)),
        "wear_os_large_round" => return Some((227.0, 227.0)),
        "wear_os_square" | "wear_os_rect" => return Some((180.0, 180.0)),
        "tv_720p" => return Some((1280.0, 720.0)),
        "tv_1080p" | "tv_4k" => return Some((960.0, 540.0)),
        _ => return None,
    };
    let scale = 160.0 / dpi;
    Some((
        (width * scale as f32).round(),
        (height * scale as f32).round(),
    ))
}

fn number(value: &str) -> Option<f32> {
    value
        .trim_end_matches(['f', 'F', 'L'])
        .replace('_', "")
        .parse()
        .ok()
}

fn integer(value: &str) -> Option<u64> {
    let value = value.trim_end_matches(['L', 'u', 'U']).replace('_', "");
    match value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => value.parse().ok(),
    }
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches('"').to_owned()
}

// A small Kotlin lexer: enough to find declarations and their annotations,
// past strings and comments.

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Symbol(char),
    Newline,
}

fn tokens(text: &str) -> Vec<(Token, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    let mut line = 0;
    while at < chars.len() {
        let c = chars[at];
        if c == '\n' {
            tokens.push((Token::Newline, line));
            line += 1;
            at += 1;
        } else if c.is_whitespace() {
            at += 1;
        } else if c == '/' && chars.get(at + 1) == Some(&'/') {
            while at < chars.len() && chars[at] != '\n' {
                at += 1;
            }
        } else if c == '/' && chars.get(at + 1) == Some(&'*') {
            // Kotlin's block comments nest.
            let mut depth = 0;
            while at < chars.len() {
                if chars[at] == '/' && chars.get(at + 1) == Some(&'*') {
                    depth += 1;
                    at += 2;
                } else if chars[at] == '*' && chars.get(at + 1) == Some(&'/') {
                    depth -= 1;
                    at += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if chars[at] == '\n' {
                        line += 1;
                    }
                    at += 1;
                }
            }
        } else if c == '"' {
            let raw = chars.get(at + 1) == Some(&'"') && chars.get(at + 2) == Some(&'"');
            let start = at;
            at += if raw { 3 } else { 1 };
            while at < chars.len() {
                if raw
                    && chars[at] == '"'
                    && chars.get(at + 1) == Some(&'"')
                    && chars.get(at + 2) == Some(&'"')
                {
                    at += 3;
                    break;
                }
                if !raw && chars[at] == '\\' {
                    at += 2;
                    continue;
                }
                if !raw && chars[at] == '"' {
                    at += 1;
                    break;
                }
                if chars[at] == '\n' {
                    line += 1;
                }
                at += 1;
            }
            let end = at.min(chars.len());
            tokens.push((Token::Text(chars[start..end].iter().collect()), line));
        } else if c == '\'' {
            at += 1;
            while at < chars.len() && chars[at] != '\'' {
                at += if chars[at] == '\\' { 2 } else { 1 };
            }
            at += 1;
            tokens.push((Token::Text(String::new()), line));
        } else if c.is_alphanumeric() || c == '_' || c == '`' {
            let start = at;
            if c == '`' {
                at += 1;
                while at < chars.len() && chars[at] != '`' {
                    at += 1;
                }
                at += 1;
            } else {
                while at < chars.len() && (chars[at].is_alphanumeric() || chars[at] == '_') {
                    at += 1;
                }
            }
            let word: String = chars[start..at.min(chars.len())].iter().collect();
            tokens.push((Token::Word(word.trim_matches('`').to_owned()), line));
        } else {
            tokens.push((Token::Symbol(c), line));
            at += 1;
        }
    }
    tokens
}

fn package(tokens: &[(Token, usize)]) -> Option<String> {
    let at = tokens
        .iter()
        .position(|(token, _)| *token == Token::Word("package".into()))?;
    let mut name = String::new();
    for (token, _) in &tokens[at + 1..] {
        match token {
            Token::Word(word) => name.push_str(word),
            Token::Symbol('.') => name.push('.'),
            _ => break,
        }
    }
    (!name.is_empty()).then_some(name)
}

/// `@file:JvmName("Name")`.
fn jvm_name(tokens: &[(Token, usize)]) -> Option<String> {
    tokens.windows(7).find_map(
        |window| match window.iter().map(|(t, _)| t).collect::<Vec<_>>()[..] {
            [
                Token::Symbol('@'),
                Token::Word(file),
                Token::Symbol(':'),
                Token::Word(jvm),
                Token::Symbol('('),
                Token::Text(name),
                Token::Symbol(')'),
            ] if file == "file" && jvm == "JvmName" => Some(unquote(name)),
            _ => None,
        },
    )
}

/// An annotation: its simple name and named arguments (`name = value`,
/// the value as written).
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub name: String,
    pub arguments: Vec<(String, String)>,
}

struct Declaration {
    /// `fun`, `annotation class`, `class`…
    kind: &'static str,
    name: String,
    line: usize,
    /// How many braces in it is (0: top level).
    depth: usize,
    annotations: Vec<Annotation>,
}

const MODIFIERS: &[&str] = &[
    "private",
    "public",
    "internal",
    "protected",
    "inline",
    "suspend",
    "operator",
    "infix",
    "tailrec",
    "external",
    "override",
    "open",
    "abstract",
    "final",
    "expect",
    "actual",
    "data",
    "sealed",
    "value",
    "enum",
    "inner",
    "const",
    "lateinit",
];

fn declarations(tokens: &[(Token, usize)]) -> Vec<Declaration> {
    let mut found = Vec::new();
    let mut pending: Vec<Annotation> = Vec::new();
    let mut annotation_class = false;
    let mut depth = 0usize;
    let mut at = 0;
    while at < tokens.len() {
        let (token, line) = &tokens[at];
        match token {
            Token::Newline => at += 1,
            Token::Symbol('@') => {
                // `@Name`, `@a.b.Name`, `@file:Name`, then `(…)` if any.
                let mut name = String::new();
                at += 1;
                while let Some((token, _)) = tokens.get(at) {
                    match token {
                        Token::Word(word) => name = word.clone(),
                        Token::Symbol('.') | Token::Symbol(':') => {}
                        _ => break,
                    }
                    at += 1;
                }
                let mut arguments = Vec::new();
                if let Some((Token::Symbol('('), _)) = tokens.get(at) {
                    let (inside, end) = balanced(tokens, at);
                    arguments = named_arguments(inside);
                    at = end;
                }
                pending.push(Annotation { name, arguments });
            }
            Token::Word(word) if MODIFIERS.contains(&word.as_str()) => at += 1,
            Token::Word(word) if word == "annotation" => {
                annotation_class = true;
                at += 1;
            }
            Token::Word(word)
                if word == "fun"
                    || word == "class"
                    || word == "object"
                    || word == "interface"
                    || word == "val"
                    || word == "var" =>
            {
                let kind = match (word.as_str(), annotation_class) {
                    ("class", true) => "annotation class",
                    ("fun", _) => "fun",
                    ("class", _) => "class",
                    _ => "other",
                };
                // `fun <T> Receiver.name(`: the name is the word before `(`.
                let mut name = None;
                let mut look = at + 1;
                while let Some((token, _)) = tokens.get(look) {
                    match token {
                        Token::Word(word) => name = Some(word.clone()),
                        Token::Symbol('(')
                        | Token::Symbol('{')
                        | Token::Symbol(':')
                        | Token::Symbol('=') => break,
                        Token::Newline if kind != "fun" => break,
                        _ => {}
                    }
                    look += 1;
                }
                if let Some(name) = name {
                    found.push(Declaration {
                        kind,
                        name,
                        line: *line,
                        depth,
                        annotations: std::mem::take(&mut pending),
                    });
                }
                pending.clear();
                annotation_class = false;
                at = look;
            }
            Token::Symbol('{') => {
                depth += 1;
                pending.clear();
                annotation_class = false;
                at += 1;
            }
            Token::Symbol('}') => {
                depth = depth.saturating_sub(1);
                pending.clear();
                at += 1;
            }
            _ => {
                pending.clear();
                annotation_class = false;
                at += 1;
            }
        }
    }
    found
}

/// The tokens inside the parentheses opening at `open`, and the index after.
fn balanced(tokens: &[(Token, usize)], open: usize) -> (&[(Token, usize)], usize) {
    let mut depth = 0;
    for (index, (token, _)) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Symbol('(') => depth += 1,
            Token::Symbol(')') => {
                depth -= 1;
                if depth == 0 {
                    return (&tokens[open + 1..index], index + 1);
                }
            }
            _ => {}
        }
    }
    (&tokens[open + 1..], tokens.len())
}

/// `name = value, …` at the top level of an argument list.
fn named_arguments(tokens: &[(Token, usize)]) -> Vec<(String, String)> {
    let mut arguments = Vec::new();
    let mut depth = 0;
    let mut current: Vec<&Token> = Vec::new();
    let mut finish = |current: &mut Vec<&Token>| {
        if let [Token::Word(name), Token::Symbol('='), value @ ..] = &current[..] {
            let text: String = value
                .iter()
                .map(|token| match token {
                    Token::Word(word) | Token::Text(word) => word.clone(),
                    Token::Symbol(c) => c.to_string(),
                    Token::Newline => String::new(),
                })
                .collect();
            arguments.push((name.clone(), text));
        }
        current.clear();
    };
    for (token, _) in tokens {
        match token {
            Token::Newline => continue,
            Token::Symbol('(') | Token::Symbol('[') | Token::Symbol('{') => depth += 1,
            Token::Symbol(')') | Token::Symbol(']') | Token::Symbol('}') => depth -= 1,
            Token::Symbol(',') if depth == 0 => {
                finish(&mut current);
                continue;
            }
            _ => {}
        }
        current.push(token);
    }
    finish(&mut current);
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESIGN: &str = r#"
package com.example.design

@Preview(
    uiMode = AndroidUiModes.UI_MODE_NIGHT_YES,
)
@Retention(AnnotationRetention.BINARY)
annotation class MFPreviewComponent

@Preview(name = "Phone", device = Devices.PIXEL_4)
@Preview(name = "Laptop", device = Devices.DESKTOP)
@Repeatable
annotation class MFPreviewScreen

@MFPreviewScreen
annotation class Both
"#;

    const SCREEN: &str = r#"
@file:OptIn(ExperimentalFoo::class)
package com.example.feature

import androidx.compose.ui.tooling.preview.Preview

/** Not a preview: @Preview in a comment. */
@Composable
fun Screen(state: State) { Text("@Preview fun Nope()") }

@MFPreviewScreen
@Composable
private fun ScreenPreview() = MFPreview {
    Screen(state = State())
}

@Preview(showBackground = true, widthDp = 320, heightDp = 200, backgroundColor = 0xFF000000)
@Composable
internal fun SmallPreview() {}

class Holder {
    @Preview
    @Composable
    fun Member() {}
}

@Both
@Composable
fun BothPreview() {}
"#;

    fn multipreviews() -> Multipreviews {
        let mut found = HashMap::new();
        collect_multipreviews(DESIGN, &mut found);
        resolve(&found)
    }

    #[test]
    fn top_level_previews_are_found_with_their_frames() {
        let found = previews(SCREEN, "Screen.kt", &multipreviews());
        assert_eq!(found.class, "com.example.feature.ScreenKt");
        let names: Vec<_> = found.previews.iter().map(|p| p.function.as_str()).collect();
        assert_eq!(names, ["ScreenPreview", "SmallPreview", "BothPreview"]);
        let screen = &found.previews[0];
        assert_eq!(screen.configs.len(), 2);
        assert_eq!(screen.configs[0].name.as_deref(), Some("Phone"));
        assert_eq!(screen.configs[0].size, Some((393.0, 829.0)));
        assert_eq!(screen.configs[1].size, Some((1920.0, 1080.0)));
        let small = &found.previews[1].configs[0];
        assert_eq!(small.size, Some((320.0, 200.0)));
        assert_eq!(small.background, Some(0xFF00_0000));
        // Through a multipreview made of a multipreview.
        assert_eq!(found.previews[2].configs.len(), 2);
    }

    #[test]
    fn a_component_preview_hugs_its_content() {
        let found = previews(
            "@Preview\n@Composable\nfun Button() {}",
            "button.kt",
            &Multipreviews::new(),
        );
        assert_eq!(found.class, "ButtonKt");
        assert_eq!(found.previews[0].configs, [PreviewConfig::default()]);
    }

    #[test]
    fn jvm_names_and_specs() {
        let found = previews(
            "@file:JvmName(\"Previews\")\npackage a\n@Preview fun P() {}",
            "x.kt",
            &Multipreviews::new(),
        );
        assert_eq!(found.class, "a.Previews");
        assert_eq!(
            device_size("\"spec:width=411dp,height=891dp,orientation=landscape\""),
            Some((891.0, 411.0))
        );
        assert_eq!(device_size("\"id:pixel_5\""), Some((393.0, 851.0)));
        assert_eq!(device_size("Devices.TABLET"), Some((1280.0, 800.0)));
    }
}
