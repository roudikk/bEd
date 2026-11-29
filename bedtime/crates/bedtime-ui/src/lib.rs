//! Bed presentation on upstream egui/Bevy integration; the host owns its window and camera.
// `#[panel]` names `::bedtime_ui`, so it works in this crate too.
extern crate self as bedtime_ui;
/// `#[bedtime_ui::panel]`: see [`layouts::panel`].
pub use layouts::panel;
pub mod perf;
mod backdrop;
mod clipping;
pub mod code;
mod combo_box;
mod component;
#[cfg(feature = "data")]
pub mod data;
mod embedded;
mod floating;
pub mod fonts;
pub mod gallery;
pub mod hex;
mod icon_cache;
pub mod icons;
#[cfg(feature = "image")]
pub mod image;
pub mod latency;
pub mod layouts;
mod links;
#[cfg(target_os = "macos")]
mod macos_output;
#[cfg(feature = "markdown")]
pub mod markdown;
mod motion;
pub mod picker;
mod runtime;
pub mod theme;
pub mod tree;
mod viewport;
pub use backdrop::{BackdropStatus, SurfaceBackdrop, window_fill};
use bevy::prelude::*;
pub use code::CodeView;
pub use combo_box::ComboBox;
pub use component::{UiComponent, UiContext, UiDraw};
pub use egui;
pub use embedded::{EmbeddedRenderPlugin, ViewportHostPlugin, ViewportOutput};
pub use floating::Floating;
pub use icons::{BuiltinIcon, Icon, IconSet, IconSource, UiIconStatus, UiIcons, file_icon, icon_tint, is_test_path, test_fill, tint};
pub use latency::{LowLatencyPlugin, low_latency};
pub use links::{ExternalOpener, LinksWorldExt, open_with_system, request_open_externally};
pub use motion::{MotionPolicy, ease};
use std::sync::Mutex;
pub use theme::{Metrics, Theme};
pub use viewport::{UiViewport, free_layer, viewport_image};

/// While this resource exists, each frame's AccessKit tree (every widget's
/// role, label and bounds in points) is recorded in it. egui builds the whole
/// tree each frame.
#[cfg(feature = "accessibility")]
#[derive(Resource, Default)]
pub struct AccessibilityTree(pub Option<egui::accesskit::TreeUpdate>);

/// Wakes the app from another thread (a worker with new output), so a
/// reactive app updates and draws now rather than at its next input or
/// repaint. Without a window event loop (tests), waking does nothing.
#[derive(Resource, Clone, Default)]
pub struct UiWaker(Option<std::sync::Arc<dyn Fn() + Send + Sync>>);

impl UiWaker {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Some(std::sync::Arc::new(wake)))
    }

    pub fn wake(&self) {
        if let Some(wake) = &self.0 {
            wake();
        }
    }
}

fn install_waker(proxy: Option<Res<bevy::winit::EventLoopProxyWrapper>>, mut commands: Commands) {
    if let Some(proxy) = proxy {
        let proxy = (**proxy).clone();
        commands.insert_resource(UiWaker::new(move || {
            let _ = proxy.send_event(bevy::winit::WinitUserEvent::WakeUp);
        }));
    }
}

/// How long after the last input the rainbow keeps moving, in seconds.
const RAINBOW_ACTIVE: f64 = 2.0;

