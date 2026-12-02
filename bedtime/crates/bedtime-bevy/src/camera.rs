//! The Scene view's camera: bEd moves it; the game renders through it.
use bevy::math::{EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};
use serde_json::{Value, json};

pub const NEAR: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorCamera {
    /// What it orbits and dollies toward.
    pub pivot: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Vertical, radians.
    pub fov: f32,
    /// A 2D game: an orthographic camera looking down -Z.
    pub two_d: bool,
    /// 2D: world units per pixel.
    pub zoom: f32,
    /// Fly speed, units per second.
    pub speed: f32,
}

impl Default for EditorCamera {
    fn default() -> Self {
        Self {
            pivot: Vec3::new(0.0, 0.5, 0.0),
            yaw: -0.65,
            pitch: -0.45,
            distance: 14.0,
            fov: 50f32.to_radians(),
            two_d: false,
            zoom: 1.0,
            speed: 6.0,
        }
    }
}

impl EditorCamera {
    pub fn rotation(&self) -> Quat {
        if self.two_d {
            Quat::IDENTITY
        } else {
            Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
        }
    }

    pub fn translation(&self) -> Vec3 {
        if self.two_d {
            Vec3::new(self.pivot.x, self.pivot.y, 999.0)
        } else {
            self.pivot + self.rotation() * Vec3::Z * self.distance
        }
    }

    pub fn orbit(&mut self, delta: Vec2) {
        self.yaw -= delta.x * 0.008;
        self.pitch = (self.pitch - delta.y * 0.008).clamp(-1.55, 1.55);
    }

    /// Turns the camera where it stands (fly mode's mouse look).
    pub fn look(&mut self, delta: Vec2) {
        let position = self.translation();
        self.orbit(delta * 0.6);
        self.pivot = position - self.rotation() * Vec3::Z * self.distance;
    }

    /// Moves by a drag of `delta` pixels in a view `height` pixels tall.
    pub fn pan(&mut self, delta: Vec2, height: f32) {
        if self.two_d {
            self.pivot += Vec3::new(-delta.x, delta.y, 0.0) * self.zoom;
            return;
        }
        let per_pixel = 2.0 * self.distance * (self.fov / 2.0).tan() / height.max(1.0);
        self.pivot += self.rotation() * Vec3::new(-delta.x * per_pixel, delta.y * per_pixel, 0.0);
    }

    /// Wheel: toward the pivot (or zooms, in 2D). `at` is the cursor's offset
    /// from the view's centre, in pixels, for zooming toward it in 2D.
    pub fn dolly(&mut self, amount: f32, at: Vec2) {
        let factor = (1.0 - amount * 0.0015).clamp(0.5, 1.5);
        if self.two_d {
            let before = at * self.zoom;
            self.zoom = (self.zoom * factor).clamp(0.0005, 500.0);
            let after = at * self.zoom;
            self.pivot += Vec3::new(before.x - after.x, after.y - before.y, 0.0);
            return;
        }
        self.distance = (self.distance * factor).clamp(0.05, 50_000.0);
    }

    /// Fly: `direction` in the camera's frame (x right, y up, z back).
    pub fn fly(&mut self, direction: Vec3, seconds: f32) {
        if direction == Vec3::ZERO {
            return;
        }
        let step = self.rotation() * direction.normalize() * self.speed * seconds;
        self.pivot += step;
    }

    /// Stands at `position` looking along `rotation`, orbiting a point
    /// ahead in proportion to the scene's scale (how far from the origin).
    pub fn look_from(&mut self, position: Vec3, rotation: Quat) {
        let (yaw, pitch, _) = rotation.to_euler(EulerRot::YXZ);
        self.yaw = yaw;
        self.pitch = pitch.clamp(-1.55, 1.55);
        self.distance = (position.length() * 0.1).clamp(5.0, 5_000.0);
        self.pivot = position - self.rotation() * Vec3::Z * self.distance;
        self.speed = (self.distance * 0.6).clamp(6.0, 3_000.0);
    }

    /// Shows a sphere at `center` of `radius` whole.
    pub fn frame(&mut self, center: Vec3, radius: f32, height: f32) {
        self.pivot = center;
        if self.two_d {
            self.zoom = (radius * 2.4 / height.max(1.0)).max(0.0005);
        } else {
            self.distance = (radius / (self.fov / 2.0).sin() * 1.15).max(0.5);
        }
    }

    #[allow(deprecated)]
    pub fn clip_from_view(&self, size: Vec2) -> Mat4 {
        let aspect = size.x / size.y.max(1.0);
        if self.two_d {
            let w = size.x * self.zoom / 2.0;
            let h = size.y * self.zoom / 2.0;
            // Bevy's orthographic: reverse depth, near -1000, far 1000.
            Mat4::orthographic_rh(-w, w, -h, h, 1000.0, -1000.0)
        } else {
            Mat4::perspective_infinite_reverse_rh(self.fov, aspect, NEAR)
        }
    }

