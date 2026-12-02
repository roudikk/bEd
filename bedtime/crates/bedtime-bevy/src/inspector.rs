//! Reflected values, as the agent sends them, drawn as editors. A change
//! becomes an `Edit` (its path in the value, old and new), sent to the game
//! and kept for undo.
use bedtime_ui::egui::{self, Color32, RichText};
use bevy::math::{EulerRot, Quat};
use serde_json::{Value, json};

/// What an edit changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Component { entity: u64, component: String },
    Asset { handle: u64, ty: String },
    Resource { resource: String },
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub target: Target,
    pub path: String,
    pub old: Value,
    pub new: Value,
    /// Part of a continuing gesture (a drag): merged into the last undo step.
    pub continuing: bool,
}

impl Edit {
    pub fn message(&self, value: &Value) -> Value {
        match &self.target {
            Target::Component { entity, component } => {
                json!({"t": "set", "edits": [{"e": entity, "c": component, "p": self.path, "v": value}]})
            }
            Target::Asset { handle, .. } => {
                json!({"t": "set_asset", "edits": [{"hid": handle, "p": self.path, "v": value}]})
            }
            Target::Resource { resource } => {
                json!({"t": "set_resource", "edits": [{"c": resource, "p": self.path, "v": value}]})
            }
        }
    }
}

pub struct Inspecting<'a> {
    pub target: Target,
    pub edits: &'a mut Vec<Edit>,
    /// An entity field was clicked: select it.
    pub select: &'a mut Option<u64>,
    pub read_only: bool,
}

impl Inspecting<'_> {
    fn edit(&mut self, path: &str, old: Value, new: Value, continuing: bool) {
        if self.read_only || old == new {
            return;
        }
        self.edits.push(Edit {
            target: self.target.clone(),
            path: path.to_string(),
            old,
            new,
            continuing,
        });
    }
}

const LABEL_WIDTH: f32 = 0.4;

/// A property row: the label at the left, the editor at the right.
fn row(ui: &mut egui::Ui, name: &str, value: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width();
    // Narrow (for the font): the label above, the editor the full width
    // under it, rather than both squeezed side by side.
    let font = ui.text_style_height(&egui::TextStyle::Body);
    if width < font * 17.0 {
        ui.label(RichText::new(pretty(name)).color(ui.visuals().weak_text_color()));
        ui.horizontal(|ui| value(ui));
        ui.add_space(2.0);
        return;
    }
    ui.horizontal(|ui| {
        let label_width = (width * LABEL_WIDTH).clamp(70.0, 220.0);
        // Left-aligned in a fixed column, so every row's editor starts at
        // the same x.
        let height = ui
            .text_style_height(&egui::TextStyle::Body)
            .max(ui.spacing().interact_size.y);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(label_width, height), egui::Sense::hover());
        let mut label = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        label.add(
            egui::Label::new(RichText::new(pretty(name)).color(label.visuals().weak_text_color()))
                .truncate(),
        );
        value(ui);
    });
}

