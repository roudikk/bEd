//! Move, rotate and scale handles, drawn by bEd over the Scene view and
//! dragged here: the entity follows without waiting on the game.
use crate::camera::Projector;
use bedtime_ui::egui::{self, Color32, Pos2, Stroke};
use bevy::math::{Mat4, Quat, Vec2, Vec3};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Move,
    Rotate,
    Scale,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Space {
    #[default]
    World,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trs {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Trs {
    pub fn from_matrix(m: Mat4) -> Self {
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        Self {
            translation,
            rotation,
            scale,
        }
    }

    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    Axis(usize),
    Plane(usize),
    Uniform,
}

#[derive(Clone, Copy, Debug)]
pub struct Drag {
    handle: Handle,
    /// The entity's world transform when the drag began.
    start: Trs,
    /// Where on the handle the drag began (axis parameter, plane point, angle).
    grab: Vec3,
    grab_screen: Vec2,
    /// Its local transform then (for undo).
    pub start_local: Trs,
    pub current_world: Trs,
}

#[derive(Default)]
pub struct Gizmo {
    pub mode: Mode,
    pub space: Space,
    pub snap: bool,
    pub drag: Option<Drag>,
    /// The drag that just finished, for undo.
    pub last_drag: Option<Drag>,
    hovered: Option<Handle>,
}

pub struct Snap {
    pub move_step: f32,
    pub angle_step: f32,
    pub scale_step: f32,
}

pub const SNAP: Snap = Snap {
    move_step: 0.5,
    angle_step: 15.0,
    scale_step: 0.1,
};

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const SIZE: f32 = 90.0;

fn axis_color(i: usize, hot: bool) -> Color32 {
    let base = match i {
        0 => Color32::from_rgb(232, 72, 85),
        1 => Color32::from_rgb(120, 200, 70),
        _ => Color32::from_rgb(70, 140, 240),
    };
    if hot {
        Color32::from_rgb(255, 214, 90)
    } else {
        base
    }
}

pub enum Outcome {
    None,
    /// The entity's new world transform, mid-drag.
    Moved(Trs),
    /// The drag ended: from this local transform.
    Finished,
}

impl Gizmo {
    /// Draws the handles for an entity whose world transform is `world`, and
    /// handles the pointer. `response` is the view's.
    pub fn show(
        &mut self,
        painter: &egui::Painter,
        response: &egui::Response,
        projector: &Projector,
        world: Trs,
        snap_held: bool,
    ) -> Outcome {
        let current = self.drag.map_or(world, |d| d.current_world);
        let origin = current.translation;
        let Some(center) = projector.to_screen(origin) else {
            return Outcome::None;
        };
        let scale = projector.units_per_pixel(origin) * SIZE;
        let basis = match self.space {
            Space::World => [Vec3::X, Vec3::Y, Vec3::Z],
            Space::Local => AXES.map(|a| current.rotation * a),
        };
        let pointer = response.hover_pos().map(|p| Vec2::new(p.x, p.y));

        // Hover: the nearest handle under the pointer.
        if self.drag.is_none() {
            self.hovered = pointer.and_then(|p| self.pick(projector, origin, basis, scale, p));
        }
        let hot = self.drag.map(|d| d.handle).or(self.hovered);
        self.paint(painter, projector, origin, basis, scale, center, hot);

        let pressed = response.drag_started_by(egui::PointerButton::Primary);
        if let (true, Some(handle), None) = (pressed, self.hovered, self.drag) {
            let p = response
                .interact_pointer_pos()
                .map_or(center, |p| Vec2::new(p.x, p.y));
            let grab = self.grab(projector, handle, origin, basis, p);
            self.drag = Some(Drag {
                handle,
                start: current,
                grab,
                grab_screen: p,
                start_local: current,
                current_world: current,
            });
            return Outcome::None;
        }
        let Some(mut drag) = self.drag else {
            return Outcome::None;
        };
        if response.drag_stopped() || !response.dragged() && !response.drag_started() {
            self.last_drag = self.drag.take();
            return Outcome::Finished;
        }
        let Some(p) = response.interact_pointer_pos().map(|p| Vec2::new(p.x, p.y)) else {
            return Outcome::None;
        };
        let snap = self.snap != snap_held;
        let start = drag.start;
        let start_basis = match self.space {
            Space::World => [Vec3::X, Vec3::Y, Vec3::Z],
            Space::Local => AXES.map(|a| start.rotation * a),
        };
        let mut next = start;
        match (self.mode, drag.handle) {
            (Mode::Move, Handle::Axis(i)) => {
                let axis = start_basis[i];
                if let Some(t) = axis_param(projector, start.translation, axis, p) {
                    let mut moved = t - drag.grab.x;
                    if snap {
                        moved = (moved / SNAP.move_step).round() * SNAP.move_step;
                    }
                    next.translation = start.translation + axis * moved;
                }
            }
            (Mode::Move, Handle::Plane(i)) => {
                let normal = start_basis[i];
                let (o, d) = projector.ray(p);
                if let Some(hit) = plane_hit(o, d, start.translation, normal) {
                    let mut delta = hit - drag.grab;
                    if snap {
                        delta = (delta / SNAP.move_step).round() * SNAP.move_step;
                    }
                    next.translation = start.translation + delta;
                }
            }
            (Mode::Move, Handle::Uniform) => {
                // In the view's plane.
                let (o, d) = projector.ray(p);
                if let Some(hit) = plane_hit(o, d, start.translation, projector.forward) {
                    let mut delta = hit - drag.grab;
                    if snap {
                        delta = (delta / SNAP.move_step).round() * SNAP.move_step;
                    }
                    next.translation = start.translation + delta;
                }
            }
            (Mode::Rotate, Handle::Axis(i)) => {
                let axis = start_basis[i];
                let (o, d) = projector.ray(p);
                if let Some(hit) = plane_hit(o, d, start.translation, axis) {
                    let from = (drag.grab - start.translation).normalize_or_zero();
                    let to = (hit - start.translation).normalize_or_zero();
                    let mut angle = from.cross(to).dot(axis).atan2(from.dot(to));
                    if snap {
                        let step = SNAP.angle_step.to_radians();
                        angle = (angle / step).round() * step;
                    }
                    next.rotation =
                        (Quat::from_axis_angle(axis, angle) * start.rotation).normalize();
                }
            }
            (Mode::Rotate, _) => {
                // Free rotation, trackball-style.
                let delta = p - drag.grab_screen;
                let rotation = Quat::from_axis_angle(
                    projector.forward.cross(Vec3::Y).normalize_or(Vec3::X),
                    delta.y * 0.01,
                ) * Quat::from_axis_angle(Vec3::Y, delta.x * 0.01);
                next.rotation = (rotation * start.rotation).normalize();
            }
            (Mode::Scale, Handle::Axis(i)) => {
                let axis = start_basis[i];
                if let Some(t) = axis_param(projector, start.translation, axis, p) {
                    let mut factor = if drag.grab.x.abs() > 1e-5 {
                        t / drag.grab.x
                    } else {
                        1.0
                    };
                    if snap {
                        factor = (factor / SNAP.scale_step).round() * SNAP.scale_step;
                    }
                    let mut scale = start.scale;
                    scale[i] = start.scale[i] * factor;
                    next.scale = scale;
                }
            }
            (Mode::Scale, _) => {
                let delta = (p - drag.grab_screen).x - (p - drag.grab_screen).y;
                let mut factor = (1.0 + delta * 0.01).max(0.01);
                if snap {
                    factor = (factor / SNAP.scale_step).round().max(1.0) * SNAP.scale_step;
                }
                next.scale = start.scale * factor;
            }
        }
        drag.current_world = next;
        self.drag = Some(drag);
        Outcome::Moved(next)
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered.is_some()
    }

    fn grab(
        &self,
        projector: &Projector,
        handle: Handle,
        origin: Vec3,
        basis: [Vec3; 3],
        p: Vec2,
    ) -> Vec3 {
        let (o, d) = projector.ray(p);
        match (self.mode, handle) {
            (Mode::Move | Mode::Scale, Handle::Axis(i)) => Vec3::new(
                axis_param(projector, origin, basis[i], p).unwrap_or(1.0),
                0.0,
                0.0,
            ),
            (Mode::Move, Handle::Plane(i)) => plane_hit(o, d, origin, basis[i]).unwrap_or(origin),
            (Mode::Move, Handle::Uniform) => {
                plane_hit(o, d, origin, projector.forward).unwrap_or(origin)
            }
            (Mode::Rotate, Handle::Axis(i)) => {
                plane_hit(o, d, origin, basis[i]).unwrap_or(origin + basis[(i + 1) % 3])
            }
            _ => origin,
        }
    }

    fn pick(
        &self,
        projector: &Projector,
        origin: Vec3,
        basis: [Vec3; 3],
        scale: f32,
        p: Vec2,
    ) -> Option<Handle> {
        let center = projector.to_screen(origin)?;
        let mut best: Option<(f32, Handle)> = None;
        let mut consider = |d: f32, h: Handle| {
            if d < 9.0 && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, h));
            }
        };
        match self.mode {
            Mode::Move | Mode::Scale => {
                if (p - center).length() < 10.0 {
                    consider(0.0, Handle::Uniform);
                }
                for (i, axis) in basis.iter().enumerate() {
                    if let Some(end) = projector.to_screen(origin + *axis * scale) {
                        consider(segment_distance(p, center, end), Handle::Axis(i));
                    }
                }
                if self.mode == Mode::Move {
                    for i in 0..3 {
                        let (a, b) = (basis[(i + 1) % 3], basis[(i + 2) % 3]);
                        let quad = [0.25, 0.45].map(|s| s * scale);
                        let corners = [
                            origin + a * quad[0] + b * quad[0],
                            origin + a * quad[1] + b * quad[0],
                            origin + a * quad[1] + b * quad[1],
                            origin + a * quad[0] + b * quad[1],
                        ];
                        let screen: Option<Vec<Vec2>> =
                            corners.iter().map(|c| projector.to_screen(*c)).collect();
                        if let Some(screen) = screen
                            && point_in_quad(p, &screen)
                        {
                            consider(1.0, Handle::Plane(i));
                        }
                    }
                }
            }
            Mode::Rotate => {
                for i in 0..3 {
                    let ring = ring(projector, origin, basis[i], scale);
                    for pair in ring.windows(2) {
                        if let (Some(a), Some(b)) = (pair[0], pair[1]) {
                            consider(segment_distance(p, a, b), Handle::Axis(i));
                        }
                    }
                }
                if best.is_none()
                    && (p - center).length() < scale / projector.units_per_pixel(origin)
                {
                    best = Some((10.0, Handle::Uniform));
                }
            }
        }
        best.map(|(_, h)| h)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        painter: &egui::Painter,
        projector: &Projector,
        origin: Vec3,
        basis: [Vec3; 3],
        scale: f32,
        center: Vec2,
        hot: Option<Handle>,
    ) {
        let pos = |v: Vec2| Pos2::new(v.x, v.y);
        let outline = Color32::from_black_alpha(140);
        match self.mode {
            Mode::Move | Mode::Scale => {
                if self.mode == Mode::Move {
                    for i in 0..3 {
                        let (a, b) = (basis[(i + 1) % 3], basis[(i + 2) % 3]);
                        let corners = [
                            origin + a * 0.25 * scale + b * 0.25 * scale,
                            origin + a * 0.45 * scale + b * 0.25 * scale,
                            origin + a * 0.45 * scale + b * 0.45 * scale,
                            origin + a * 0.25 * scale + b * 0.45 * scale,
                        ];
                        let screen: Option<Vec<Pos2>> = corners
                            .iter()
                            .map(|c| projector.to_screen(*c).map(pos))
                            .collect();
                        if let Some(points) = screen {
                            let color = axis_color(i, hot == Some(Handle::Plane(i)));
                            painter.add(egui::Shape::convex_polygon(
                                points,
                                color.gamma_multiply(0.45),
                                Stroke::new(1.0, color),
                            ));
                        }
                    }
                }
                for (i, axis) in basis.iter().enumerate() {
                    let Some(end) = projector.to_screen(origin + *axis * scale) else {
                        continue;
                    };
                    let color = axis_color(i, hot == Some(Handle::Axis(i)));
                    painter.line_segment([pos(center), pos(end)], Stroke::new(4.0, outline));
                    painter.line_segment([pos(center), pos(end)], Stroke::new(2.5, color));
                    if self.mode == Mode::Move {
                        let dir = (end - center).normalize_or_zero();
                        let side = Vec2::new(-dir.y, dir.x);
                        let tip = end + dir * 12.0;
                        painter.add(egui::Shape::convex_polygon(
                            vec![pos(tip), pos(end + side * 5.0), pos(end - side * 5.0)],
                            color,
                            Stroke::new(1.0, outline),
                        ));
                    } else {
                        painter.rect_filled(
                            egui::Rect::from_center_size(pos(end), egui::vec2(9.0, 9.0)),
                            1.0,
                            color,
                        );
                    }
                }
                let uniform = hot == Some(Handle::Uniform);
                painter.circle(
                    pos(center),
                    5.0,
                    if uniform {
                        Color32::from_rgb(255, 214, 90)
                    } else {
                        Color32::from_white_alpha(220)
                    },
                    Stroke::new(1.0, outline),
                );
            }
            Mode::Rotate => {
                // The view-facing disc, then the three rings.
                let radius_px = scale / projector.units_per_pixel(origin);
                painter.circle_stroke(
                    pos(center),
                    radius_px * 1.08,
                    Stroke::new(
                        1.5,
                        if hot == Some(Handle::Uniform) {
                            Color32::from_rgb(255, 214, 90)
                        } else {
                            Color32::from_white_alpha(110)
                        },
                    ),
                );
                for i in 0..3 {
                    let color = axis_color(i, hot == Some(Handle::Axis(i)));
                    let points = ring(projector, origin, basis[i], scale);
                    for pair in points.windows(2) {
                        if let (Some(a), Some(b)) = (pair[0], pair[1]) {
                            // The far half of each ring fades.
                            let mid = (a + b) / 2.0;
                            let _ = mid;
                            painter.line_segment([pos(a), pos(b)], Stroke::new(2.5, color));
                        }
                    }
                }
            }
        }
    }
}