/// The rainbow's own time: it runs only while the window is in use, so it
/// picks up where it stopped. Advanced once a pass, however many inks ask;
/// while running, the window is drawn again 20 times a second.
fn rainbow_clock(ctx: &egui::Context) -> f32 {
    #[derive(Clone, Copy, Default)]
    struct Clock {
        value: f64,
        at: f64,
        pass: u64,
        input: f64,
    }
    let id = egui::Id::new("bedtime.rainbow_clock");
    let pass = ctx.cumulative_pass_nr();
    let (now, active) = ctx.input(|i| {
        let active = i.focused && (!i.events.is_empty() || i.pointer.is_moving());
        (i.time, active)
    });
    let mut clock = ctx.data(|data| data.get_temp::<Clock>(id)).unwrap_or(Clock {
        at: now,
        input: now,
        ..Default::default()
    });
    if clock.pass != pass {
        if active {
            clock.input = now;
        }
        let running = now - clock.input < RAINBOW_ACTIVE;
        if running {
            clock.value += (now - clock.at).clamp(0.0, 0.1);
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        clock.at = now;
        clock.pass = pass;
        ctx.data_mut(|data| data.insert_temp(id, clock));
    }
    clock.value as f32
}

/// bEd's selected text/caret cycle: three sine waves, 120 degrees apart.
/// It moves while someone's using the window (input in the last
/// `RAINBOW_ACTIVE` seconds) and keeps its colour when they stop: an idle
/// window isn't redrawn just to turn it. Reduced motion, or the rainbow
/// turned off, uses the theme accent.
pub fn rainbow_ink(ui: &egui::Ui, motion: MotionPolicy) -> egui::Color32 {
    if !motion.enabled || !motion.rainbow {
        return ui.visuals().selection.stroke.color;
    }
    let t = rainbow_clock(ui.ctx()) * 2.0;
    theme::color([
        t.sin() * 0.5 + 0.5,
        (t + 2.0944).sin() * 0.5 + 0.5,
        (t + 4.1888).sin() * 0.5 + 0.5,
        1.0,
    ])
}

/// Shared filled disclosure triangle; openness rotates right to down.
pub fn paint_chevron(
    painter: &egui::Painter,
    center: egui::Pos2,
    openness: f32,
    ink: egui::Color32,
) {
    let angle = openness * std::f32::consts::FRAC_PI_2;
    let rotate = |p: egui::Vec2| {
        center
            + egui::vec2(
                p.x * angle.cos() - p.y * angle.sin(),
                p.x * angle.sin() + p.y * angle.cos(),
            )
    };
    painter.add(egui::Shape::convex_polygon(
        vec![
            rotate(egui::vec2(-2.5, -4.0)),
            rotate(egui::vec2(2.5, 0.0)),
            rotate(egui::vec2(-2.5, 4.0)),
        ],
        ink,
        egui::Stroke::NONE,
    ));
}

/// bEd's 160 ms expansion (`ease`), including reversals and reduced motion.
pub fn animate_expansion(
    ctx: &egui::Context,
    id: egui::Id,
    open: bool,
    motion: MotionPolicy,
) -> f32 {
    ctx.animate_bool_with_time_and_easing(id, open, if motion.enabled { 0.16 } else { 0.0 }, ease)
}

/// Shared destination treatment for panel and content drag-and-drop. The caller
/// owns eligibility, geometry, clipping and any motion; invalid targets must not
/// call this painter. Thin targets retain the panel insertion-line treatment.
pub fn paint_drop_overlay(
    painter: &egui::Painter,
    palette: &theme::Palette,
    rect: egui::Rect,
    rounding: f32,
) {
    let border =
        std::array::from_fn(|i| palette.border[i] + (palette.text[i] - palette.border[i]) * 0.75);
    let fill = [border[0], border[1], border[2], border[3] * 0.14];
    let stroke = egui::Stroke::new(2.0, theme::color(border));
    if rect.width().abs() < 0.5 || rect.height().abs() < 0.5 {
        painter.line_segment([rect.min, rect.max], stroke);
    } else {
        painter.rect_filled(rect, rounding, theme::color(fill));
        painter.rect_stroke(rect, rounding, stroke, egui::StrokeKind::Inside);
    }
}

#[derive(Component, Default)]
/// A surface draws with its own `Theme` (colors) and `Metrics` (sizes),
/// bedtime-ui's dark theme and default sizes unless the app sets others.
#[require(
    UiCapture,
    MotionPolicy,
    UiDiagnostics,
    UiIconStatus,
    UiBackground,
    Theme,
    Metrics
)]
pub struct UiSurface;

/// Choose whether UI paints the theme background or the application paints its
/// own surfaces. UI cameras always clear to transparent before drawing.
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiBackground {
    #[default]
    Theme,
    Transparent,
}

/// Attach upstream egui to an application-owned camera targeting this window.
/// Removing this component ends its egui session and restores camera settings.
/// Reattaching creates a fresh EguiContext.
#[derive(Component)]
#[component(on_remove = runtime::remove_camera)]
#[require(bevy_egui::EguiContext)]
pub struct UiCamera(pub Entity);

#[derive(Component, Default, Clone, Copy, Debug)]
pub struct UiCapture {
    pub keyboard: bool,
    pub pointer: bool,
    /// Text editing was active during this frame, including when Enter ended it.
    pub text: bool,
    /// A popup or modal was active during this frame, including its closing key.
    pub modal: bool,
}

