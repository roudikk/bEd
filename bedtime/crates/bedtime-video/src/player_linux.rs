//! Playing a file with GStreamer: a `playbin` (which plays the sound to the
//! default output, and keeps time) whose video sink is an `appsink` handing
//! over each new frame as RGBA. Its bus is read when it's asked anything.
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::{Arc, Mutex},
};

pub struct Player {
    pipeline: gst::Element,
    sink: gst_app::AppSink,
    /// The newest frame, put here by the sink's thread.
    latest: Latest,
    /// Why it can't play, once it says.
    error: RefCell<Option<String>>,
    /// Wants to play (the pipeline gets there in its own time).
    playing: Cell<bool>,
    /// Played to the end.
    ended: Cell<bool>,
    /// A seek asked for before it could (it's opening).
    seek: Cell<Option<f64>>,
    /// The volume set last.
    volume: Cell<Option<(f32, bool)>>,
}

impl Player {
    pub fn open(path: &Path) -> Result<Self, String> {
        gst::init().map_err(|error| error.to_string())?;
        let uri = gst::glib::filename_to_uri(path, None).map_err(|error| error.to_string())?;
        let caps = gst_video::VideoCapsBuilder::new()
            .format(gst_video::VideoFormat::Rgba)
            .build();
        let sink = gst_app::AppSink::builder()
            .caps(&caps)
            .max_buffers(1)
            .drop(true)
            .build();
        let latest = Latest::default();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(keep(latest.clone(), false))
                .new_preroll(keep(latest.clone(), true))
                .build(),
        );
        let pipeline = gst::ElementFactory::make("playbin")
            .property("uri", uri.as_str())
            .property("video-sink", &sink)
            .build()
            .map_err(|_| "GStreamer's playbin is missing (install gstreamer1.0-plugins-base)")?;
        pipeline
            .set_state(gst::State::Paused)
            .map_err(|_| "It can't be played")?;
        Ok(Self {
            pipeline,
            sink,
            latest,
            error: RefCell::new(None),
            playing: Cell::new(false),
            ended: Cell::new(false),
            seek: Cell::new(None),
            volume: Cell::new(None),
        })
    }

    /// Read what the pipeline said: errors, and the end.
    fn poll(&self) {
        let Some(bus) = self.pipeline.bus() else {
            return;
        };
        while let Some(message) = bus.pop() {
            match message.view() {
                gst::MessageView::Error(error) => {
                    *self.error.borrow_mut() = Some(error.error().to_string());
                }
                gst::MessageView::Eos(_) => {
                    self.ended.set(true);
                    self.playing.set(false);
                    self.pipeline.set_state(gst::State::Paused).ok();
                }
                _ => {}
            }
        }
    }

    /// `Ok(false)` while it's opening; why it can't play.
    pub fn ready(&self) -> Result<bool, String> {
        self.poll();
        if let Some(error) = self.error.borrow().clone() {
            return Err(error);
        }
        let (_, state, _) = self.pipeline.state(gst::ClockTime::ZERO);
        let ready = state >= gst::State::Paused;
        if ready && let Some(at) = self.seek.take() {
            self.seek(at);
        }
        Ok(ready)
    }

    pub fn size(&self) -> [f32; 2] {
        self.sink
            .static_pad("sink")
            .and_then(|pad| pad.current_caps())
            .and_then(|caps| gst_video::VideoInfo::from_caps(&caps).ok())
            .map_or([0.0; 2], |info| [info.width() as f32, info.height() as f32])
    }

    pub fn duration(&self) -> f64 {
        self.pipeline
            .query_duration::<gst::ClockTime>()
            .map_or(0.0, |duration| duration.seconds_f64())
    }

    pub fn position(&self) -> f64 {
        self.poll();
        if self.ended.get() {
            return self.duration();
        }
        if let Some(at) = self.seek.get() {
            return at;
        }
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map_or(0.0, |position| position.seconds_f64())
    }

    pub fn playing(&self) -> bool {
        self.poll();
        self.playing.get()
    }

    pub fn play(&self) {
        self.playing.set(true);
        self.pipeline.set_state(gst::State::Playing).ok();
    }

    pub fn pause(&self) {
        self.playing.set(false);
        self.pipeline.set_state(gst::State::Paused).ok();
    }

    /// Go to `seconds` exactly (the frame shown follows).
    pub fn seek(&self, seconds: f64) {
        let at = gst::ClockTime::from_nseconds((seconds.max(0.0) * 1e9) as u64);
        let flags = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
        let (_, state, _) = self.pipeline.state(gst::ClockTime::ZERO);
        if state >= gst::State::Paused && self.pipeline.seek_simple(flags, at).is_ok() {
            self.ended.set(false);
            self.seek.set(None);
        } else {
            // Not open yet: once it is.
            self.seek.set(Some(seconds.max(0.0)));
        }
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        if self.volume.replace(Some((volume, muted))) != Some((volume, muted)) {
            self.pipeline
                .set_property("volume", (volume.clamp(0.0, 1.0)) as f64);
            self.pipeline.set_property("mute", muted);
        }
    }

    /// The frame to show now, if it's new: RGBA pixels and their size.
    pub fn frame(&self) -> Option<(Vec<u8>, [u32; 2])> {
        self.latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.pipeline.set_state(gst::State::Null).ok();
    }
}

type Latest = Arc<Mutex<Option<(Vec<u8>, [u32; 2])>>>;

/// A sink callback keeping its newest frame (or the preroll's, when paused).
fn keep(
    latest: Latest,
    preroll: bool,
) -> impl FnMut(&gst_app::AppSink) -> Result<gst::FlowSuccess, gst::FlowError> + Send + 'static {
    move |sink| {
        let sample = if preroll {
            sink.pull_preroll()
        } else {
            sink.pull_sample()
        }
        .map_err(|_| gst::FlowError::Eos)?;
        if let Some(frame) = pixels(&sample) {
            *latest
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(frame);
        }
        Ok(gst::FlowSuccess::Ok)
    }
}

/// A sample's pixels, tightly packed.
fn pixels(sample: &gst::Sample) -> Option<(Vec<u8>, [u32; 2])> {
    let info = gst_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let frame = gst_video::VideoFrame::from_buffer_readable(sample.buffer_owned()?, &info).ok()?;
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let stride = *frame.plane_stride().first()? as usize;
    let data = frame.plane_data(0).ok()?;
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in data.chunks(stride).take(height) {
        pixels.extend_from_slice(row.get(..width * 4)?);
    }
    Some((pixels, [width as u32, height as u32]))
}
