//! Find Usages, as IntelliJ shows them. Over the editor, a popup: one row a
//! usage, its line in the code's colours with the name marked, its file's
//! icon, and at the right the file, line and module; files kept apart by a
//! rule and imports last. Kept, the References panel: the usages grouped by
//! module, then file, each group folding.
use super::*;
use bedtime_ui::{BuiltinIcon, theme::color};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

/// Where a symbol is used: grouped by module, then file, then each line,
/// in the code's colours. Clicking one opens it there. Not saved with the
/// layout.
#[bedtime_ui::panel]
#[derive(Default)]
pub struct ReferencesPanel {
    found: Found,
    of: String,
    usages: Vec<Usage>,
    /// The usage last opened from here.
    selected: Option<usize>,
    /// Folded groups: modules, by name, and files.
    folded: HashSet<String>,
}

/// The usages popup: where a name is used, one row each, the keyboard's row
/// highlighted. Enter or a click opens one; Escape or a click elsewhere
/// closes it; "Open in panel" keeps them in the References panel.
pub(super) struct UsagesPopup {
    pub(super) panel: Entity,
    found: Found,
    of: String,
    usages: Vec<Usage>,
    selected: usize,
    /// Scroll the selected row into view (it moved by key).
    reveal: bool,
    /// Where it opens: below the name Cmd/Ctrl-clicked; at the caret when
    /// `None` (asked from the keyboard).
    at: Option<egui::Pos2>,
}

/// What a list of places is: a name's usages, or what implements it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Found {
    #[default]
    Usages,
    Implementations,
    TypeDefinitions,
    /// Where a class is constructed (its constructor's calls).
    Constructions,
}

impl Found {
    fn heading(self) -> &'static str {
        match self {
            Found::Usages => "Usages of ",
            Found::Implementations => "Implementations of ",
            Found::TypeDefinitions => "Type of ",
            Found::Constructions => "Constructions of ",
        }
    }

    fn count(self, n: usize) -> String {
        let one = match self {
            Found::Usages => "usage",
            Found::Implementations => "implementation",
            Found::TypeDefinitions => "type",
            Found::Constructions => "construction",
        };
        if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
    }
}

#[derive(Clone)]
pub(super) struct Usage {
    path: PathBuf,
    line: u32,
    /// UTF-16 code units, as the server counts them.
    column: u32,
    /// The line, trimmed, and where the name is in it (chars).
    text: String,
    name: Range<usize>,
    /// In an import (`import a.B`, `use a::B`): listed after the others.
    import: bool,
}