/// Present while something shows [`UiDiagnostics::vertices`] and `indices`:
/// counting them tessellates the frame a second time, so it's only done
/// when asked.
#[derive(Resource, Default)]
pub struct MeasureUiMesh;

#[derive(Component, Default, Clone, Debug)]
pub struct UiDiagnostics {
    pub frames: u64,
    pub vertices: usize,
    pub indices: usize,
    pub draw_ms: f64,
    pub error: Option<String>,
    pub active_animations: usize,
    pub icon_textures: usize,
    pub icon_rasterizations: u64,
}

#[derive(Component)]
#[relationship(relationship_target = SurfaceViews)]
pub struct InSurface(pub Entity);

#[derive(Component, Default)]
#[relationship_target(relationship = InSurface, linked_spawn)]
pub struct SurfaceViews(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ViewParts)]
pub struct InView(pub Entity);

#[derive(Component, Default)]
#[relationship_target(relationship = InView, linked_spawn)]
pub struct ViewParts(Vec<Entity>);

#[derive(Component)]
pub struct UiView {
    pub draw: UiDraw,
}

#[derive(Message, Clone, Debug)]
pub struct UiError(pub String);

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiSystems {
    Configure,
    Draw,
    /// PostUpdate: route scene cameras and copy simulation state using this
    /// frame's viewport observations. Runs before target resizing and Bevy's
    /// camera updates, so new targets receive their projection refresh together.
    SyncViewports,
    PrepareTargets,
    /// Core2d/Core3d render schedules: final platform color/alpha conversion.
    /// Application post-processing runs after egui_pass and before this set.
    PrepareOutput,
}

pub struct UiFrame<'a> {
    pub view: Entity,
    pub surface: Entity,
    pub ui: &'a mut egui::Ui,
    pub theme: &'a Theme,
    pub metrics: &'a Metrics,
    pub motion: MotionPolicy,
    pub(crate) icons: &'a Mutex<icon_cache::IconCache>,
}