/// `base_color` → `Base Color`.
pub fn pretty(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = true;
    for c in name.chars() {
        if c == '_' {
            out.push(' ');
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn kind(node: &Value) -> &str {
    node["k"].as_str().unwrap_or("")
}

fn ty(node: &Value) -> &str {
    node["ty"].as_str().unwrap_or("")
}

fn fields(node: &Value) -> Vec<(String, &Value)> {
    node["f"]
        .as_array()
        .map(|all| {
            all.iter()
                .enumerate()
                .map(|(i, f)| match f.as_array() {
                    Some(pair) if pair.len() == 2 && pair[0].is_string() => {
                        (pair[0].as_str().unwrap().to_string(), &pair[1])
                    }
                    _ => (i.to_string(), f),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A reflect path one field down: `.name`, or `.0` for a tuple's field.
fn join(path: &str, field: &str) -> String {
    format!("{path}.{field}")
}

/// Whether a value fits on its row (rather than under a header).
fn inline(node: &Value) -> bool {
    match kind(node) {
        "f" | "i" | "u" | "b" | "s" | "e" | "o" => true,
        "h" => node.get("asset").is_none(),
        "st" => is_vector(ty(node)) || ty(node) == "Quat" || is_color_struct(ty(node)),
        "tu" => node["f"]
            .as_array()
            .is_some_and(|f| f.len() == 1 && inline(&f[0])),
        "en" => {
            ty(node) == "Color"
                || node["f"].as_array().is_none_or(Vec::is_empty)
                || node["f"]
                    .as_array()
                    .is_some_and(|f| f.len() == 1 && f[0].as_array().is_some_and(|p| inline(&p[1])))
        }
        _ => false,
    }
}

fn is_vector(ty: &str) -> bool {
    matches!(
        ty,
        "Vec2"
            | "Vec3"
            | "Vec3A"
            | "Vec4"
            | "DVec2"
            | "DVec3"
            | "DVec4"
            | "IVec2"
            | "IVec3"
            | "IVec4"
            | "UVec2"
            | "UVec3"
            | "UVec4"
    )
}

fn is_color_struct(ty: &str) -> bool {
    matches!(ty, "Srgba" | "LinearRgba")
}

/// The fields of a struct-like value (a component's top level, say).
pub fn fields_ui(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    match kind(node) {
        "st" if !inline(node) => {
            for (name, field) in fields(node) {
                field_ui(ui, &name, field, &join(path, &name), cx);
            }
        }
        "tu" if !inline(node) => {
            for (name, field) in fields(node) {
                field_ui(ui, &name, field, &join(path, &name), cx);
            }
        }
        _ => field_ui(ui, "value", node, path, cx),
    }
}

fn field_ui(ui: &mut egui::Ui, name: &str, node: &Value, path: &str, cx: &mut Inspecting) {
    if inline(node) {
        row(ui, name, |ui| value_ui(ui, node, path, cx));
        return;
    }
    let id = ui.make_persistent_id(("bevy-field", path, ty(node)));
    let header = match kind(node) {
        "l" | "m" => format!("{}  [{}]", pretty(name), node["n"].as_u64().unwrap_or(0)),
        "h" => format!(
            "{}  ({})",
            pretty(name),
            node["aty"].as_str().unwrap_or("asset")
        ),
        "en" => format!("{}  {}", pretty(name), node["v"].as_str().unwrap_or("")),
        _ => pretty(name),
    };
    egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
        .show_header(ui, |ui| {
            ui.label(header);
        })
        .body(|ui| body_ui(ui, node, path, cx));
}

fn body_ui(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    match kind(node) {
        "st" | "tu" => {
            for (name, field) in fields(node) {
                field_ui(ui, &name, field, &join(path, &name), cx);
            }
        }
        "en" => {
            row(ui, "variant", |ui| variant_combo(ui, node, path, cx));
            for (name, field) in fields(node) {
                field_ui(ui, &name, field, &join(path, &name), cx);
            }
        }
        "l" => {
            for (i, item) in node["f"].as_array().into_iter().flatten().enumerate() {
                field_ui(ui, &format!("[{i}]"), item, &format!("{path}[{i}]"), cx);
            }
            let n = node["n"].as_u64().unwrap_or(0) as usize;
            let shown = node["f"].as_array().map_or(0, Vec::len);
            if n > shown {
                ui.weak(format!("… {} more", n - shown));
            }
        }
        "m" => {
            let mut read_only = Inspecting {
                target: cx.target.clone(),
                edits: cx.edits,
                select: cx.select,
                read_only: true,
            };
            for item in node["f"].as_array().into_iter().flatten() {
                if let Some(pair) = item.as_array() {
                    let key = pair.first().and_then(Value::as_str).unwrap_or("?");
                    field_ui(ui, key, &pair[1], path, &mut read_only);
                }
            }
        }
        "h" => {
            row(ui, "path", |ui| {
                ui.label(node["v"].as_str().unwrap_or(""));
            });
            if let (Some(asset), Some(handle)) = (node.get("asset"), node["hid"].as_u64()) {
                let mut inner = Inspecting {
                    target: Target::Asset {
                        handle,
                        ty: node["aty"].as_str().unwrap_or("asset").to_string(),
                    },
                    edits: cx.edits,
                    select: cx.select,
                    read_only: cx.read_only,
                };
                fields_ui(ui, asset, "", &mut inner);
            }
        }
        _ => value_ui(ui, node, path, cx),
    }
}

fn variant_combo(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    let current = node["v"].as_str().unwrap_or("").to_string();
    let variants: Vec<String> = node["vs"]
        .as_array()
        .map(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut chosen = current.clone();
    egui::ComboBox::from_id_salt(("variant", path))
        .selected_text(&current)
        .width(ui.available_width().min(160.0))
        .show_ui(ui, |ui| {
            for variant in &variants {
                ui.selectable_value(&mut chosen, variant.clone(), variant);
            }
        });
    if chosen != current {
        cx.edit(
            path,
            json!({"$variant": current}),
            json!({"$variant": chosen}),
            false,
        );
    }
}

/// A value on its row.
pub fn value_ui(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    let enabled = !cx.read_only;
    match kind(node) {
        "f" => {
            let old = node["v"].as_f64().unwrap_or(0.0);
            let mut v = old;
            let response = ui.add_enabled(
                enabled,
                egui::DragValue::new(&mut v)
                    .speed(speed(old))
                    .max_decimals(4),
            );
            if response.changed() {
                cx.edit(path, json!(old), json!(v), response.dragged());
            }
        }
        "i" | "u" => {
            let old = node["v"]
                .as_i64()
                .or_else(|| node["v"].as_u64().map(|u| u as i64))
                .unwrap_or(0);
            let mut v = old;
            let mut drag = egui::DragValue::new(&mut v).speed(0.2);
            if kind(node) == "u" {
                drag = drag.range(0..=i64::MAX);
            }
            let response = ui.add_enabled(enabled, drag);
            if response.changed() {
                cx.edit(path, json!(old), json!(v), response.dragged());
            }
        }
        "b" => {
            let old = node["v"].as_bool().unwrap_or(false);
            let mut v = old;
            if ui
                .add_enabled(enabled, egui::Checkbox::without_text(&mut v))
                .changed()
            {
                cx.edit(path, json!(old), json!(v), false);
            }
        }
        "s" => {
            let old = node["v"].as_str().unwrap_or("").to_string();
            if let Some(new) = text_field(ui, path, &old, enabled) {
                cx.edit(path, json!(old), json!(new), false);
            }
        }
        "e" => {
            let bits = node["v"].as_u64().unwrap_or(0);
            if ui.link(entity_label(bits)).clicked() {
                *cx.select = Some(bits);
            }
        }
        "h" => {
            let text = node["v"].as_str().unwrap_or("");
            ui.add(egui::Label::new(RichText::new(text).monospace()).truncate());
        }
        "o" => {
            let text = node["v"].as_str().unwrap_or("");
            ui.add(egui::Label::new(RichText::new(text).weak()).truncate())
                .on_hover_text(text);
        }
        "st" if is_vector(ty(node)) => vector_ui(ui, node, path, cx),
        "st" if ty(node) == "Quat" => quat_ui(ui, node, path, cx),
        "st" if is_color_struct(ty(node)) => color_ui(ui, node, path, cx),
        "tu" => {
            if let Some(first) = node["f"].as_array().and_then(|f| f.first()) {
                value_ui(ui, first, &format!("{path}.0"), cx);
            }
        }
        "en" if ty(node) == "Color" => {
            // A swatch for the colour, whichever space it's in (the game
            // sends it as sRGBA too); picking one makes it sRGBA.
            if let Some(rgba) = node["rgba"].as_array() {
                let c = |i: usize| rgba.get(i).and_then(Value::as_f64).unwrap_or(1.0) as f32;
                let old = [c(0), c(1), c(2), c(3)];
                let mut srgba = old;
                let response = ui
                    .add_enabled_ui(!cx.read_only, |ui| {
                        ui.color_edit_button_rgba_unmultiplied(&mut srgba)
                    })
                    .inner;
                if response.changed() {
                    cx.edit(path, json!({"$srgba": old}), json!({"$srgba": srgba}), true);
                }
                ui.weak(format!(
                    "#{:02x}{:02x}{:02x}{}",
                    (srgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (srgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (srgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    if srgba[3] < 1.0 {
                        format!(" {:.0}%", srgba[3] * 100.0)
                    } else {
                        String::new()
                    }
                ));
                ui.weak(node["v"].as_str().unwrap_or(""));
            } else if let Some((name, inner)) = fields(node).into_iter().next() {
                if is_color_struct(ty(inner)) {
                    color_ui(ui, inner, &join(path, &name), cx);
                }
                variant_combo(ui, node, path, cx);
            }
        }
        "en" => {
            variant_combo(ui, node, path, cx);
            if let Some((name, inner)) = fields(node).into_iter().next() {
                value_ui(ui, inner, &join(path, &name), cx);
            }
        }
        _ => {
            ui.weak("…");
        }
    }
}

fn speed(value: f64) -> f64 {
    (value.abs() * 0.01).clamp(0.001, 10.0)
}

pub fn entity_label(bits: u64) -> String {
    match bevy::ecs::entity::Entity::try_from_bits(bits) {
        Some(entity) => entity.to_string(),
        None => format!("#{bits}"),
    }
}

/// A text field that keeps what's typed until it's committed (Enter, or
/// leaving it); returns the committed text.
pub fn text_field(ui: &mut egui::Ui, path: &str, current: &str, enabled: bool) -> Option<String> {
    let id = ui.make_persistent_id(("bevy-text", path));
    let mut buffer: String = ui
        .data_mut(|d| d.get_temp::<String>(id))
        .unwrap_or_else(|| current.to_string());
    let response = ui.add_enabled(
        enabled,
        egui::TextEdit::singleline(&mut buffer)
            .id(id.with("edit"))
            .desired_width(ui.available_width()),
    );
    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, buffer.clone()));
        None
    } else if response.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
        (buffer != current).then_some(buffer)
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
        None
    }
}

const AXIS_COLORS: [Color32; 4] = [
    Color32::from_rgb(232, 72, 85),
    Color32::from_rgb(120, 200, 70),
    Color32::from_rgb(70, 140, 240),
    Color32::from_rgb(170, 170, 170),
];

/// Equal slots for a vector's parts, each with its coloured axis letter, in
/// one line, or one per line when they'd be too narrow. Every vector (and
/// rotation) lays out the same, so their fields line up. `draw` puts the
/// part's widget in its rectangle.
fn axes(
    ui: &mut egui::Ui,
    names: &[String],
    mut draw: impl FnMut(&mut egui::Ui, usize, egui::Rect) -> egui::Response,
) {
    let n = names.len().max(1);
    // The space left on the row, less a hair so rounding never pushes the
    // row (and with it the panel's layout) wider.
    let total = (ui.available_width() - 1.0).max(40.0);
    let gap = 4.0;
    // As tall as a button at the current font, so the number isn't cut.
    let height = (ui.text_style_height(&egui::TextStyle::Button)
        + ui.spacing().button_padding.y * 2.0)
        .max(ui.spacing().interact_size.y)
        .ceil();
    let letter = egui::TextStyle::Small.resolve(ui.style());
    let tag = (letter.size * 1.2).max(14.0).ceil();
    // In one line when each part has room for a six-character number at
    // this font; else one per line. The same for every vector, so their
    // fields line up.
    let button = egui::TextStyle::Button.resolve(ui.style());
    let room = ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap("-000.0".into(), button, Color32::WHITE)
            .size()
            .x
    }) + ui.spacing().button_padding.x * 2.0;
    let per_row = if (total - gap * (n as f32 - 1.0)) / n as f32 - tag >= room {
        n
    } else {
        1
    };
    let rows = n.div_ceil(per_row);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(total, rows as f32 * height + (rows as f32 - 1.0) * 2.0),
        egui::Sense::hover(),
    );
    let slot = (total - gap * (per_row as f32 - 1.0)) / per_row as f32;
    for (i, name) in names.iter().enumerate() {
        let (row, column) = (i / per_row, i % per_row);
        let min = egui::pos2(
            rect.left() + column as f32 * (slot + gap),
            rect.top() + row as f32 * (height + 2.0),
        );
        let tag_rect = egui::Rect::from_min_size(min, egui::vec2(tag, height));
        let color = AXIS_COLORS[i.min(3)];
        ui.painter().rect_filled(
            tag_rect,
            egui::CornerRadius {
                nw: 3,
                sw: 3,
                ne: 0,
                se: 0,
            },
            color.gamma_multiply(0.75),
        );
        ui.painter().text(
            tag_rect.center(),
            egui::Align2::CENTER_CENTER,
            name.chars()
                .next()
                .map(|c| c.to_ascii_uppercase())
                .unwrap_or('?'),
            letter.clone(),
            Color32::WHITE,
        );
        let field = egui::Rect::from_min_max(
            egui::pos2(min.x + tag, min.y),
            egui::pos2(min.x + slot, min.y + height),
        );
        // In a child that isn't allocated in the row: `put` would add the
        // field plus spacing to it, widening the row past the panel.
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field).layout(
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        ));
        // Never over the next part's tag, however long the number.
        child.set_clip_rect(field.intersect(ui.clip_rect()));
        draw(&mut child, i, field).on_hover_text(name.to_uppercase());
    }
}

/// The most decimals (up to `max`) that let `value` fit `width`.
fn fitting_decimals(ui: &egui::Ui, value: f64, width: f32, suffix: &str, max: usize) -> usize {
    let room = width - ui.spacing().button_padding.x * 2.0 - 2.0;
    let font = egui::TextStyle::Button.resolve(ui.style());
    (0..=max)
        .rev()
        .find(|&decimals| {
            let text = format!("{value:.decimals$}{suffix}");
            ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(text, font.clone(), Color32::WHITE)
                    .size()
                    .x
            }) <= room
        })
        .unwrap_or(0)
}

fn vector_ui(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    let parts = fields(node);
    let names: Vec<String> = parts.iter().map(|(n, _)| n.clone()).collect();
    let mut edits = Vec::new();
    let read_only = cx.read_only;
    axes(ui, &names, |ui, i, rect| {
        let (name, field) = &parts[i];
        let integer = matches!(kind(field), "i" | "u");
        let old = field["v"].as_f64().unwrap_or(0.0);
        let mut v = old;
        let decimals = if integer {
            0
        } else {
            fitting_decimals(ui, old, rect.width(), "", 3)
        };
        let mut drag = egui::DragValue::new(&mut v)
            .speed(if integer { 0.2 } else { speed(old).max(0.01) })
            .max_decimals(decimals);
        if kind(field) == "u" {
            drag = drag.range(0.0..=f64::MAX);
        }
        let response = ui
            .add_enabled_ui(!read_only, |ui| ui.add_sized(rect.size(), drag))
            .inner;
        if response.changed() {
            let new = if integer {
                json!(v.round() as i64)
            } else {
                json!(v)
            };
            edits.push((join(path, name), json!(old), new, response.dragged()));
        }
        response
    });
    for (path, old, new, dragging) in edits {
        cx.edit(&path, old, new, dragging);
    }
}

fn quat_ui(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    let get = |name: &str| {
        fields(node)
            .into_iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v["v"].as_f64())
            .unwrap_or(0.0) as f32
    };
    let q = Quat::from_xyzw(get("x"), get("y"), get("z"), get("w"));
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    // Euler angles, kept while editing so they don't flip about.
    let id = ui.make_persistent_id(("bevy-euler", path));
    let stored: Option<([f32; 3], [f32; 4])> = ui.data_mut(|d| d.get_temp(id));
    let mut degrees = match stored {
        Some((angles, quat)) if Quat::from_array(quat).abs_diff_eq(q, 1e-4) => angles,
        _ => [x.to_degrees(), y.to_degrees(), z.to_degrees()],
    };
    let mut changed = false;
    let mut dragging = false;
    let read_only = cx.read_only;
    let names = ["x".to_string(), "y".to_string(), "z".to_string()];
    axes(ui, &names, |ui, i, rect| {
        let response = ui
            .add_enabled_ui(!read_only, |ui| {
                let decimals = fitting_decimals(ui, degrees[i] as f64, rect.width(), "°", 1);
                ui.add_sized(
                    rect.size(),
                    egui::DragValue::new(&mut degrees[i])
                        .speed(0.5)
                        .suffix("°")
                        .max_decimals(decimals),
                )
            })
            .inner;
        changed |= response.changed();
        dragging |= response.dragged();
        response
    });
    if changed {
        let new = Quat::from_euler(
            EulerRot::YXZ,
            degrees[1].to_radians(),
            degrees[0].to_radians(),
            degrees[2].to_radians(),
        );
        ui.data_mut(|d| d.insert_temp(id, (degrees, new.to_array())));
        let old = json!({"x": q.x, "y": q.y, "z": q.z, "w": q.w});
        let new = json!({"x": new.x, "y": new.y, "z": new.z, "w": new.w});
        cx.edit(path, old, new, dragging);
    }
}