/// The usages in `locations`, in the order they're listed: imports last,
/// `here`'s file (where they were asked) first, then by path and position;
/// the place asked from itself left out.
fn usages(
    world: &mut World,
    locations: Vec<Location>,
    here: Option<&(PathBuf, u32, u32)>,
) -> Vec<Usage> {
    let mut files: BTreeMap<PathBuf, Vec<&Location>> = BTreeMap::new();
    for location in &locations {
        files.entry(location.uri.path()).or_default().push(location);
    }
    // Only the lines with usages: from an open document's text where it is
    // open, else read from disk, the files side by side (a search across a
    // project can list hundreds, each a read Defender scans).
    let wanted = |locations: &[&Location]| -> Vec<u32> {
        let mut rows: Vec<u32> = locations.iter().map(|l| l.range.start.line).collect();
        rows.sort_unstable();
        rows.dedup();
        rows
    };
    let mut texts: HashMap<PathBuf, HashMap<u32, String>> = HashMap::new();
    let mut unopened: Vec<(PathBuf, Vec<u32>)> = Vec::new();
    for (path, locations) in &files {
        let open = document_for(world, path).and_then(|document| {
            let workbench = world.bedtime();
            let handle = workbench.cast_document::<TextBuffer>(document).ok()?;
            workbench.read_document(handle).ok().cloned()
        });
        match open {
            Some(text) => {
                let lines = wanted(locations)
                    .into_iter()
                    .filter(|row| (*row as usize) < text.line_count())
                    .map(|row| (row, text.slice(text.line_range(row as usize)).to_string()))
                    .collect();
                texts.insert(path.clone(), lines);
            }
            None => unopened.push((path.clone(), wanted(locations))),
        }
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let chunk = unopened.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let readers: Vec<_> = unopened
            .chunks(chunk)
            .map(|files| {
                scope.spawn(move || {
                    files
                        .iter()
                        .map(|(path, rows)| {
                            let text = std::fs::read_to_string(path).unwrap_or_default();
                            let lines: Vec<&str> = text.lines().collect();
                            let found = rows
                                .iter()
                                .filter_map(|row| Some((*row, lines.get(*row as usize)?.to_string())))
                                .collect::<HashMap<_, _>>();
                            (path.clone(), found)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for reader in readers {
            texts.extend(reader.join().unwrap_or_default());
        }
    });
    let mut found = Vec::new();
    for (path, locations) in files {
        let lines = texts.remove(&path).unwrap_or_default();
        for location in locations {
            let (start, end) = (location.range.start, location.range.end);
            if here.is_some_and(|(file, line, column)| {
                super::super::protocol::same_file(file, &path)
                    && *line == start.line
                    && (start.character..=end.character).contains(column)
            }) {
                continue;
            }
            let line = lines.get(&start.line).map_or("", String::as_str);
            let (text, name) = usage_text(
                line,
                start.character,
                (end.line == start.line).then_some(end.character),
            );
            found.push(Usage {
                path: path.clone(),
                line: start.line,
                column: start.character,
                import: is_import(&text),
                text,
                name,
            });
        }
    }
    let elsewhere = |path: &Path| {
        !here.is_some_and(|(file, _, _)| super::super::protocol::same_file(file, path))
    };
    found.sort_by(|a, b| {
        (a.import, elsewhere(&a.path), &a.path, a.line, a.column).cmp(&(
            b.import,
            elsewhere(&b.path),
            &b.path,
            b.line,
            b.column,
        ))
    });
    found
}

/// Whether a (trimmed) line imports something.
fn is_import(line: &str) -> bool {
    ["import ", "use ", "pub use ", "from ", "#include "]
        .iter()
        .any(|start| line.starts_with(start))
}

/// `line` trimmed (and cut to 200 characters), and where the UTF-16 range
/// `start..end` (to the name's end, without `end`) is in it, in chars.
fn usage_text(line: &str, start: u32, end: Option<u32>) -> (String, Range<usize>) {
    let char_at = |units: u32| {
        let mut counted = 0;
        for (index, c) in line.chars().enumerate() {
            if counted >= units as usize {
                return index;
            }
            counted += c.len_utf16();
        }
        line.chars().count()
    };
    let lead = line.chars().take_while(|c| c.is_whitespace()).count();
    let text: String = line.trim().chars().take(200).collect();
    let length = text.chars().count();
    let from = char_at(start).saturating_sub(lead).min(length);
    let to = match end {
        Some(end) => char_at(end).saturating_sub(lead),
        None => {
            from + text
                .chars()
                .skip(from)
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .count()
        }
    }
    .clamp(from, length);
    (text, from..to)
}

/// The server's answer to Find References from `panel`: one usage opens at
/// once; more show in the popup over the editor (or, without one, in the
/// References panel).
pub(super) fn show_usages(world: &mut World, panel: Entity, locations: Vec<Location>) {
    let constructions = std::mem::take(&mut world.resource_mut::<Asks>().constructions);
    show_found(
        world,
        panel,
        locations,
        if constructions { Found::Constructions } else { Found::Usages },
    );
}

/// Places found for the name asked about: one opens, several list over
/// the editor (or in the References panel).
pub(super) fn show_found(world: &mut World, panel: Entity, locations: Vec<Location>, found: Found) {
    let here = world.resource_mut::<Asks>().references_at.take();
    let of = std::mem::take(&mut world.resource_mut::<Asks>().references_of);
    let mut usages = usages(world, locations, here.as_ref());
    // Only the calls of the constructor.
    if found == Found::Constructions {
        usages.retain(|usage| super::constructors::constructs(&usage.text, usage.name.end));
    }
    match usages.as_slice() {
        [] => tell(
            world,
            Notification::info(match found {
                Found::Usages => format!("No usages of {of}"),
                Found::Implementations => format!("Nothing implements {of}"),
                Found::TypeDefinitions => format!("No type found for {of}"),
                Found::Constructions => format!("{of} isn't constructed anywhere"),
            }),
        ),
        [only] => {
            let open = (None, only.path.clone(), only.line, only.column);
            world.resource_mut::<Asks>().open.push(open);
        }
        _ if world.get::<EditorPanel>(panel).is_some() => {
            // Below the name clicked, if this came from a click (just now).
            let mut asks = world.resource_mut::<Asks>();
            let at = asks
                .click_anchor
                .take()
                .filter(|(of, _, when)| *of == panel && when.elapsed().as_secs_f32() < 10.0)
                .map(|(_, at, _)| at);
            asks.usages = Some(UsagesPopup {
                panel,
                found,
                of,
                usages,
                selected: 0,
                reveal: true,
                at,
            });
        }
        _ => show_references(world, found, of, usages),
    }
}

/// Show places found without a language server (a version catalog entry's
/// uses, say) as Find Usages shows a server's: over `panel`'s editor. Each
/// place is a file, a line and the UTF-16 columns of the name.
pub fn show_places(world: &mut World, panel: Entity, of: &str, places: Vec<(PathBuf, u32, u32, u32)>) {
    let locations = places
        .into_iter()
        .filter_map(|(path, line, start, end)| {
            Some(Location {
                uri: super::super::FileUri::from_path(&path).ok()?,
                range: super::super::ProtocolRange {
                    start: super::super::Position {
                        line,
                        character: start,
                    },
                    end: super::super::Position {
                        line,
                        character: end,
                    },
                },
                encoding: super::super::Encoding::Utf16,
            })
        })
        .collect();
    let mut asks = world.resource_mut::<Asks>();
    asks.references_of = of.to_owned();
    asks.references_at = None;
    show_usages(world, panel, locations);
}

/// The module a file is in, as a Gradle build has it (`feature/profile/impl`),
/// and its source set (`commonMain`); else its folder, and no set. Relative
/// to `root`.
fn module_and_set(path: &Path, root: Option<&Path>) -> (String, Option<String>) {
    let relative = relative_to(path, root);
    let parts: Vec<String> = relative
        .parent()
        .into_iter()
        .flat_map(|parent| parent.components())
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    match parts.iter().position(|part| part == "src") {
        Some(src) => (parts[..src].join("/"), parts.get(src + 1).cloned()),
        None => (parts.join("/"), None),
    }
}

/// [`module_and_set`] as one line: `feature/profile/impl · commonMain`.
fn usage_place(path: &Path, root: Option<&Path>) -> String {
    match module_and_set(path, root) {
        (module, Some(set)) if module.is_empty() => set,
        (module, Some(set)) => format!("{module} · {set}"),
        (module, None) => module,
    }
}

/// `path` under `root`, however the two are spelled: a canonical root is
/// verbatim on Windows (`\\?\C:\…`), and drive letters and case may differ.
fn relative_to(path: &Path, root: Option<&Path>) -> PathBuf {
    let Some(root) = root else {
        return path.to_owned();
    };
    if let Ok(relative) = path.strip_prefix(root) {
        return relative.to_owned();
    }
    let plain = |p: &Path| {
        let text = p.to_string_lossy().replace('\\', "/");
        text.strip_prefix("//?/").map(str::to_owned).unwrap_or(text)
    };
    let (full, base) = (plain(path), plain(root));
    let base = base.trim_end_matches('/');
    // Windows names files case-insensitively.
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    match full.get(..base.len()) {
        Some(head) if same(head, base) && full[base.len()..].starts_with('/') => {
            PathBuf::from(&full[base.len() + 1..])
        }
        _ => path.to_owned(),
    }
}

/// What a piece of a usage's line is, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Plain,
    Keyword,
    String,
    Number,
    Comment,
    Type,
    Function,
    Annotation,
}

const KEYWORDS: &[&str] = &[
    // Kotlin
    "package", "import", "class", "interface", "fun", "val", "var", "return", "if", "else",
    "when", "for", "while", "do", "try", "catch", "finally", "throw", "object", "companion",
    "data", "sealed", "enum", "annotation", "override", "open", "abstract", "private", "public",
    "protected", "internal", "suspend", "inline", "reified", "in", "is", "as", "null", "true",
    "false", "this", "super", "typealias", "constructor", "init", "by", "lateinit", "const",
    "operator", "infix", "vararg", "crossinline", "noinline", "out", "where", "actual",
    "expect", "value", "inner", "external", "tailrec", "break", "continue",
    // Java
    "new", "static", "final", "void", "extends", "implements", "throws", "instanceof",
    "synchronized", "volatile", "transient", "native", "default", "switch", "case",
    // Rust
    "fn", "let", "mut", "pub", "use", "mod", "struct", "impl", "trait", "match", "loop",
    "self", "Self", "crate", "ref", "move", "async", "await", "dyn", "unsafe", "type", "extern",
    // Swift, TypeScript, Python, Go
    "func", "def", "from", "lambda", "let", "guard", "struct", "protocol", "export", "function",
    "const", "None", "True", "False", "nil", "go", "defer", "chan", "range",
];

/// A usage's line in pieces, by what each is (char ranges, in order, covering
/// it): a quick look at one line, without the rest of the file.
fn line_roles(text: &str) -> Vec<(Range<usize>, Role)> {
    let chars: Vec<char> = text.chars().collect();
    let mut pieces: Vec<(Range<usize>, Role)> = Vec::new();
    let mut push = |range: Range<usize>, role: Role| match pieces.last_mut() {
        Some((last, last_role)) if *last_role == role && last.end == range.start => {
            last.end = range.end;
        }
        _ => pieces.push((range, role)),
    };
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let next = chars.get(at + 1).copied();
        let start = at;
        if c == '/' && next == Some('/') || c == '#' && next == Some(' ') {
            push(start..chars.len(), Role::Comment);
            break;
        } else if c == '/' && next == Some('*') {
            at += 2;
            while at < chars.len() && !(chars[at - 1] == '*' && chars[at] == '/') {
                at += 1;
            }
            at = (at + 1).min(chars.len());
            push(start..at, Role::Comment);
        } else if c == '"' || c == '\'' || c == '`' {
            at += 1;
            while at < chars.len() && chars[at] != c {
                at += if chars[at] == '\\' { 2 } else { 1 };
            }
            at = (at + 1).min(chars.len());
            push(start..at, Role::String);
        } else if c.is_ascii_digit() {
            while at < chars.len() && (ident(chars[at]) || chars[at] == '.') {
                at += 1;
            }
            push(start..at, Role::Number);
        } else if c == '@' && next.is_some_and(|n| n.is_alphabetic()) {
            at += 1;
            while at < chars.len() && (ident(chars[at]) || chars[at] == '.') {
                at += 1;
            }
            push(start..at, Role::Annotation);
        } else if ident(c) {
            while at < chars.len() && ident(chars[at]) {
                at += 1;
            }
            let word: String = chars[start..at].iter().collect();
            let after = chars[at..].iter().find(|c| !c.is_whitespace()).copied();
            let role = if KEYWORDS.contains(&word.as_str()) {
                Role::Keyword
            } else if word.starts_with(|c: char| c.is_uppercase()) {
                Role::Type
            } else if matches!(after, Some('(' | '{' | '!')) {
                Role::Function
            } else {
                Role::Plain
            };
            push(start..at, role);
        } else {
            at += 1;
            push(start..at, Role::Plain);
        }
    }
    pieces
}

/// A usage's line as text to lay out: in the code's colours, the name
/// marked as IntelliJ marks a found usage.
fn code_job(
    usage: &Usage,
    context: &UiContext<'_>,
    font: egui::FontId,
    dim: bool,
) -> egui::text::LayoutJob {
    let syntax = &context.theme.palette.syntax;
    let palette = &context.theme.palette;
    let ink = |role: Role| {
        let rgba = match role {
            Role::Plain => syntax.text,
            Role::Keyword => syntax.keyword,
            Role::String => syntax.string,
            Role::Number => syntax.number,
            Role::Comment => syntax.comment,
            Role::Type => syntax.r#type,
            Role::Function => syntax.function,
            Role::Annotation => syntax.special,
        };
        let ink = color(rgba);
        if dim { ink.gamma_multiply(0.6) } else { ink }
    };
    let chars: Vec<char> = usage.text.chars().collect();
    let mark = color(bedtime_ui::theme::mix(palette.accent, palette.surface, 0.55));
    let mut job = egui::text::LayoutJob::default();
    for (range, role) in line_roles(&usage.text) {
        // Split where the name starts and ends.
        let mut cuts = vec![range.start, range.end];
        for cut in [usage.name.start, usage.name.end] {
            if range.start < cut && cut < range.end {
                cuts.push(cut);
            }
        }
        cuts.sort_unstable();
        for pair in cuts.windows(2) {
            let piece: String = chars[pair[0]..pair[1]].iter().collect();
            let marked = usage.name.start <= pair[0] && pair[1] <= usage.name.end;
            let mut format = egui::TextFormat::simple(font.clone(), ink(role));
            if marked {
                format.background = mark;
                format.color = color(palette.text);
            }
            job.append(&piece, 0.0, format);
        }
    }
    job
}

/// A file's icon in its colour, `side` points, at `min`.
fn file_icon_at(ui: &mut egui::Ui, context: &UiContext<'_>, path: &Path, min: egui::Pos2, side: f32) {
    let icon = bedtime_ui::file_icon(path);
    let ink = bedtime_ui::icon_tint(icon)
        .map(|rgb| bedtime_ui::tint(&context.theme.palette, rgb))
        .unwrap_or(context.theme.palette.muted);
    context.frame(ui).icon_tinted(icon, [min.x, min.y], side, color(ink));
}

/// One row of the popup: the file's icon, the line with the name marked,
/// and at the right the file and line, then its module and source set.
fn draw_usage(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    usage: &Usage,
    root: Option<&Path>,
    selected: bool,
    height: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let palette = &context.theme.palette;
    if bedtime_ui::is_test_path(&usage.path) {
        ui.painter().rect_filled(rect, 4.0, bedtime_ui::test_fill(palette));
    }
    if selected {
        ui.painter().rect_filled(rect, 4.0, color(palette.selection));
    } else if response.hovered() {
        ui.painter().rect_filled(
            rect,
            4.0,
            color(bedtime_ui::theme::mix(palette.elevated, palette.text, 0.06)),
        );
    }
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::FontId::new(body.size * 0.9, body.family.clone());
    let (ink, weak) = (color(palette.text), color(palette.muted));

    let mut right = egui::text::LayoutJob::default();
    let file = usage.path.file_name().unwrap_or_default().to_string_lossy();
    right.append(&file, 0.0, egui::TextFormat::simple(body.clone(), ink));
    right.append(
        &format!(":{}", usage.line + 1),
        0.0,
        egui::TextFormat::simple(body.clone(), weak),
    );
    let place = usage_place(&usage.path, root);
    if !place.is_empty() {
        right.append(&place, 12.0, egui::TextFormat::simple(small, weak));
    }
    right.wrap.max_width = rect.width() * 0.5;
    right.wrap.max_rows = 1;
    right.wrap.break_anywhere = true;
    let right = ui.painter().layout_job(right);
    let right_at = egui::pos2(
        rect.right() - 8.0 - right.size().x,
        rect.center().y - right.size().y / 2.0,
    );

    let side = (height - 10.0).clamp(12.0, 16.0);
    let code_x = rect.left() + 8.0 + side + 8.0;
    let mut left = code_job(usage, context, mono, usage.import);
    left.wrap.max_width = (right_at.x - code_x - 16.0).max(40.0);
    left.wrap.max_rows = 1;
    left.wrap.break_anywhere = true;
    let left = ui.painter().layout_job(left);

    file_icon_at(
        ui,
        context,
        &usage.path,
        egui::pos2(rect.left() + 8.0, rect.center().y - side / 2.0),
        side,
    );
    let painter = ui.painter().with_clip_rect(rect);
    painter.galley(
        egui::pos2(code_x, rect.center().y - left.size().y / 2.0),
        left,
        ink,
    );
    painter.galley(right_at, right, ink);
    // Read out (and found by scripts) as what it shows.
    let spoken = format!("{} — {file}:{} {place}", usage.text, usage.line + 1);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &spoken));
    response
}

/// "Usages of `name`" then how many, in how many files.
fn title(ui: &mut egui::Ui, context: &UiContext<'_>, found: Found, of: &str, usages: &[Usage]) {
    let palette = &context.theme.palette;
    let files = usages
        .iter()
        .map(|usage| &usage.path)
        .collect::<HashSet<_>>()
        .len();
    let body = egui::TextStyle::Body.resolve(ui.style());
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(found.heading(), 0.0, egui::TextFormat::simple(body.clone(), color(palette.text)));
    job.append(of, 0.0, egui::TextFormat::simple(mono, color(palette.syntax.r#type)));
    let count = match (usages.len(), files) {
        (n, 1) => found.count(n),
        (n, files) => format!("{} in {files} files", found.count(n)),
    };
    job.append(&count, 10.0, egui::TextFormat::simple(body, color(palette.muted)));
    ui.label(job);
}

pub(super) fn draw_usages(
    ui: &mut egui::Ui,
    world: &mut World,
    context: &UiContext<'_>,
    panel: Entity,
    at: egui::Pos2,
) {
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    let mut asks = world.resource_mut::<Asks>();
    let Some(popup) = asks.usages.as_mut().filter(|u| u.panel == panel) else {
        return;
    };
    let at = popup.at.unwrap_or(at);
    let count = popup.usages.len();
    let keys = ui.input_mut(|input| {
        [
            egui::Key::ArrowDown,
            egui::Key::ArrowUp,
            egui::Key::PageDown,
            egui::Key::PageUp,
            egui::Key::Home,
            egui::Key::End,
            egui::Key::Enter,
            egui::Key::Escape,
        ]
        .map(|key| input.consume_key(egui::Modifiers::NONE, key))
    });
    let [down, up, page_down, page_up, home, end, enter, escape] = keys;
    let before = popup.selected;
    if down {
        popup.selected = (popup.selected + 1) % count;
    }
    if up {
        popup.selected = (popup.selected + count - 1) % count;
    }
    if page_down {
        popup.selected = (popup.selected + 10).min(count - 1);
    }
    if page_up {
        popup.selected = popup.selected.saturating_sub(10);
    }
    if home {
        popup.selected = 0;
    }
    if end {
        popup.selected = count - 1;
    }
    let reveal = popup.reveal || popup.selected != before;
    popup.reveal = false;
    let mut chosen = enter.then_some(popup.selected);
    let mut to_panel = false;
    let id = egui::Id::new((panel, "usages"));
    let height = {
        let style = ui.style();
        egui::TextStyle::Monospace
            .resolve(style)
            .size
            .max(egui::TextStyle::Body.resolve(style).size)
            + 10.0
    };
    let rule = color(context.theme.palette.border);
    let shown = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .constrain_to(ui.ctx().content_rect().shrink(8.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(760.0_f32.min(ui.ctx().content_rect().width() - 32.0));
                ui.horizontal(|ui| {
                    title(ui, context, popup.found, &popup.of, &popup.usages);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        to_panel = ui
                            .small_button("Open in panel")
                            .on_hover_text("Keep these in the References panel")
                            .clicked();
                    });
                });
                ui.separator();
                // Rows touch: `show_rows` spaces them by the item spacing.
                let spacing = ui.spacing().item_spacing.y;
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::ScrollArea::vertical()
                    .max_height(height * 14.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, height, count, |ui, rows| {
                        for index in rows {
                            let usage = &popup.usages[index];
                            let selected = index == popup.selected;
                            let response =
                                draw_usage(ui, context, usage, root.as_deref(), selected, height);
                            // A rule where the file (or imports) start.
                            if index > 0 {
                                let previous = &popup.usages[index - 1];
                                if previous.path != usage.path || previous.import != usage.import {
                                    let y = response.rect.top();
                                    ui.painter().hline(
                                        response.rect.x_range().shrink(4.0),
                                        y,
                                        egui::Stroke::new(1.0, rule),
                                    );
                                }
                            }
                            if selected && reveal {
                                response.scroll_to_me(None);
                            }
                            let shown_path = relative_to(&usage.path, root.as_deref())
                                .display()
                                .to_string();
                            if response.on_hover_text(shown_path).clicked() {
                                chosen = Some(index);
                            }
                        }
                    });
                ui.spacing_mut().item_spacing.y = spacing;
                ui.add_space(4.0);
                ui.weak("↵ open   Esc close");
            });
        });
    let clicked_outside = ui.input(|input| {
        input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pointer| !shown.response.rect.contains(pointer))
    });
    if escape || clicked_outside || chosen.is_some() || to_panel {
        let popup = asks.usages.take().unwrap();
        if let Some(index) = chosen {
            let usage = &popup.usages[index];
            asks.open
                .push((None, usage.path.clone(), usage.line, usage.column));
        } else if to_panel {
            show_references(world, popup.found, popup.of, popup.usages);
        }
    }
}

