//! Rendered doc comments, as IntelliJ's Reader Mode shows them: a KDoc,
//! Javadoc or Rust doc comment drawn over its own lines as formatted text
//! (paragraphs, `code`, [links], @tags) instead of `/** * */`. The caret
//! going in shows the source again; the gutter's icon switches a comment
//! between the two.
use bedtime_ui::egui;
use std::ops::Range;

/// A doc comment drawn over its lines this frame: where it starts (line)
/// and whether it's shown rendered (else as its source).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DocShown {
    pub line: usize,
    pub rendered: bool,
}

/// A rendered doc comment in view: where its text is, to select in it.
pub(super) struct DocText {
    pub line: usize,
    pub area: egui::Rect,
    pub at: egui::Pos2,
    pub galley: std::sync::Arc<egui::Galley>,
}

/// Text selected in a rendered doc comment: characters of its rendering.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct DocSelection {
    pub line: usize,
    pub anchor: usize,
    pub head: usize,
}
impl DocSelection {
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

/// A rendered doc comment's height, measured: its source's rows
/// (`first..end`) and the rows its rendering takes (fewer).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DocHeight {
    pub line: usize,
    pub last_line: usize,
    pub first: usize,
    pub end: usize,
    pub shown: f32,
}

/// The characters of the word around character `at` of `text`.
pub(super) fn word_at(text: &str, at: usize) -> Range<usize> {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let at = at.min(chars.len());
    let mut start = at;
    while start > 0 && word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at;
    while end < chars.len() && word(chars[end]) {
        end += 1;
    }
    start..end
}

/// The characters `range` of `text`.
pub(super) fn chars(text: &str, range: Range<usize>) -> String {
    text.chars().skip(range.start).take(range.len()).collect()
}

/// The rendered text's width for a comment indented `indent` columns, in a
/// view `right` wide.
pub(super) fn text_width(right: f32, indent: usize, cell: f32) -> f32 {
    (right - 8.0 - indent as f32 * cell - 28.0).clamp(80.0, cell * 110.0)
}

/// `markdown` laid out as large as fits in `room` (down to three quarters).
pub(super) fn galley(
    ui: &egui::Ui,
    markdown: &str,
    style: &Style,
    width: f32,
    room: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut galley = None;
    for scale in [1.0, 0.92, 0.84, 0.76] {
        let sized = Style {
            font: egui::FontId::new(style.font.size * scale, style.font.family.clone()),
            mono: egui::FontId::new(style.mono.size * scale, style.mono.family.clone()),
            ..style.clone()
        };
        let laid = ui.fonts_mut(|fonts| fonts.layout_job(layout(markdown, &sized, width)));
        let fits = laid.size().y <= room;
        galley = Some(laid);
        if fits {
            break;
        }
    }
    galley.unwrap()
}

/// The doc comments in `text`, from the text itself (so they're current
/// while typing, a keystroke before analysis is): runs of `///` or `//!`
/// lines, and `/** … */` starting their lines; whole lines each.
pub(super) fn blocks_in(text: &str) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    let mut lines = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        lines.push((at, at + line.trim_end_matches(['\n', '\r']).len(), line.trim_start()));
        at += line.len();
    }
    let mut index = 0;
    while index < lines.len() {
        let (start, _, body) = lines[index];
        if body.starts_with("///") && !body.starts_with("////") || body.starts_with("//!") {
            let marker = &body[..3];
            let mut last = index;
            while last + 1 < lines.len() && lines[last + 1].2.starts_with(marker) {
                last += 1;
            }
            blocks.push(start..lines[last].1);
            index = last + 1;
        } else if (body.starts_with("/**") && !body.starts_with("/**/")) || body.starts_with("/*!") {
            let mut last = index;
            while !lines[last].2[if last == index { 3 } else { 0 }..].contains("*/") && last + 1 < lines.len() {
                last += 1;
            }
            blocks.push(start..lines[last].1);
            index = last + 1;
        } else {
            index += 1;
        }
    }
    blocks
}