impl<'services> UiFrame<'services> {
    /// Reborrow the drawing services separately from the current egui allocation.
    pub fn context(&self) -> UiContext<'services> {
        UiContext {
            view: self.view,
            surface: self.surface,
            theme: self.theme,
            metrics: self.metrics,
            motion: self.motion,
            icons: self.icons,
        }
    }

    pub fn for_view<'a>(&'a self, view: Entity, ui: &'a mut egui::Ui) -> UiFrame<'a> {
        UiFrame {
            view,
            surface: self.surface,
            ui,
            theme: self.theme,
            metrics: self.metrics,
            motion: self.motion,
            icons: self.icons,
        }
    }

    pub fn scope<R>(&mut self, builder: egui::UiBuilder, draw: impl FnOnce(UiFrame<'_>) -> R) -> R {
        let Self {
            view,
            surface,
            ui,
            theme,
            metrics,
            motion,
            icons,
        } = self;
        ui.scope_builder(builder, |ui| {
            draw(UiFrame {
                view: *view,
                surface: *surface,
                ui,
                theme,
                metrics,
                motion: *motion,
                icons,
            })
        })
        .inner
    }

    /// Constrain content painting to a rounded boundary, even if a child painter
    /// expands its rectangular clip. Popups on separate layers keep their bounds.
    /// GPU paint callbacks crossing the boundary must use a viewport image instead.
    pub fn clip_rounded<R>(
        &mut self,
        rect: egui::Rect,
        radius: impl Into<egui::CornerRadius>,
        draw: impl FnOnce(UiFrame<'_>) -> R,
    ) -> R {
        let ctx = self.ui.ctx().clone();
        let layer = self.ui.layer_id();
        let start = ctx.graphics_mut(|g| g.entry(layer).next_idx());
        let content_clip = self.ui.clip_rect().intersect(rect);
        let result = self.scope(egui::UiBuilder::new(), |frame| {
            frame.ui.set_clip_rect(content_clip);
            draw(frame)
        });
        clipping::finish(&ctx, layer, start, content_clip, rect, radius.into());
        result
    }

    /// Scroll vertically, keeping the track clear of the caller's corner radius
    /// without padding or shrinking the content itself. Use zero for square edges.
    pub fn scroll<R>(
        &mut self,
        id: impl std::hash::Hash + std::fmt::Debug,
        corner_radius: f32,
        draw: impl FnOnce(UiFrame<'_>) -> R,
    ) -> R {
        let Self {
            view,
            surface,
            ui,
            theme,
            metrics,
            motion,
            icons,
        } = self;
        // Keep the track clear of rounded container corners without padding
        // or shrinking the content itself.
        let bounds = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        let inset = corner_radius.min(bounds.height() * 0.5);
        let track = bounds.shrink2(egui::vec2(0.0, inset));
        egui::ScrollArea::vertical()
            .id_salt(id)
            .scroll_bar_rect(track)
            .show(ui, |ui| {
                draw(UiFrame {
                    view: *view,
                    surface: *surface,
                    ui,
                    theme,
                    metrics,
                    motion: *motion,
                    icons,
                })
            })
            .inner
    }

    /// Opt into padding around this content. Panel hosts provide the full area.
    pub fn padded<R>(&mut self, padding: [f32; 2], draw: impl FnOnce(UiFrame<'_>) -> R) -> R {
        let Self {
            view,
            surface,
            ui,
            theme,
            metrics,
            motion,
            icons,
        } = self;
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(padding[0] as i8, padding[1] as i8))
            .show(ui, |ui| {
                draw(UiFrame {
                    view: *view,
                    surface: *surface,
                    ui,
                    theme,
                    metrics,
                    motion: *motion,
                    icons,
                })
            })
            .inner
    }

    pub fn text_edit(&mut self, edit: egui::TextEdit<'_>) -> egui::text_edit::TextEditOutput {
        edit.show(self.ui)
    }

    /// An icon in the layout, `side` points square, drawn in `tint`. Hover it
    /// for a tooltip; it isn't a button.
    pub fn icon(
        &mut self,
        icon: impl Into<IconSource>,
        side: f32,
        tint: egui::Color32,
    ) -> egui::Response {
        let (rect, response) = self
            .ui
            .allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
        let pixels = (side * self.ui.ctx().pixels_per_point()).ceil().max(1.0) as u32;
        if let Some(texture) = self.icons.lock().unwrap().texture(&icon.into(), pixels) {
            self.ui.painter().image(
                texture,
                rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                tint,
            );
        }
        response
    }

    pub fn icon_at(&self, icon: impl Into<IconSource>, min: [f32; 2], side: f32) {
        let pixels = (side * self.ui.ctx().pixels_per_point()).ceil().max(1.0) as u32;
        if let Some(texture) = self.icons.lock().unwrap().texture(&icon.into(), pixels) {
            self.ui.painter().image(
                texture,
                egui::Rect::from_min_size(min.into(), egui::vec2(side, side)),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                theme::color(self.theme.palette.text),
            );
        }
    }

    /// [`Self::icon_at`] in `ink` instead of the text's colour.
    pub fn icon_tinted(
        &self,
        icon: impl Into<IconSource>,
        min: [f32; 2],
        side: f32,
        ink: egui::Color32,
    ) {
        let pixels = (side * self.ui.ctx().pixels_per_point()).ceil().max(1.0) as u32;
        if let Some(texture) = self.icons.lock().unwrap().texture(&icon.into(), pixels) {
            self.ui.painter().image(
                texture,
                egui::Rect::from_min_size(min.into(), egui::vec2(side, side)),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                ink,
            );
        }
    }

    /// An accent button using egui's normal hover, press and focus interaction.
    pub fn primary_button(&mut self, text: impl Into<egui::WidgetText>) -> egui::Response {
        let p = &self.theme.palette;
        let mut ink = p.panel_background;
        ink[3] = 1.0;
        self.ui
            .scope(|ui| {
                let visuals = &mut ui.style_mut().visuals;
                visuals.override_text_color = Some(theme::color(ink));
                for (widget, fill) in [
                    (&mut visuals.widgets.inactive, p.accent),
                    (
                        &mut visuals.widgets.hovered,
                        theme::mix(p.accent, p.text, 0.2),
                    ),
                    (&mut visuals.widgets.active, theme::mix(p.accent, ink, 0.2)),
                ] {
                    widget.bg_fill = theme::color(fill);
                    widget.weak_bg_fill = theme::color(fill);
                    widget.bg_stroke = egui::Stroke::NONE;
                    widget.fg_stroke = egui::Stroke::new(1.0, theme::color(ink));
                }
                ui.button(text)
            })
            .inner
    }

    /// Fade a state with this surface's cubic timing and reduced-motion policy.
    /// Retargeting starts at the displayed value; the initial state is settled.
    pub fn animate_bool(&self, id: egui::Id, target: bool) -> f32 {
        self.animate_bool_with_duration(id, target, self.motion.seconds)
    }

    /// Override the fade duration while preserving this surface's reduced-motion policy.
    pub fn animate_bool_with_duration(&self, id: egui::Id, target: bool, seconds: f32) -> f32 {
        let value = if target { 1.0 } else { 0.0 };
        motion::scalar(
            self.ui.ctx(),
            id,
            value,
            value,
            MotionPolicy {
                seconds,
                ..self.motion
            },
        )
    }

    pub fn icon_button(&mut self, icon: impl Into<IconSource>) -> egui::Response {
        self.icon_button_sized(icon, self.metrics.font_size)
    }

    /// Fixed artwork size in points; button padding still comes from egui spacing.
    pub fn icon_button_sized(&mut self, icon: impl Into<IconSource>, side: f32) -> egui::Response {
        self.icon_button_with(icon.into(), side, true)
    }

    /// An icon button with no background: hovering brightens the icon,
    /// pressing tints it (titlebar tools).
    pub fn icon_ink_button(&mut self, icon: impl Into<IconSource>, side: f32) -> egui::Response {
        self.icon_button_with(icon.into(), side, false)
    }

    /// An icon on a rounded square of its own, as IntelliJ's toolbar
    /// buttons are: a quiet tile at rest, brighter under the pointer. `ink`
    /// colours the icon (Run's green, Stop's red); else the text's.
    pub fn icon_tile_button(
        &mut self,
        icon: impl Into<IconSource>,
        side: f32,
        ink: Option<egui::Color32>,
    ) -> egui::Response {
        let icon = icon.into();
        let size = egui::vec2(side, side);
        let pixels = (side * self.ui.ctx().pixels_per_point()).ceil().max(1.0) as u32;
        let texture = self.icons.lock().unwrap().texture(&icon, pixels);
        let tile = egui::Vec2::splat(side + 12.0);
        let (rect, response) = self.ui.allocate_exact_size(tile, egui::Sense::click());
        let enabled = self.ui.is_enabled();
        let name = match &icon {
            IconSource::Builtin(icon) => icon.key(),
            IconSource::Asset(_) => "",
        };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
        let t = self.animate_bool(
            response.id.with("tile-hover"),
            response.hovered() || response.has_focus(),
        );
        let pressed = self.animate_bool(
            response.id.with("tile-press"),
            response.is_pointer_button_down_on(),
        );
        let p = &self.theme.palette;
        let fill = theme::color(theme::mix(
            theme::mix(theme::mix(p.background, p.text, 0.07), p.text, t * 0.1),
            p.text,
            pressed * 0.12,
        ));
        let stroke = theme::color(theme::mix(p.background, p.border, 0.8 + t * 0.2));
        let mut ink = ink.unwrap_or_else(|| theme::color(theme::mix(p.muted, p.text, 0.75 + t * 0.25)));
        if !enabled {
            ink = ink.gamma_multiply(0.4);
        }
        self.ui.painter().rect(
            rect,
            6.0,
            fill,
            egui::Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        if let Some(texture) = texture {
            self.ui.painter().image(
                texture,
                egui::Rect::from_center_size(rect.center(), size),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                ink,
            );
        }
        response
    }

    fn icon_button_with(
        &mut self,
        icon: IconSource,
        side: f32,
        background: bool,
    ) -> egui::Response {
        let size = egui::vec2(side, side);
        let pixels = (side * self.ui.ctx().pixels_per_point()).ceil().max(1.0) as u32;
        let texture = self.icons.lock().unwrap().texture(&icon, pixels);
        let padding = self.ui.spacing().button_padding;
        let (rect, response) = self
            .ui
            .allocate_exact_size(size + padding * 2.0, egui::Sense::click());
        // Accessibility (and scripts) name a built-in icon's button by its key.
        let enabled = self.ui.is_enabled();
        let name = match &icon {
            IconSource::Builtin(icon) => icon.key(),
            IconSource::Asset(_) => "",
        };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
        let t = self.animate_bool(
            response.id.with("icon-hover"),
            response.hovered() || response.has_focus(),
        );
        let p = &self.theme.palette;
        let pressed = self.animate_bool(
            response.id.with("icon-press"),
            response.is_pointer_button_down_on(),
        );
        let fill = theme::color(theme::mix(
            theme::mix(p.background, p.border, t * 0.65),
            p.text,
            pressed * 0.18,
        ));
        // At rest most of the way to the text's colour: muted alone is too
        // faint over a backdrop.
        let ink = theme::color(theme::mix(
            theme::mix(theme::mix(p.muted, p.text, 0.7), p.text, t),
            p.accent,
            pressed * 0.4,
        ));
        let fill = if self.ui.visuals().button_frame {
            fill
        } else {
            fill.gamma_multiply(t.max(pressed))
        };
        if background {
            self.ui.painter().rect_filled(rect, 4.0, fill);
        }
        if let Some(texture) = texture {
            self.ui.painter().image(
                texture,
                egui::Rect::from_center_size(rect.center(), size),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                ink,
            );
        }
        response
    }

    pub fn toggle(&mut self, value: &mut bool, label: &str) -> egui::Response {
        // A control's height, with a track a little inside it.
        let height = theme::control_height(&self.metrics);
        let track_size = egui::vec2(height * 1.6, height - 6.0);
        let knob = track_size.y / 2.0 - 3.0;
        let font = egui::FontId::proportional(self.metrics.font_size);
        let text =
            self.ui
                .painter()
                .layout_no_wrap(label.into(), font.clone(), egui::Color32::WHITE);
        let gap = if label.is_empty() { 0.0 } else { 10.0 };
        let (rect, response) = self.ui.allocate_exact_size(
            egui::vec2(track_size.x + gap + text.size().x, height),
            egui::Sense::click(),
        );
        let mut response = response;
        if response.clicked() {
            *value = !*value;
            response.mark_changed();
        }
        let enabled = self.ui.is_enabled();
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *value, label)
        });
        let t = motion::scalar(
            self.ui.ctx(),
            response.id.with("toggle-motion"),
            if *value { 1.0 } else { 0.0 },
            if *value { 1.0 } else { 0.0 },
            self.motion,
        );
        let track = egui::Rect::from_min_size(
            egui::pos2(rect.min.x, rect.center().y - track_size.y / 2.0),
            track_size,
        );
        let p = &self.theme.palette;
        let base = if *value { p.accent } else { p.border };
        let fill =
            if response.is_pointer_button_down_on() || response.has_focus() || response.clicked() {
                theme::mix(base, p.panel_background, 0.18)
            } else if response.hovered() || response.highlighted() {
                theme::mix(base, p.text, 0.12)
            } else {
                base
            };
        let fill = self.ui.ctx().animate_color_with_time(
            response.id.with("toggle-fill"),
            theme::color(fill),
            self.ui.style().animation_time,
        );
        self.ui
            .painter()
            .rect_filled(track, track_size.y / 2.0, fill);
        let travel = track_size.x - track_size.y;
        self.ui.painter().circle_filled(
            egui::pos2(
                track.min.x + track_size.y / 2.0 + t * travel,
                track.center().y,
            ),
            knob,
            theme::color(self.theme.palette.text),
        );
        self.ui.painter().text(
            egui::pos2(track.max.x + gap, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            font,
            theme::color(self.theme.palette.text),
        );
        response
    }

    /// Returns whether the tooltip was shown this frame.
    pub fn tooltip(&self, response: &egui::Response, text: impl Into<String>) -> bool {
        let text = text.into();
        self.tooltip_ui(response, |frame| {
            frame.ui.label(text);
        })
        .is_some()
    }

    /// Themed tooltip content with the same view identity and motion policy.
    pub fn tooltip_ui<R>(
        &self,
        response: &egui::Response,
        draw: impl FnOnce(UiFrame<'_>) -> R,
    ) -> Option<R> {
        let mut tooltip = egui::Tooltip::for_enabled(response).gap(self.metrics.popup_gap);
        tooltip.popup = tooltip
            .popup
            .frame(
                egui::Frame::popup(self.ui.style()).inner_margin(egui::Margin::symmetric(
                    self.metrics.tooltip_padding[0] as i8,
                    self.metrics.tooltip_padding[1] as i8,
                )),
            );
        tooltip
            .show(|ui| draw(self.for_view(self.view, ui)))
            .map(|response| response.inner)
    }
}

pub struct UiPlugin;
impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        assert!(
            app.get_sub_app(bevy::render::RenderApp).is_some(),
            "Install Bevy's renderer before UiPlugin"
        );
        assert!(
            app.is_plugin_added::<bevy::winit::WinitPlugin>(),
            "Install Bevy's WinitPlugin before UiPlugin"
        );
        app.insert_resource(bevy_egui::EguiGlobalSettings {
            auto_create_primary_context: false,
            ..default()
        })
        .add_plugins(bevy_egui::EguiPlugin::default())
        // When egui's font atlas grows or is rebuilt (text drawn at many new
        // sizes, as zooming a diagram does), bevy_egui replaces the texture
        // with a new Image asset. Unless that happens before this frame's
        // asset events, the renderer sees the new image a frame late, and
        // every egui mesh (all of which sample the atlas) goes undrawn for a
        // frame: the whole window flashes.
        .configure_sets(
            PostUpdate,
            bevy_egui::EguiPostUpdateSet::PostProcessOutput.before(bevy::asset::AssetEventSystems),
        );
        #[cfg(target_os = "macos")]
        macos_output::install(app);
        if !app.is_plugin_added::<ViewportHostPlugin>() {
            app.add_plugins(ViewportHostPlugin);
        }
        bevy::asset::load_internal_asset!(
            app,
            bevy_egui::render::EGUI_SHADER_HANDLE,
            "linear_egui.wesl",
            bevy::shader::Shader::from_wesl
        );
        icons::install(app);
        viewport::install(app);
        backdrop::install(app);
        theme::install_system_appearance(app);
        app.add_message::<UiError>()
            .init_resource::<bedtime_clipboard::Clipboard>()
            .init_resource::<runtime::Runtime>()
            .init_resource::<UiWaker>()
            .init_resource::<links::ExternalOpener>()
            .add_systems(PreUpdate, links::open_requested.after(UiSystems::Draw))
            .add_systems(PreStartup, install_waker)
            .add_systems(Update, theme::poll_theme_folder)
            .configure_sets(
                PreUpdate,
                UiSystems::Draw.after(bevy_egui::EguiPreUpdateSet::ProcessInput),
            )
            .add_systems(
                PreUpdate,
                runtime::configure
                    .in_set(UiSystems::Configure)
                    .before(bevy_egui::EguiPreUpdateSet::InitContexts),
            )
            .add_systems(
                PreUpdate,
                (viewport::reset_visibility, runtime::draw)
                    .chain()
                    .in_set(UiSystems::Draw),
            );
        #[cfg(feature = "system-fonts")]
        app.add_systems(PreUpdate, fonts::installed::poll.before(UiSystems::Draw));
    }
}