fn ring(projector: &Projector, origin: Vec3, axis: Vec3, radius: f32) -> Vec<Option<Vec2>> {
    let (u, v) = axis.any_orthonormal_pair();
    (0..=64)
        .map(|k| {
            let a = k as f32 / 64.0 * std::f32::consts::TAU;
            let point = origin + (u * a.cos() + v * a.sin()) * radius;
            // Only the half facing the camera.
            let facing = (point - origin).dot(projector.eye - origin) >= -radius * 0.05;
            if facing || projector.orthographic {
                projector.to_screen(point)
            } else {
                None
            }
        })
        .collect()
}

fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

fn point_in_quad(p: Vec2, quad: &[Vec2]) -> bool {
    let mut sign = 0.0;
    for i in 0..quad.len() {
        let a = quad[i];
        let b = quad[(i + 1) % quad.len()];
        let cross = (b - a).perp_dot(p - a);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

/// Where along `axis` through `origin` the ray through `screen` passes closest.
fn axis_param(projector: &Projector, origin: Vec3, axis: Vec3, screen: Vec2) -> Option<f32> {
    let (o, d) = projector.ray(screen);
    let w = origin - o;
    let a = axis.dot(axis);
    let b = axis.dot(d);
    let c = d.dot(d);
    let denom = a * c - b * b;
    if denom.abs() < 1e-6 {
        return None;
    }
    let dd = axis.dot(w);
    let e = d.dot(w);
    Some((b * e - c * dd) / denom)
}

fn plane_hit(origin: Vec3, direction: Vec3, point: Vec3, normal: Vec3) -> Option<Vec3> {
    let denom = direction.dot(normal);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (point - origin).dot(normal) / denom;
    (t > 0.0).then(|| origin + direction * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::EditorCamera;

    #[test]
    fn axis_parameter_follows_the_pointer() {
        let camera = EditorCamera::default();
        let projector = Projector::new(&camera, Vec2::ZERO, Vec2::new(800.0, 600.0));
        let origin = Vec3::ZERO;
        let target = projector.to_screen(Vec3::new(2.0, 0.0, 0.0)).unwrap();
        let t = axis_param(&projector, origin, Vec3::X, target).unwrap();
        assert!((t - 2.0).abs() < 1e-2, "{t}");
    }

    #[test]
    fn quads_contain_their_centre() {
        let quad = [
            Vec2::new(0.0, 0.0),
            Vec2::new(10.0, 0.0),
            Vec2::new(10.0, 10.0),
            Vec2::new(0.0, 10.0),
        ];
        assert!(point_in_quad(Vec2::new(5.0, 5.0), &quad));
        assert!(!point_in_quad(Vec2::new(15.0, 5.0), &quad));
    }
}