    pub fn world_from_view(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rotation(), self.translation())
    }

    pub fn clip_from_world(&self, size: Vec2) -> Mat4 {
        self.clip_from_view(size) * self.world_from_view().inverse()
    }

    /// The message that tells the agent where the camera is.
    pub fn message(&self) -> Value {
        let t = self.translation();
        let r = self.rotation();
        json!({
            "t": "camera",
            "translation": [t.x, t.y, t.z],
            "rotation": [r.x, r.y, r.z, r.w],
            "fov": self.fov,
            "orthographic": self.two_d,
            "scale": self.zoom,
        })
    }
}

/// A view's projection, for going between the world and its pixels.
#[derive(Clone, Copy, Debug)]
pub struct Projector {
    pub clip_from_world: Mat4,
    pub world_from_clip: Mat4,
    /// The view's rectangle, in points.
    pub min: Vec2,
    pub size: Vec2,
    pub eye: Vec3,
    pub orthographic: bool,
    pub forward: Vec3,
}

impl Projector {
    pub fn new(camera: &EditorCamera, min: Vec2, size: Vec2) -> Self {
        let clip_from_world = camera.clip_from_world(size);
        Self {
            clip_from_world,
            world_from_clip: clip_from_world.inverse(),
            min,
            size,
            eye: camera.translation(),
            orthographic: camera.two_d,
            forward: camera.rotation() * -Vec3::Z,
        }
    }

    /// Where a world point shows, if it's in front of the camera.
    pub fn to_screen(&self, point: Vec3) -> Option<Vec2> {
        let clip = self.clip_from_world * point.extend(1.0);
        if clip.w <= 1e-5 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(self.min + Vec2::new((ndc.x + 1.0) / 2.0, (1.0 - ndc.y) / 2.0) * self.size)
    }

    /// The ray through a screen point: origin and unit direction.
    pub fn ray(&self, screen: Vec2) -> (Vec3, Vec3) {
        let uv = (screen - self.min) / self.size;
        let ndc = Vec2::new(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        let unproject = |z: f32| {
            let p = self.world_from_clip * Vec4::new(ndc.x, ndc.y, z, 1.0);
            p.truncate() / p.w
        };
        // Reverse depth: 1 is the near plane.
        let near = unproject(1.0);
        let far = unproject(if self.orthographic { 0.0 } else { 0.01 });
        (near, (far - near).normalize_or(self.forward))
    }

    /// World units per pixel at `point`: keeps gizmos the same size on screen.
    pub fn units_per_pixel(&self, point: Vec3) -> f32 {
        let a = self.to_screen(point);
        let side = (self.forward.cross(Vec3::Y)).normalize_or(Vec3::X);
        let b = self.to_screen(point + side);
        match (a, b) {
            (Some(a), Some(b)) => 1.0 / (a - b).length().max(1e-4),
            _ => (point - self.eye).length() * 0.002,
        }
    }

    /// Where the ray through `screen` meets the ground (y = 0), else a point
    /// in front of the camera.
    pub fn ground(&self, screen: Vec2) -> Vec3 {
        let (origin, direction) = self.ray(screen);
        if self.orthographic {
            return Vec3::new(origin.x, origin.y, 0.0);
        }
        if direction.y.abs() > 1e-4 {
            let t = -origin.y / direction.y;
            if t > 0.0 && t < 500.0 {
                return origin + direction * t;
            }
        }
        origin + direction * 8.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_and_unprojects() {
        let camera = EditorCamera::default();
        let projector = Projector::new(&camera, Vec2::ZERO, Vec2::new(800.0, 600.0));
        let center = projector.to_screen(camera.pivot).unwrap();
        assert!((center - Vec2::new(400.0, 300.0)).length() < 0.5);
        let (origin, direction) = projector.ray(Vec2::new(400.0, 300.0));
        let to_pivot = (camera.pivot - origin).normalize();
        assert!(direction.dot(to_pivot) > 0.9999);
    }

    #[test]
    fn looking_keeps_the_camera_in_place() {
        let mut camera = EditorCamera::default();
        let before = camera.translation();
        camera.look(Vec2::new(40.0, -20.0));
        assert!((camera.translation() - before).length() < 1e-3);
    }

    #[test]
    fn two_d_zooms_toward_the_cursor() {
        let mut camera = EditorCamera {
            two_d: true,
            ..Default::default()
        };
        let size = Vec2::new(800.0, 600.0);
        let cursor = Vec2::new(600.0, 200.0);
        let before = Projector::new(&camera, Vec2::ZERO, size).ground(cursor);
        camera.dolly(120.0, cursor - size / 2.0);
        let after = Projector::new(&camera, Vec2::ZERO, size).ground(cursor);
        assert!(
            (before - after).truncate().length() < 1e-3,
            "{before} {after}"
        );
    }
}