/// Draw again now: something a frame's systems changed (a language server's
/// answer, an edit queued for the editor) should show without waiting for
/// input. The UI draws first in a frame, so without this it'd show at the
/// next input or caret blink. (A bare `RequestRedraw` isn't enough: pacing
/// drops it when egui itself wants its next frame later.)
pub fn repaint_now(world: &mut World) {
    let mut contexts = world.query::<&mut bevy_egui::EguiContext>();
    for mut context in contexts.iter_mut(world) {
        context.get_mut().request_repaint();
    }
    world.write_message(bevy::window::RequestRedraw);
}

/// Create a surface root renderer. Nested components are ordinary function calls.
pub fn register_view(world: &mut World, surface: Entity, draw: UiDraw) -> Entity {
    assert!(
        world.get::<UiSurface>(surface).is_some(),
        "Drawing requires a UiSurface"
    );
    world.spawn((UiView { draw }, InSurface(surface))).id()
}

/// Mount a component with no external props as a surface root. Components with
/// props are composed by their caller and need no registration.
pub fn register_component<C>(world: &mut World, surface: Entity) -> Entity
where
    for<'a> C: UiComponent<Props<'a> = ()>,
{
    register_view(world, surface, |ui, world, context| {
        C::draw(ui, world, context, ())
    })
}

#[cfg(test)]
mod icon_tests;
#[cfg(test)]
mod tests;