fn color_ui(ui: &mut egui::Ui, node: &Value, path: &str, cx: &mut Inspecting) {
    let get = |name: &str| {
        fields(node)
            .into_iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v["v"].as_f64())
            .unwrap_or(0.0) as f32
    };
    let old = [get("red"), get("green"), get("blue"), get("alpha")];
    let linear = ty(node) == "LinearRgba";
    // The picker works in sRGB.
    let mut srgba = if linear {
        [to_srgb(old[0]), to_srgb(old[1]), to_srgb(old[2]), old[3]]
    } else {
        old
    };
    let response = ui
        .add_enabled_ui(!cx.read_only, |ui| {
            ui.color_edit_button_rgba_unmultiplied(&mut srgba)
        })
        .inner;
    if response.changed() {
        let new = if linear {
            [
                to_linear(srgba[0]),
                to_linear(srgba[1]),
                to_linear(srgba[2]),
                srgba[3],
            ]
        } else {
            srgba
        };
        let as_json =
            |c: [f32; 4]| json!({"red": c[0], "green": c[1], "blue": c[2], "alpha": c[3]});
        cx.edit(path, as_json(old), as_json(new), true);
    }
    ui.weak(format!(
        "#{:02x}{:02x}{:02x}",
        (srgba[0].clamp(0.0, 1.0) * 255.0) as u8,
        (srgba[1].clamp(0.0, 1.0) * 255.0) as u8,
        (srgba[2].clamp(0.0, 1.0) * 255.0) as u8
    ));
}