/// A doc comment's text without its comment syntax: `/**`, `*/`, each
/// line's leading `*`, or `///` and `//!`.
pub(super) fn strip(comment: &str) -> String {
    let mut lines = Vec::new();
    for line in comment.lines() {
        let mut line = line.trim_start();
        for prefix in ["/**", "/*!", "///", "//!", "*/"] {
            if let Some(rest) = line.strip_prefix(prefix) {
                line = rest;
                break;
            }
        }
        let line = line.strip_suffix("*/").unwrap_or(line);
        let line = line.trim_end();
        let line = match line.trim_start().strip_prefix('*') {
            Some(rest) if !line.trim_start().starts_with("**") => rest,
            _ => line,
        };
        lines.push(line.strip_prefix(' ').unwrap_or(line).to_owned());
    }
    // No blank lines at its ends.
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// How a rendered comment looks.
#[derive(Clone)]
pub(super) struct Style {
    pub font: egui::FontId,
    pub mono: egui::FontId,
    pub text: egui::Color32,
    pub code: egui::Color32,
    pub code_background: egui::Color32,
    pub link: egui::Color32,
    pub tag: egui::Color32,
}

/// The comment's text (`strip`ped) as a layout: paragraphs a little apart,
/// lines of one paragraph joined, `code` and ``` blocks in the code font,
/// `[name]` and `[text](url)` as links, `**bold**`, `- ` lists, `@tags`.
pub(super) fn layout(markdown: &str, style: &Style, width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    let gap = egui::FontId::new(style.font.size * 0.45, style.font.family.clone());
    let mut first = true;
    let mut paragraph_gap = |job: &mut egui::text::LayoutJob, first: &mut bool| {
        if !*first {
            job.append("\n", 0.0, egui::TextFormat::simple(gap.clone(), style.text));
            job.append("\n", 0.0, egui::TextFormat::simple(gap.clone(), style.text));
        }
        *first = false;
    };
    let mut in_fence = false;
    let mut paragraph = String::new();
    let flush = |job: &mut egui::text::LayoutJob, paragraph: &mut String, first: &mut bool, gap_fn: &mut dyn FnMut(&mut egui::text::LayoutJob, &mut bool)| {
        if paragraph.trim().is_empty() {
            paragraph.clear();
            return;
        }
        gap_fn(job, first);
        inline(job, paragraph.trim(), style);
        paragraph.clear();
    };
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            flush(&mut job, &mut paragraph, &mut first, &mut paragraph_gap);
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            paragraph_gap(&mut job, &mut first);
            job.append(
                line,
                0.0,
                egui::TextFormat {
                    background: style.code_background,
                    ..egui::TextFormat::simple(style.mono.clone(), style.code)
                },
            );
            // The next code line follows straight on.
            first = true;
            job.append("\n", 0.0, egui::TextFormat::simple(style.mono.clone(), style.code));
            continue;
        }
        if trimmed.is_empty() {
            flush(&mut job, &mut paragraph, &mut first, &mut paragraph_gap);
            continue;
        }
        let list = trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ");
        if trimmed.starts_with('@') || list {
            flush(&mut job, &mut paragraph, &mut first, &mut paragraph_gap);
        }
        if list {
            paragraph.push_str("\u{2022} ");
            paragraph.push_str(&trimmed[2..]);
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(trimmed);
    }
    flush(&mut job, &mut paragraph, &mut first, &mut paragraph_gap);
    job
}