/// Show `usages` in the current layout's References panel, made if needed.
fn show_references(world: &mut World, found: Found, of: String, mut usages: Vec<Usage>) {
    // By module, then file, then place; imports with the rest.
    let root = world.get_resource::<Root>().map(|root| root.0.clone());
    usages.sort_by_cached_key(|usage| {
        (
            module_and_set(&usage.path, root.as_deref()),
            usage.path.clone(),
            usage.line,
            usage.column,
        )
    });
    let content = ReferencesPanel {
        found,
        of,
        usages,
        ..default()
    };
    let Some(layout) = world.bedtime().layouts().active() else {
        return;
    };
    match world.bedtime().layouts().find::<ReferencesPanel>(layout) {
        Some(panel) => {
            world.entity_mut(panel).insert(content);
            let _ = world.bedtime_mut().layouts_mut().focus_panel(panel);
        }
        None => {
            world.spawn((content, Place::largest()));
            world.flush();
        }
    }
}

/// A group's row in the References panel: its fold arrow, icon, name, what
/// else to say about it, and how many usages it has.
#[allow(clippy::too_many_arguments)]
fn group_row(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    depth: f32,
    folded: bool,
    icon: Option<(BuiltinIcon, egui::Color32)>,
    file: Option<&Path>,
    name: &str,
    detail: &str,
    count: usize,
    height: f32,
) -> egui::Response {
    let palette = &context.theme.palette;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            4.0,
            color(bedtime_ui::theme::mix(palette.panel_background, palette.text, 0.06)),
        );
    }
    let x = rect.left() + 6.0 + depth * 18.0;
    let side = 14.0;
    let y = rect.center().y - side / 2.0;
    let arrow = if folded {
        BuiltinIcon::ChevronRight
    } else {
        BuiltinIcon::ChevronDown
    };
    context
        .frame(ui)
        .icon_tinted(arrow, [x, y], side, color(palette.muted));
    let icon_x = x + side + 4.0;
    match (icon, file) {
        (_, Some(path)) => file_icon_at(ui, context, path, egui::pos2(icon_x, y), side),
        (Some((icon, ink)), None) => context.frame(ui).icon_tinted(icon, [icon_x, y], side, ink),
        (None, None) => {}
    }
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::FontId::new(body.size * 0.9, body.family.clone());
    let mut job = egui::text::LayoutJob::default();
    job.append(name, 0.0, egui::TextFormat::simple(body, color(palette.text)));
    if !detail.is_empty() {
        job.append(detail, 8.0, egui::TextFormat::simple(small.clone(), color(palette.muted)));
    }
    let usages = match count {
        1 => "1 usage".to_owned(),
        n => format!("{n} usages"),
    };
    job.append(&usages, 10.0, egui::TextFormat::simple(small, color(palette.muted)));
    job.wrap.max_width = (rect.right() - icon_x - side - 12.0).max(40.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        egui::pos2(icon_x + side + 6.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color(palette.text),
    );
    let spoken = format!("{name} {detail}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &spoken));
    response
}

impl Panel for ReferencesPanel {
    const LABEL: &'static str = "References";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let Some(references) = world.get::<ReferencesPanel>(panel) else {
            return;
        };
        let root = world.get_resource::<Root>().map(|root| root.0.clone());
        let palette = &context.theme.palette;
        let mut open = None;
        let mut toggle = None;
        let height = egui::TextStyle::Monospace
            .resolve(ui.style())
            .size
            .max(egui::TextStyle::Body.resolve(ui.style()).size)
            + 8.0;
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            title(ui, context, references.found, &references.of, &references.usages);
        });
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.min_rect().bottom(),
            egui::Stroke::new(1.0, color(palette.border)),
        );
        egui::ScrollArea::vertical()
            .id_salt((panel, "references"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::Frame::NONE.inner_margin(4).show(ui, |ui| {
                    let usages = &references.usages;
                    let mut index = 0;
                    while index < usages.len() {
                        // A module's usages.
                        let (module, set) = module_and_set(&usages[index].path, root.as_deref());
                        let module_end = usages[index..]
                            .iter()
                            .position(|u| module_and_set(&u.path, root.as_deref()).0 != module)
                            .map_or(usages.len(), |n| index + n);
                        let module_key = format!("module:{module}");
                        let module_folded = references.folded.contains(&module_key);
                        let shown_module = if module.is_empty() { "(root)" } else { &module };
                        let module_ink = color(bedtime_ui::tint(palette, [0x5A, 0xA7, 0xF2]));
                        if group_row(
                            ui,
                            context,
                            0.0,
                            module_folded,
                            Some((BuiltinIcon::Box, module_ink)),
                            None,
                            shown_module,
                            "",
                            module_end - index,
                            height,
                        )
                        .clicked()
                        {
                            toggle = Some(module_key);
                        }
                        if module_folded {
                            index = module_end;
                            continue;
                        }
                        while index < module_end {
                            // A file's usages.
                            let path = &usages[index].path;
                            let file_end = usages[index..module_end]
                                .iter()
                                .position(|u| &u.path != path)
                                .map_or(module_end, |n| index + n);
                            let file_key = format!("file:{}", path.display());
                            let file_folded = references.folded.contains(&file_key);
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            let (_, file_set) = module_and_set(path, root.as_deref());
                            let detail = file_set.or(set.clone()).unwrap_or_default();
                            if group_row(
                                ui,
                                context,
                                1.0,
                                file_folded,
                                None,
                                Some(path),
                                &name,
                                &detail,
                                file_end - index,
                                height,
                            )
                            .on_hover_text(relative_to(path, root.as_deref()).display().to_string())
                            .clicked()
                            {
                                toggle = Some(file_key);
                            }
                            if !file_folded {
                                for (offset, usage) in usages[index..file_end].iter().enumerate() {
                                    let at = index + offset;
                                    if usage_row(
                                        ui,
                                        context,
                                        usage,
                                        references.selected == Some(at),
                                        height,
                                    )
                                    .clicked()
                                    {
                                        open = Some(at);
                                    }
                                }
                            }
                            index = file_end;
                        }
                    }
                });
            });
        let Some(mut references) = world.get_mut::<ReferencesPanel>(panel) else {
            return;
        };
        if let Some(key) = toggle
            && !references.folded.remove(&key)
        {
            references.folded.insert(key);
        }
        if let Some(at) = open {
            references.selected = Some(at);
            let usage = references.usages[at].clone();
            world
                .resource_mut::<Asks>()
                .open
                .push((Some(panel), usage.path, usage.line, usage.column));
        }
    }
}