fn to_srgb(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

fn to_linear(srgb: f32) -> f32 {
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prettifies_field_names() {
        assert_eq!(pretty("base_color"), "Base Color");
        assert_eq!(pretty("x"), "X");
    }

    #[test]
    fn colour_spaces_round_trip() {
        for v in [0.0, 0.002, 0.2, 0.5, 1.0] {
            assert!((to_linear(to_srgb(v)) - v).abs() < 1e-5);
        }
    }

    #[test]
    fn entity_labels() {
        let entity = bevy::ecs::entity::Entity::from_raw_u32(12).unwrap();
        assert_eq!(entity_label(entity.to_bits()), entity.to_string());
    }

    /// What a drawn shape covers: its rectangle, its clip, and its text.
    struct Drawn {
        rect: egui::Rect,
        clip: egui::Rect,
        text: Option<String>,
    }

    /// Draws a Transform as the inspector does (in a scroll area, under a
    /// component header), at `font` points, and returns what was drawn and
    /// the panel's rectangle.
    fn lay_out_transform(width: f32, font: f32) -> (egui::Rect, Vec<Drawn>) {
        let v = |x: f64, y: f64, z: f64, ty: &str| json!({"k": "st", "ty": ty, "f": [["x", {"k": "f", "v": x}], ["y", {"k": "f", "v": y}], ["z", {"k": "f", "v": z}]]});
        let mut rotation = v(-0.03, -0.13, 0.0, "Quat");
        rotation["f"]
            .as_array_mut()
            .unwrap()
            .push(json!(["w", {"k": "f", "v": 0.99}]));
        let node = json!({"k": "st", "ty": "Transform", "f": [
            ["translation", v(-257.645, 234.538, -420.655, "Vec3")],
            ["rotation", rotation],
            ["scale", v(1.0, 1.0, 1.0, "Vec3")],
        ]});
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| {
            for (text_style, id) in style.text_styles.iter_mut() {
                id.size = match text_style {
                    egui::TextStyle::Small => font * 0.75,
                    egui::TextStyle::Heading => font * 1.3,
                    _ => font,
                };
            }
        });
        let mut panel = egui::Rect::NOTHING;
        let mut drawn = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 600.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                panel = ui.max_rect();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let id = ui.make_persistent_id("component");
                        egui::collapsing_header::CollapsingState::load_with_default_open(
                            ui.ctx(),
                            id,
                            true,
                        )
                        .show_header(ui, |ui| {
                            ui.label("Transform");
                        })
                        .body(|ui| {
                            let mut edits = Vec::new();
                            let mut select = None;
                            let mut cx = Inspecting {
                                target: Target::Component {
                                    entity: 1,
                                    component: "Transform".into(),
                                },
                                edits: &mut edits,
                                select: &mut select,
                                read_only: false,
                            };
                            fields_ui(ui, &node, "", &mut cx);
                        });
                    });
            });
            output.textures_delta.clear();
            drawn = output
                .shapes
                .iter()
                .filter_map(|c| {
                    // Text: the whole line box (ascent to descent), not just the ink.
                    let (rect, text) = match &c.shape {
                        egui::Shape::Text(t) => (
                            t.galley.rect.translate(t.pos.to_vec2()),
                            Some(t.galley.text().to_string()),
                        ),
                        shape => (shape.visual_bounding_rect(), None),
                    };
                    (rect.is_finite() && rect.is_positive()).then_some(Drawn {
                        rect,
                        clip: c.clip_rect,
                        text,
                    })
                })
                .collect();
        }
        (panel, drawn)
    }

    #[test]
    fn vector_fields_fit_and_line_up() {
        for font in [13.0, 19.0] {
            for width in [220.0, 300.0, 380.0, 520.0] {
                let (panel, drawn) = lay_out_transform(width, font);
                let at = format!("at {width} wide, font {font}");
                for d in &drawn {
                    let seen = d.rect.intersect(d.clip);
                    assert!(
                        seen.right() <= panel.right() + 0.5,
                        "{at}: {:?} past {panel:?}",
                        d.rect
                    );
                }
                let texts: Vec<&Drawn> = drawn
                    .iter()
                    .filter(|d| d.text.as_ref().is_some_and(|t| !t.trim().is_empty()))
                    .collect();
                // No text cut by its clip (a field too small for its font).
                for d in &texts {
                    assert!(
                        d.clip.expand(0.5).contains_rect(d.rect),
                        "{at}: {:?} cut: {:?} in {:?}",
                        d.text,
                        d.rect,
                        d.clip
                    );
                }
                // No text over other text (a number over an axis letter).
                for (i, a) in texts.iter().enumerate() {
                    for b in &texts[i + 1..] {
                        assert!(
                            !a.rect.shrink(1.0).intersects(b.rect.shrink(1.0)),
                            "{at}: {:?} {:?} overlaps {:?} {:?}",
                            a.text,
                            a.rect,
                            b.text,
                            b.rect
                        );
                    }
                }
                // The axis letters line up across the rows.
                let tags: Vec<&Drawn> = texts
                    .iter()
                    .copied()
                    .filter(|d| matches!(d.text.as_deref(), Some("X" | "Y" | "Z")))
                    .collect();
                assert_eq!(
                    tags.len(),
                    9,
                    "{at}: three axis letters for each of three rows"
                );
                for letter in ["X", "Y", "Z"] {
                    let xs: Vec<f32> = tags
                        .iter()
                        .filter(|d| d.text.as_deref() == Some(letter))
                        .map(|d| d.rect.center().x)
                        .collect();
                    assert!(
                        xs.iter().all(|x| (x - xs[0]).abs() < 1.0),
                        "{at}: {letter} at {xs:?}"
                    );
                }
            }
        }
    }
}
