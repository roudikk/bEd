//! Rendered doc comments, as IntelliJ's Reader Mode shows them: a KDoc,
//! Javadoc or Rust doc comment drawn over its own lines as formatted text
//! (paragraphs, `code`, [links], @tags) instead of `/** * */`. The caret
//! going in shows the source again; the gutter's icon switches a comment
//! between the two.
use super::TextBuffer;
use bedtime_ui::egui;
use std::ops::Range;

/// A doc comment drawn over its lines this frame: where it starts (line)
/// and whether it's shown rendered (else as its source).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DocShown {
    pub line: usize,
    pub rendered: bool,
}

/// The doc comments in `text`, as whole lines: each from its first line's
/// start to its last line's end. `docs` are the ranges analysis captured as
/// `comment.documentation` (a `/** */` whole, or each `///` line).
pub(super) fn blocks(text: &TextBuffer, docs: impl Iterator<Item = Range<usize>>) -> Vec<Range<usize>> {
    let mut blocks: Vec<Range<usize>> = Vec::new();
    for range in docs {
        let range = range.start.min(text.len())..range.end.min(text.len());
        let first = text.line_of(range.start);
        // Only comments that start their line: a doc after code isn't one.
        let start = text.line_start(first);
        if !text.range_text(start..range.start).trim().is_empty() {
            continue;
        }
        let last = text.line_of(range.end.saturating_sub(1).max(range.start));
        let line = text.line_range(last);
        let end = line.start + text.range_text(line).trim_end_matches(['\n', '\r']).len();
        match blocks.last_mut() {
            // `///` lines one after another are one comment.
            Some(previous) if text.line_of(previous.end) + 1 == first || text.line_of(previous.end) == first => {
                previous.end = end.max(previous.end);
            }
            _ => blocks.push(start..end),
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
            let name = &after[..end];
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
    fn comment_syntax_is_stripped() {
        let kdoc = "/**\n * The trailing row.\n *\n * Buttons are `sized`.\n * @param onDelete what it does\n */";
        assert_eq!(strip(kdoc), "The trailing row.\n\nButtons are `sized`.\n@param onDelete what it does");
        assert_eq!(strip("/// Doc.\n/// More: **bold**."), "Doc.\nMore: **bold**.");
        assert_eq!(strip("/** One line. */"), "One line.");
    }

    #[test]
    fn blocks_are_whole_lines_and_runs_of_slashes() {
        let text = TextBuffer::from("/// A\n/// B\nfn f() {}\n    /** C\n     */\nx /** not */\n");
        let a = 0..5;
        let b = 6..11;
        let c_start = text.line_start(3) + 4;
        let c = c_start..text.line_range(4).end - 1;
        let late = text.line_start(5) + 2..text.line_start(5) + 11;
        let found = blocks(&text, [a, b, c, late].into_iter());
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(text.range_text(found[0].clone()), "/// A\n/// B");
        assert_eq!(text.range_text(found[1].clone()), "    /** C\n     */");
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