/// A usage in the References panel: its line number, then the line in the
/// code's colours with the name marked.
fn usage_row(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    usage: &Usage,
    selected: bool,
    height: f32,
) -> egui::Response {
    let palette = &context.theme.palette;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    if bedtime_ui::is_test_path(&usage.path) {
        ui.painter().rect_filled(rect, 4.0, bedtime_ui::test_fill(palette));
    }
    if selected {
        ui.painter().rect_filled(rect, 4.0, color(palette.selection));
    } else if response.hovered() {
        ui.painter().rect_filled(
            rect,
            4.0,
            color(bedtime_ui::theme::mix(palette.panel_background, palette.text, 0.06)),
        );
    }
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let number = ui.painter().layout_no_wrap(
        format!("{:>5}", usage.line + 1),
        mono.clone(),
        color(palette.muted),
    );
    let x = rect.left() + 6.0 + 2.0 * 18.0;
    ui.painter().galley(
        egui::pos2(x, rect.center().y - number.size().y / 2.0),
        number.clone(),
        color(palette.muted),
    );
    let code_x = x + number.size().x + 12.0;
    let mut job = code_job(usage, context, mono, usage.import);
    job.wrap.max_width = (rect.right() - code_x - 8.0).max(40.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().with_clip_rect(rect).galley(
        egui::pos2(code_x, rect.center().y - galley.size().y / 2.0),
        galley,
        color(palette.text),
    );
    let spoken = format!("{:>5}  {}", usage.line + 1, usage.text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &spoken));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usage_line_is_trimmed_with_its_name_marked() {
        let (text, name) = usage_text("        MFAvatar(user = it)", 8, Some(16));
        assert_eq!(text, "MFAvatar(user = it)");
        assert_eq!(&text[name], "MFAvatar");
        // Without an end, to the end of the name; UTF-16 columns past emoji.
        let (text, name) = usage_text("val 🙂 = Thing()", 9, None);
        let marked: String = text.chars().skip(name.start).take(name.len()).collect();
        assert_eq!(marked, "Thing");
    }

    #[test]
    fn a_line_is_coloured_by_what_its_words_are() {
        let text = r#"val photo = AlbumPhoto(id = 1, name = "x") // here"#;
        let roles = line_roles(text);
        let role_of = |word: &str| {
            let start = text.find(word).unwrap();
            roles
                .iter()
                .find(|(range, _)| range.contains(&start))
                .map(|(_, role)| *role)
                .unwrap()
        };
        assert_eq!(role_of("val"), Role::Keyword);
        assert_eq!(role_of("AlbumPhoto"), Role::Type);
        assert_eq!(role_of("1"), Role::Number);
        assert_eq!(role_of("\"x\""), Role::String);
        assert_eq!(role_of("// here"), Role::Comment);
        assert_eq!(role_of("photo"), Role::Plain);
        assert_eq!(line_roles("@Composable fun a()")[0].1, Role::Annotation);
        assert_eq!(
            line_roles("remember()").first().map(|(_, role)| *role),
            Some(Role::Function)
        );
        // Every char is in one piece, in order.
        let mut end = 0;
        for (range, _) in &roles {
            assert_eq!(range.start, end);
            end = range.end;
        }
        assert_eq!(end, text.chars().count());
    }

    #[test]
    fn imports_are_told_apart() {
        assert!(is_import("import com.example.Thing"));
        assert!(is_import("use crate::thing::Thing;"));
        assert!(!is_import("Thing()"));
    }

    #[test]
    fn usages_say_their_module_and_source_set() {
        let root = Path::new("/repo");
        let file = Path::new("/repo/feature/profile/impl/src/commonMain/kotlin/a/B.kt");
        assert_eq!(
            usage_place(file, Some(root)),
            "feature/profile/impl · commonMain"
        );
        assert_eq!(
            usage_place(Path::new("/repo/src/main/x.rs"), Some(root)),
            "main"
        );
        assert_eq!(
            usage_place(Path::new("/repo/tools/x.py"), Some(root)),
            "tools"
        );
        #[cfg(windows)]
        {
            let root = Path::new(r"\\?\C:\Users\me\Repo");
            let file = Path::new(r"c:\users\me\repo\feature\album\impl\src\commonMain\kotlin\A.kt");
            assert_eq!(
                usage_place(file, Some(root)),
                "feature/album/impl · commonMain"
            );
        }
    }
}
