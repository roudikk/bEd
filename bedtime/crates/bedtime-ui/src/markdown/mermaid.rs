//! Mermaid diagrams in Markdown (```mermaid blocks), drawn in the preview:
//! flowcharts (`graph`/`flowchart`, TD/TB/BT/LR/RL; `[box]`, `(rounded)`,
//! `{decision}`, `((circle))`; `-->`, `---`, `-.->`, `==>`, with `|labels|`
//! or `-- label -->`) laid out in layers, and sequence diagrams
//! (participants, `->>`/`-->>`/`->`/`-->` messages, notes). Others show as
//! their source.
use crate::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Box,
    Round,
    Diamond,
    Circle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub label: String,
    pub shape: Shape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub label: String,
    pub dashed: bool,
    pub arrow: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flowchart {
    /// Left to right (`LR`/`RL`), else top down.
    pub horizontal: bool,
    pub reversed: bool,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Message { from: usize, to: usize, text: String, dashed: bool },
    Note { over: Vec<usize>, text: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sequence {
    /// As shown (`participant A as Alice`: Alice).
    pub participants: Vec<String>,
    /// As written in messages (A).
    ids: Vec<String>,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Diagram {
    Flowchart(Flowchart),
    Sequence(Sequence),
}

/// The diagram `source` describes, if it's a kind drawn here.
pub fn parse(source: &str) -> Option<Diagram> {
    let mut lines = source
        .lines()
        .map(|l| l.split("%%").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty());
    let header = lines.next()?;
    let mut words = header.split_whitespace();
    match words.next()? {
        "graph" | "flowchart" => {
            let direction = words.next().unwrap_or("TD");
            let mut chart = Flowchart {
                horizontal: matches!(direction, "LR" | "RL"),
                reversed: matches!(direction, "RL" | "BT"),
                nodes: Vec::new(),
                edges: Vec::new(),
            };
            for line in lines {
                for statement in line.split(';') {
                    flow_statement(&mut chart, statement.trim());
                }
            }
            Some(Diagram::Flowchart(chart))
        }
        "sequenceDiagram" => {
            let mut sequence = Sequence { participants: Vec::new(), ids: Vec::new(), steps: Vec::new() };
            for line in lines {
                sequence_statement(&mut sequence, line);
            }
            Some(Diagram::Sequence(sequence))
        }
        _ => None,
    }
}

/// A node reference at the start of `text` (`A`, `A[Label]`, `B{Ok?}`…):
/// its index in `chart` (added or updated) and the rest of `text`.
fn node<'a>(chart: &mut Flowchart, text: &'a str) -> Option<(usize, &'a str)> {
    let text = text.trim_start();
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    let id = &text[..end];
    let mut rest = &text[end..];
    let mut shape_label = None;
    for (open, close, shape) in [
        ("((", "))", Shape::Circle),
        ("([", "])", Shape::Round),
        ("[", "]", Shape::Box),
        ("(", ")", Shape::Round),
        ("{", "}", Shape::Diamond),
    ] {
        if let Some(inner) = rest.strip_prefix(open)
            && let Some(close_at) = inner.find(close)
        {
            let label = inner[..close_at].trim().trim_matches('"').to_owned();
            shape_label = Some((shape, label));
            rest = &inner[close_at + close.len()..];
            break;
        }
    }
    let index = match chart.nodes.iter().position(|n| n.id == id) {
        Some(index) => index,
        None => {
            chart.nodes.push(Node { id: id.to_owned(), label: id.to_owned(), shape: Shape::Box });
            chart.nodes.len() - 1
        }
    };
    if let Some((shape, label)) = shape_label {
        chart.nodes[index].shape = shape;
        chart.nodes[index].label = label;
    }
    Some((index, rest))
}

/// An edge at the start of `text`: its label, dashed, has an arrow, and the
/// rest.
fn link(text: &str) -> Option<(String, bool, bool, &str)> {
    let text = text.trim_start();
    for (token, dashed, arrow) in [
        ("-.->", true, true),
        ("-.-", true, false),
        ("==>", false, true),
        ("-->", false, true),
        ("---", false, false),
    ] {
        if let Some(rest) = text.strip_prefix(token) {
            // `-->|label| B`.
            let rest_trimmed = rest.trim_start();
            if let Some(inner) = rest_trimmed.strip_prefix('|')
                && let Some(end) = inner.find('|')
            {
                return Some((inner[..end].trim().to_owned(), dashed, arrow, &inner[end + 1..]));
            }
            return Some((String::new(), dashed, arrow, rest));
        }
    }
    // `-- label -->`.
    if let Some(after) = text.strip_prefix("--")
        && let Some(end) = after.find("-->")
    {
        return Some((after[..end].trim().to_owned(), false, true, &after[end + 3..]));
    }
    None
}

fn flow_statement(chart: &mut Flowchart, statement: &str) {
    if statement.is_empty()
        || ["classDef", "class ", "style ", "linkStyle", "subgraph", "end", "click "]
            .iter()
            .any(|word| statement.starts_with(word))
    {
        return;
    }
    let Some((mut from, mut rest)) = node(chart, statement) else {
        return;
    };
    while let Some((label, dashed, arrow, after)) = link(rest) {
        // `A --> B & C`.
        let mut targets = Vec::new();
        let mut remaining = after;
        loop {
            let Some((to, next)) = node(chart, remaining) else {
                break;
            };
            targets.push(to);
            remaining = next;
            match remaining.trim_start().strip_prefix('&') {
                Some(more) => remaining = more,
                None => break,
            }
        }
        for &to in &targets {
            chart.edges.push(Edge { from, to, label: label.clone(), dashed, arrow });
        }
        let Some(&last) = targets.last() else {
            break;
        };
        from = last;
        rest = remaining;
    }
}

fn participant(sequence: &mut Sequence, name: &str) -> usize {
    let name = name.trim();
    match sequence.ids.iter().position(|p| p == name) {
        Some(index) => index,
        None => {
            sequence.ids.push(name.to_owned());
            sequence.participants.push(name.to_owned());
            sequence.ids.len() - 1
        }
    }
}

fn sequence_statement(sequence: &mut Sequence, line: &str) {
    for keyword in ["participant ", "actor "] {
        if let Some(rest) = line.strip_prefix(keyword) {
            // `participant A as Alice`: shown as Alice.
            let shown = rest.split(" as ").last().unwrap_or(rest);
            let index = participant(sequence, rest.split(" as ").next().unwrap_or(rest));
            sequence.participants[index] = shown.trim().to_owned();
            return;
        }
    }
    if let Some(rest) = line.strip_prefix("Note ").or_else(|| line.strip_prefix("note ")) {
        let Some((place, text)) = rest.split_once(':') else {
            return;
        };
        let names = place
            .trim_start_matches("over ")
            .trim_start_matches("right of ")
            .trim_start_matches("left of ");
        let over = names.split(',').map(|n| participant(sequence, n)).collect();
        sequence.steps.push(Step::Note { over, text: text.trim().to_owned() });
        return;
    }
    for (arrow, dashed) in [("-->>", true), ("->>", false), ("-->", true), ("->", false), ("--x", true), ("-x", false)] {
        if let Some((from, rest)) = line.split_once(arrow) {
            let Some((to, text)) = rest.split_once(':') else {
                continue;
            };
            let from = participant(sequence, from.trim_end_matches(['+', '-']));
            let to = participant(sequence, to.trim_start_matches(['+', '-']));
            sequence.steps.push(Step::Message { from, to, text: text.trim().to_owned(), dashed });
            return;
        }
    }
}

/// Colours a diagram's drawn in.
pub struct Ink {
    pub text: egui::Color32,
    pub line: egui::Color32,
    pub fill: egui::Color32,
    pub accent: egui::Color32,
    pub font: egui::FontId,
}

/// Each node's layer (longest path from a root), for a layered layout.
fn layers(chart: &Flowchart) -> Vec<usize> {
    let mut layer = vec![0usize; chart.nodes.len()];
    // Bellman-Ford-ish relaxing, bounded (cycles stop growing).
    for _ in 0..chart.nodes.len() {
        let mut changed = false;
        for edge in &chart.edges {
            if edge.from != edge.to && layer[edge.to] < layer[edge.from] + 1 && layer[edge.from] + 1 < chart.nodes.len() {
                layer[edge.to] = layer[edge.from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    layer
}

/// Draw `diagram` in `ui`, as wide as there's room for.
pub fn show(ui: &mut egui::Ui, diagram: &Diagram, ink: &Ink) {
    match diagram {
        Diagram::Flowchart(chart) => flowchart(ui, chart, ink),
        Diagram::Sequence(sequence) => sequence_chart(ui, sequence, ink),
    }
}

fn flowchart(ui: &mut egui::Ui, chart: &Flowchart, ink: &Ink) {
    if chart.nodes.is_empty() {
        return;
    }
    let layer = layers(chart);
    let depth = layer.iter().max().copied().unwrap_or(0) + 1;
    let mut columns: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for (index, l) in layer.iter().enumerate() {
        columns[*l].push(index);
    }
    let galleys: Vec<std::sync::Arc<egui::Galley>> = chart
        .nodes
        .iter()
        .map(|node| {
            ui.painter().layout(node.label.clone(), ink.font.clone(), ink.text, 180.0)
        })
        .collect();
    let pad = egui::vec2(14.0, 9.0);
    let sizes: Vec<egui::Vec2> = chart
        .nodes
        .iter()
        .zip(&galleys)
        .map(|(node, galley)| {
            let mut size = galley.size() + pad * 2.0;
            match node.shape {
                Shape::Diamond => size *= 1.5,
                Shape::Circle => {
                    let side = size.x.max(size.y);
                    size = egui::vec2(side, side);
                }
                _ => {}
            }
            size
        })
        .collect();
    let (gap_main, gap_cross) = (46.0, 26.0);
    // Along the flow: each layer as thick as its thickest node.
    let main = |s: egui::Vec2| if chart.horizontal { s.x } else { s.y };
    let cross = |s: egui::Vec2| if chart.horizontal { s.y } else { s.x };
    let thickness: Vec<f32> = columns
        .iter()
        .map(|nodes| nodes.iter().map(|n| main(sizes[*n])).fold(0.0, f32::max))
        .collect();
    let spans: Vec<f32> = columns
        .iter()
        .map(|nodes| nodes.iter().map(|n| cross(sizes[*n])).sum::<f32>() + gap_cross * nodes.len().saturating_sub(1) as f32)
        .collect();
    let total_main: f32 = thickness.iter().sum::<f32>() + gap_main * (depth - 1) as f32;
    let total_cross = spans.iter().copied().fold(0.0, f32::max);
    let size = if chart.horizontal {
        egui::vec2(total_main, total_cross)
    } else {
        egui::vec2(total_cross, total_main)
    } + egui::vec2(16.0, 16.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size.x.max(ui.available_width().min(size.x)), size.y), egui::Sense::hover());
    let origin = rect.min + egui::vec2(8.0, 8.0);
    let mut centers = vec![egui::Pos2::ZERO; chart.nodes.len()];
    let mut along = 0.0;
    for (index, nodes) in columns.iter().enumerate() {
        let mut across = (total_cross - spans[index]) / 2.0;
        for &n in nodes {
            let c = cross(sizes[n]);
            let m = along + thickness[index] / 2.0;
            let x = across + c / 2.0;
            let flow = if chart.reversed { total_main - m } else { m };
            centers[n] = if chart.horizontal {
                origin + egui::vec2(flow, x)
            } else {
                origin + egui::vec2(x, flow)
            };
            across += c + gap_cross;
        }
        along += thickness[index] + gap_main;
    }
    let painter = ui.painter_at(rect);
    // Edges under the nodes, from border to border.
    for edge in &chart.edges {
        let (a, b) = (centers[edge.from], centers[edge.to]);
        let start = border(a, sizes[edge.from], chart.nodes[edge.from].shape, b);
        let end = border(b, sizes[edge.to], chart.nodes[edge.to].shape, a);
        let stroke = egui::Stroke::new(1.4, ink.line);
        if edge.dashed {
            painter.extend(egui::Shape::dashed_line(&[start, end], stroke, 5.0, 4.0));
        } else {
            painter.line_segment([start, end], stroke);
        }
        if edge.arrow {
            let dir = (end - start).normalized();
            let side = egui::vec2(-dir.y, dir.x);
            painter.add(egui::Shape::convex_polygon(
                vec![end, end - dir * 9.0 + side * 4.5, end - dir * 9.0 - side * 4.5],
                ink.line,
                egui::Stroke::NONE,
            ));
        }
        if !edge.label.is_empty() {
            let galley = painter.layout_no_wrap(edge.label.clone(), ink.font.clone(), ink.text);
            let mid = start + (end - start) / 2.0;
            let label = egui::Rect::from_center_size(mid, galley.size() + egui::vec2(8.0, 4.0));
            painter.rect_filled(label, 3.0, ink.fill);
            painter.galley(label.min + egui::vec2(4.0, 2.0), galley, ink.text);
        }
    }
    for (index, node) in chart.nodes.iter().enumerate() {
        let c = centers[index];
        let s = sizes[index];
        let stroke = egui::Stroke::new(1.3, ink.accent);
        match node.shape {
            Shape::Box => {
                painter.rect(egui::Rect::from_center_size(c, s), 3.0, ink.fill, stroke, egui::StrokeKind::Inside);
            }
            Shape::Round => {
                painter.rect(egui::Rect::from_center_size(c, s), s.y / 2.0, ink.fill, stroke, egui::StrokeKind::Inside);
            }
            Shape::Circle => {
                painter.circle(c, s.x / 2.0, ink.fill, stroke);
            }
            Shape::Diamond => {
                let h = s / 2.0;
                painter.add(egui::Shape::convex_polygon(
                    vec![c - egui::vec2(0.0, h.y), c + egui::vec2(h.x, 0.0), c + egui::vec2(0.0, h.y), c - egui::vec2(h.x, 0.0)],
                    ink.fill,
                    stroke,
                ));
            }
        }
        let galley = galleys[index].clone();
        painter.galley(c - galley.size() / 2.0, galley, ink.text);
    }
}

/// Where the line from `center` towards `toward` leaves a node's shape.
fn border(center: egui::Pos2, size: egui::Vec2, shape: Shape, toward: egui::Pos2) -> egui::Pos2 {
    let d = toward - center;
    if d.length() < 0.5 {
        return center;
    }
    let h = size / 2.0;
    let t = match shape {
        Shape::Circle => h.x / d.length(),
        Shape::Diamond => 1.0 / (d.x.abs() / h.x + d.y.abs() / h.y),
        Shape::Box | Shape::Round => (h.x / d.x.abs().max(1e-3)).min(h.y / d.y.abs().max(1e-3)),
    };
    center + d * t.min(1.0)
}

fn sequence_chart(ui: &mut egui::Ui, sequence: &Sequence, ink: &Ink) {
    let count = sequence.participants.len();
    if count == 0 {
        return;
    }
    let heads: Vec<std::sync::Arc<egui::Galley>> = sequence
        .participants
        .iter()
        .map(|name| ui.painter().layout_no_wrap(name.clone(), ink.font.clone(), ink.text))
        .collect();
    let column = heads.iter().map(|g| g.size().x + 40.0).fold(120.0, f32::max);
    let row = ink.font.size * 2.4;
    let head_height = ink.font.size * 2.0;
    let height = head_height * 2.0 + row * (sequence.steps.len() as f32 + 0.5) + 16.0;
    let width = column * count as f32;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let x = |index: usize| rect.left() + column * (index as f32 + 0.5);
    let top = rect.top() + 4.0;
    let bottom = rect.bottom() - head_height - 4.0;
    for (index, head) in heads.iter().enumerate() {
        for y in [top, bottom] {
            let boxed = egui::Rect::from_center_size(
                egui::pos2(x(index), y + head_height / 2.0),
                egui::vec2(head.size().x + 20.0, head_height),
            );
            painter.rect(boxed, 3.0, ink.fill, egui::Stroke::new(1.3, ink.accent), egui::StrokeKind::Inside);
            painter.galley(boxed.center() - head.size() / 2.0, head.clone(), ink.text);
        }
        painter.extend(egui::Shape::dashed_line(
            &[egui::pos2(x(index), top + head_height), egui::pos2(x(index), bottom)],
            egui::Stroke::new(1.0, ink.line.gamma_multiply(0.6)),
            4.0,
            4.0,
        ));
    }
    for (step_index, step) in sequence.steps.iter().enumerate() {
        let y = top + head_height + row * (step_index as f32 + 1.0);
        match step {
            Step::Message { from, to, text, dashed } => {
                let (a, b) = (x(*from), x(*to));
                let stroke = egui::Stroke::new(1.3, ink.line);
                let galley = painter.layout_no_wrap(text.clone(), ink.font.clone(), ink.text);
                if from == to {
                    // To itself: a loop on the right.
                    let points = [egui::pos2(a, y - 6.0), egui::pos2(a + 30.0, y - 6.0), egui::pos2(a + 30.0, y + 6.0), egui::pos2(a, y + 6.0)];
                    painter.line(points.to_vec(), stroke);
                    painter.galley(egui::pos2(a + 36.0, y - galley.size().y / 2.0), galley, ink.text);
                    continue;
                }
                let (start, end) = (egui::pos2(a, y), egui::pos2(b, y));
                if *dashed {
                    painter.extend(egui::Shape::dashed_line(&[start, end], stroke, 5.0, 4.0));
                } else {
                    painter.line_segment([start, end], stroke);
                }
                let dir = if b > a { 1.0 } else { -1.0 };
                painter.add(egui::Shape::convex_polygon(
                    vec![end, end + egui::vec2(-9.0 * dir, -4.5), end + egui::vec2(-9.0 * dir, 4.5)],
                    ink.line,
                    egui::Stroke::NONE,
                ));
                painter.galley(
                    egui::pos2((a + b) / 2.0 - galley.size().x / 2.0, y - galley.size().y - 2.0),
                    galley,
                    ink.text,
                );
            }
            Step::Note { over, text } => {
                let left = over.iter().map(|i| x(*i)).fold(f32::INFINITY, f32::min);
                let right = over.iter().map(|i| x(*i)).fold(f32::NEG_INFINITY, f32::max);
                let galley = painter.layout_no_wrap(text.clone(), ink.font.clone(), ink.text);
                let w = (right - left + 40.0).max(galley.size().x + 16.0);
                let note = egui::Rect::from_center_size(egui::pos2((left + right) / 2.0, y), egui::vec2(w, galley.size().y + 8.0));
                painter.rect(note, 2.0, ink.fill, egui::Stroke::new(1.0, ink.accent.gamma_multiply(0.7)), egui::StrokeKind::Inside);
                painter.galley(note.center() - galley.size() / 2.0, galley, ink.text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowcharts_read_nodes_shapes_and_edges() {
        let source = "graph LR\n  A[Start] --> B{Ok?}\n  B -->|yes| C((Done))\n  B -- no --> D(Retry)\n  D -.-> A; C --- E\n";
        let Some(Diagram::Flowchart(chart)) = parse(source) else { panic!() };
        assert!(chart.horizontal);
        let shapes: Vec<_> = chart.nodes.iter().map(|n| (n.id.as_str(), n.label.as_str(), n.shape)).collect();
        assert_eq!(shapes, [
            ("A", "Start", Shape::Box),
            ("B", "Ok?", Shape::Diamond),
            ("C", "Done", Shape::Circle),
            ("D", "Retry", Shape::Round),
            ("E", "E", Shape::Box),
        ]);
        let edges: Vec<_> = chart.edges.iter().map(|e| (e.from, e.to, e.label.as_str(), e.dashed, e.arrow)).collect();
        assert_eq!(edges, [
            (0, 1, "", false, true),
            (1, 2, "yes", false, true),
            (1, 3, "no", false, true),
            (3, 0, "", true, true),
            (2, 4, "", false, false),
        ]);
        // A cycle doesn't loop the layering.
        assert_eq!(layers(&chart).len(), 5);
    }

    #[test]
    fn sequences_read_participants_messages_and_notes() {
        let source = "sequenceDiagram\n  participant A as Alice\n  A->>Bob: Hi\n  Bob-->>A: Hello\n  Note over A,Bob: Done\n";
        let Some(Diagram::Sequence(seq)) = parse(source) else { panic!() };
        assert_eq!(seq.participants, ["Alice", "Bob"]);
        assert_eq!(seq.steps.len(), 3);
        assert_eq!(seq.steps[1], Step::Message { from: 1, to: 0, text: "Hello".into(), dashed: true });
        assert_eq!(parse("pie\n \"a\": 1"), None);
    }
}