/// One paragraph's text, styled inline.
fn inline(job: &mut egui::text::LayoutJob, text: &str, style: &Style) {
    let plain = egui::TextFormat::simple(style.font.clone(), style.text);
    let mut rest = text;
    // `@param name`: the tag, then its name, set apart.
    if let Some(tagged) = rest.strip_prefix('@') {
        let end = tagged.find(char::is_whitespace).unwrap_or(tagged.len());
        let tag = &tagged[..end];
        job.append(
            &format!("{} ", capitalized(tag)),
            0.0,
            egui::TextFormat {
                ..egui::TextFormat::simple(style.font.clone(), style.tag)
            },
        );
        rest = tagged[end..].trim_start();
        if matches!(tag, "param" | "property" | "throws" | "exception" | "see" | "sample") {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let name = rest[..end].trim_matches(['[', ']']);
            job.append(name, 0.0, egui::TextFormat::simple(style.mono.clone(), style.code));
            job.append(" \u{2013} ", 0.0, plain.clone());
            rest = rest[end..].trim_start();
        }
    }
    while !rest.is_empty() {
        let next = rest.find(['`', '[', '*']).unwrap_or(rest.len());
        if next > 0 {
            job.append(&rest[..next], 0.0, plain.clone());
            rest = &rest[next..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            job.append(
                &after[..end],
                0.0,
                egui::TextFormat {
                    background: style.code_background,
                    ..egui::TextFormat::simple(style.mono.clone(), style.code)
                },
            );
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
        {
            let strong = egui::TextFormat::simple(style.font.clone(), style.code);
            job.append(&after[..end], 0.0, strong);
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('[')
            && let Some(end) = after.find(']')
        {
            // Rust's intra-doc links: [`Name`].
            let name = after[..end].trim_matches('`');
            let mut tail = &after[end + 1..];
            // `[text](url)`: the text; `[name]`: the name.
            if let Some(url) = tail.strip_prefix('(')
                && let Some(close) = url.find(')')
            {
                tail = &url[close + 1..];
            }
            job.append(name, 0.0, egui::TextFormat::simple(style.mono.clone(), style.link));
            rest = tail;
            continue;
        }
        // A lone `` ` ``, `[` or `*`.
        let (one, tail) = rest.split_at(1);
        job.append(one, 0.0, plain.clone());
        rest = tail;
    }
}

/// The gutter's switch: a pencil (edit the source) while it's rendered, an
/// open book (render it) while it's source.
pub(super) fn paint_icon(painter: &egui::Painter, center: egui::Pos2, rendered: bool, ink: egui::Color32) {
    let stroke = egui::Stroke::new(1.3, ink);
    if rendered {
        // A pencil, point down-left.
        let tip = center + egui::vec2(-4.5, 4.5);
        let end = center + egui::vec2(3.5, -3.5);
        let side = egui::vec2(1.6, 1.6);
        painter.line_segment([tip + egui::vec2(1.6, -0.0), end + side * 0.5], stroke);
        painter.line_segment([tip + egui::vec2(0.0, -1.6), end - side * 0.5], stroke);
        painter.line_segment([end + side * 0.5, end - side * 0.5], stroke);
        painter.line_segment([tip, tip + egui::vec2(1.6, 0.0)], stroke);
        painter.line_segment([tip, tip + egui::vec2(0.0, -1.6)], stroke);
    } else {
        // An open book.
        let top = center + egui::vec2(0.0, -3.0);
        let bottom = center + egui::vec2(0.0, 4.0);
        painter.line_segment([top, bottom], stroke);
        for side in [-1.0, 1.0] {
            painter.line(
                vec![
                    top,
                    top + egui::vec2(5.0 * side, -1.2),
                    top + egui::vec2(5.0 * side, 5.8),
                    bottom,
                ],
                stroke,
            );
        }
    }
}

/// `param` as "Param:", as IntelliJ heads its tags.
fn capitalized(tag: &str) -> String {
    let mut chars = tag.chars();
    match chars.next() {
        Some(first) => format!("{}{}:", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_selections_are_by_character() {
        assert_eq!(word_at("one tw\u{e9}o three", 5), 4..8);
        assert_eq!(chars("a\u{e9}bc", 1..3), "\u{e9}b");
        let selection = DocSelection { line: 0, anchor: 5, head: 2 };
        assert_eq!(selection.range(), 2..5);
    }

    #[test]
    fn blocks_are_found_in_the_text() {
        let text = "//! Crate.\n//! More.\nuse a;\n\n/**\n * Doc.\n */\nfun f() {}\n// plain\n    /// Inner.\nfn g() {}\n/** One. */\n";
        let found: Vec<&str> = blocks_in(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["//! Crate.\n//! More.", "/**\n * Doc.\n */", "    /// Inner.", "/** One. */"]);
    }

    #[test]
    fn comment_syntax_is_stripped() {
        let kdoc = "/**\n * The trailing row.\n *\n * Buttons are `sized`.\n * @param onDelete what it does\n */";
        assert_eq!(strip(kdoc), "The trailing row.\n\nButtons are `sized`.\n@param onDelete what it does");
        assert_eq!(strip("/// Doc.\n/// More: **bold**."), "Doc.\nMore: **bold**.");
        assert_eq!(strip("/** One line. */"), "One line.");
    }

    #[test]
    fn layout_styles_code_links_and_tags() {
        let style = Style {
            font: egui::FontId::proportional(14.0),
            mono: egui::FontId::monospace(14.0),
            text: egui::Color32::GRAY,
            code: egui::Color32::WHITE,
            code_background: egui::Color32::BLACK,
            link: egui::Color32::BLUE,
            tag: egui::Color32::GREEN,
        };
        let job = layout("Uses `a` and [B].\n\n@param x the x", &style, 200.0);
        assert_eq!(job.text, "Uses a and B.\n\nParam: x \u{2013} the x");
        let colored = |c: egui::Color32| job.sections.iter().filter(|s| s.format.color == c).count();
        assert_eq!(colored(egui::Color32::BLUE), 1);
        assert_eq!(colored(egui::Color32::GREEN), 1);
    }
}
