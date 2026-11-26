//! Playing a file with Media Foundation: a worker thread reads it with an
//! `IMFSourceReader` (frames converted to RGB32, the sound to float PCM),
//! queues the frames by time and feeds the sound to rodio. The clock is
//! kept here: wall time while playing, held still while a seek catches up,
//! so the picture and the sound start together.
use std::{
    collections::VecDeque,
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::StructuredStorage::PROPVARIANT,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{GUID, PCWSTR},
};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
/// How far ahead of the clock to decode, in seconds.
const LEAD: f64 = 0.5;
/// Frames decoded ahead, at most (each is a whole picture).
const QUEUED: usize = 4;
/// Media Foundation's time unit: 100 ns.
const UNIT: f64 = 10_000_000.0;

pub struct Player {
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

struct State {
    /// What's known once it's open, or why it can't play.
    info: Result<Option<Info>, String>,
    clock: Clock,
    /// Decoded frames, oldest first.
    frames: VecDeque<Frame>,
    /// Whether a frame was handed over since the last seek.
    shown: bool,
    /// A seek for the worker to do.
    seek: Option<f64>,
    /// Counts seeks, so the worker drops what it read before one.
    generation: u64,
    sound: Arc<Sound>,
    quit: bool,
}

#[derive(Clone, Copy)]
struct Info {
    size: [u32; 2],
    duration: f64,
}

struct Frame {
    time: f64,
    pixels: Vec<u8>,
    size: [u32; 2],
}

/// Where it is: `base`, plus the time since `since` while running. It runs
/// while playing, unless a seek is still decoding.
#[derive(Default)]
struct Clock {
    base: f64,
    since: Option<Instant>,
    playing: bool,
    seeking: bool,
}

impl Clock {
    fn now(&self) -> f64 {
        self.base
            + self
                .since
                .map_or(0.0, |since| since.elapsed().as_secs_f64())
    }

    fn running(&self) -> bool {
        self.playing && !self.seeking
    }
}

/// The sound decoded ahead (interleaved samples), which the speakers take.
#[derive(Default)]
struct Sound {
    samples: Mutex<VecDeque<f32>>,
    playing: AtomicBool,
    /// An `f32`'s bits.
    volume: AtomicU32,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl State {
    /// Start or stop the clock and the sound to match `playing`/`seeking`.
    fn sync(&mut self) {
        let running = self.clock.running();
        match (running, self.clock.since) {
            (true, None) => self.clock.since = Some(Instant::now()),
            (false, Some(_)) => {
                self.clock.base = self.clock.now();
                self.clock.since = None;
            }
            _ => {}
        }
        self.sound.playing.store(running, Ordering::Relaxed);
    }

    /// At the end: stop there.
    fn tick(&mut self) {
        let duration = self.duration();
        if self.clock.playing && duration > 0.0 && self.clock.now() >= duration {
            self.clock.playing = false;
            self.sync();
            self.clock.base = duration;
        }
    }

    fn duration(&self) -> f64 {
        match &self.info {
            Ok(Some(info)) => info.duration,
            _ => 0.0,
        }
    }
}

impl Player {
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = wide(path);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                info: Ok(None),
                // Decoding up to the start, like after a seek.
                clock: Clock {
                    seeking: true,
                    ..default()
                },
                frames: VecDeque::new(),
                shown: false,
                seek: None,
                generation: 0,
                sound: Arc::new(Sound {
                    volume: AtomicU32::new(1f32.to_bits()),
                    ..default()
                }),
                quit: false,
            }),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("bedtime-video".into())
            .spawn(move || work(&path, &worker))
            .map_err(|error| error.to_string())?;
        Ok(Self { shared })
    }

    /// `Ok(false)` while it's opening; why it can't play.
    pub fn ready(&self) -> Result<bool, String> {
        match &self.shared.lock().info {
            Ok(info) => Ok(info.is_some()),
            Err(error) => Err(error.clone()),
        }
    }

    pub fn size(&self) -> [f32; 2] {
        match &self.shared.lock().info {
            Ok(Some(info)) => info.size.map(|side| side as f32),
            _ => [0.0; 2],
        }
    }

    pub fn duration(&self) -> f64 {
        self.shared.lock().duration()
    }

    pub fn position(&self) -> f64 {
        let mut state = self.shared.lock();
        state.tick();
        let duration = state.duration();
        let now = state.clock.now().max(0.0);
        if duration > 0.0 {
            now.min(duration)
        } else {
            now
        }
    }

    pub fn playing(&self) -> bool {
        let mut state = self.shared.lock();
        state.tick();
        state.clock.playing
    }

    pub fn play(&self) {
        self.set_playing(true);
    }

    pub fn pause(&self) {
        self.set_playing(false);
    }

    fn set_playing(&self, playing: bool) {
        let mut state = self.shared.lock();
        state.clock.playing = playing;
        state.sync();
        self.shared.wake.notify_all();
    }

    /// Go to `seconds` exactly (the frame shown follows).
    pub fn seek(&self, seconds: f64) {
        let mut state = self.shared.lock();
        let duration = state.duration();
        let at = if duration > 0.0 {
            seconds.clamp(0.0, duration)
        } else {
            seconds.max(0.0)
        };
        state.clock.seeking = true;
        state.sync();
        state.clock.base = at;
        state.seek = Some(at);
        state.generation += 1;
        state.frames.clear();
        state.shown = false;
        lock(&state.sound.samples).clear();
        self.shared.wake.notify_all();
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        let volume = if muted { 0.0 } else { volume.clamp(0.0, 1.0) };
        let state = self.shared.lock();
        state
            .sound
            .volume
            .store(volume.to_bits(), Ordering::Relaxed);
    }

    /// The frame to show now, if it's new: RGBA pixels and their size.
    pub fn frame(&self) -> Option<(Vec<u8>, [u32; 2])> {
        let mut state = self.shared.lock();
        state.tick();
        let now = state.clock.now();
        // After a seek, the first frame shows straight away.
        let mut latest = if state.shown {
            None
        } else {
            state.frames.pop_front()
        };
        while state.frames.front().is_some_and(|frame| frame.time <= now) {
            latest = state.frames.pop_front();
        }
        let frame = latest?;
        state.shown = true;
        self.shared.wake.notify_all();
        Some((frame.pixels, frame.size))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.wake.notify_all();
    }
}

/// The path as Media Foundation takes it: NUL-terminated, and without the
/// `\\?\` prefix (of canonical paths), which it reads as a network path.
fn wide(path: &Path) -> Vec<u16> {
    let path = path.to_string_lossy();
    let path = match path.strip_prefix(r"\\?\") {
        Some(unc) if unc.starts_with("UNC\\") => format!(r"\\{}", &unc[4..]),
        Some(local) => local.to_owned(),
        None => path.into_owned(),
    };
    std::ffi::OsStr::new(&path)
        .encode_wide()
        .chain([0])
        .collect()
}

fn default<T: Default>() -> T {
    T::default()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn message(error: windows::core::Error) -> String {
    let message = error.message();
    if message.is_empty() {
        format!("Media Foundation error {:#010x}", error.code().0)
    } else {
        message
    }
}

/// The worker: open the file, then decode ahead of the clock until dropped.
fn work(path: &[u16], shared: &Shared) {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
        .map_err(message)
        .and_then(|()| {
            let result = Reader::open(path).and_then(|reader| decode(reader, shared));
            unsafe { MFShutdown() }.ok();
            result
        });
    if let Err(error) = result {
        shared.lock().info = Err(error);
    }
    if com {
        unsafe { CoUninitialize() };
    }
}

/// An open file, and the formats it's decoded to.
struct Reader {
    reader: IMFSourceReader,
    video: Option<Picture>,
    audio: Option<Audio>,
    duration: f64,
}

/// How decoded frames are laid out: the whole buffer's size, and the part
/// to show.
#[derive(Clone, Copy)]
struct Picture {
    size: [u32; 2],
    stride: i32,
    visible: [u32; 4],
}

#[derive(Clone, Copy)]
struct Audio {
    channels: u16,
    rate: u32,
    float: bool,
}

impl Reader {
    fn open(path: &[u16]) -> Result<Self, String> {
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1).map_err(message)?;
            let attributes = attributes.ok_or("Media Foundation is missing")?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(message)?;
            let reader =
                MFCreateSourceReaderFromURL(PCWSTR(path.as_ptr()), &attributes).map_err(message)?;
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(message)?;
            let video = select(&reader, VIDEO, &MFMediaType_Video, &MFVideoFormat_RGB32)
                .and_then(|kind| picture(&kind))
                .ok();
            keep_frame_rate(&reader);
            let audio = select(&reader, AUDIO, &MFMediaType_Audio, &MFAudioFormat_Float)
                .or_else(|_| select(&reader, AUDIO, &MFMediaType_Audio, &MFAudioFormat_PCM))
                .and_then(|kind| audio(&kind))
                .ok();
            if video.is_none() && audio.is_none() {
                return Err("It has no picture or sound that Windows can decode".into());
            }
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|duration| u64::try_from(&duration).ok())
                .map_or(0.0, |duration| duration as f64 / UNIT);
            Ok(Self {
                reader,
                video,
                audio,
                duration,
            })
        }
    }

    fn seek(&self, seconds: f64) -> Result<(), String> {
        let at = PROPVARIANT::from((seconds * UNIT) as i64);
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &at) }.map_err(message)
    }

    /// The next sample of `stream`: its flags, time, and the sample (if any).
    fn read(&self, stream: u32) -> Result<(u32, f64, Option<IMFSample>), String> {
        let (mut flags, mut time, mut sample) = (0, 0, None);
        unsafe {
            self.reader.ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )
        }
        .map_err(message)?;
        Ok((flags, time as f64 / UNIT, sample))
    }
}

/// Pick `stream` and ask for it decoded to `subtype`.
unsafe fn select(
    reader: &IMFSourceReader,
    stream: u32,
    major: &GUID,
    subtype: &GUID,
) -> windows::core::Result<IMFMediaType> {
    unsafe {
        reader.SetStreamSelection(stream, true)?;
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        if let Err(error) = reader.SetCurrentMediaType(stream, None, &kind) {
            reader.SetStreamSelection(stream, false).ok();
            return Err(error);
        }
        reader.GetCurrentMediaType(stream)
    }
}

/// Every frame, as decoded: the video processor would otherwise convert
/// to the rate the file claims (half, for some MKVs).
unsafe fn keep_frame_rate(reader: &IMFSourceReader) {
    let Ok(reader) = windows::core::Interface::cast::<IMFSourceReaderEx>(reader) else {
        return;
    };
    for index in 0.. {
        let mut transform = None;
        if unsafe { reader.GetTransformForStream(VIDEO, index, None, &mut transform) }.is_err() {
            break;
        }
        if let Some(attributes) =
            transform.and_then(|transform| unsafe { transform.GetAttributes() }.ok())
        {
            unsafe { attributes.SetUINT32(&MF_XVP_DISABLE_FRC, 1) }.ok();
        }
    }
}

unsafe fn picture(kind: &IMFMediaType) -> windows::core::Result<Picture> {
    unsafe {
        let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let size = [(size >> 32) as u32, size as u32];
        let stride = kind
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map_or(size[0] as i32 * 4, |stride| stride as i32);
        // Decoders round the size up (1080 to 1088): the aperture is what shows.
        let mut area = MFVideoArea::default();
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        let visible = match kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) {
            Ok(()) if area.Area.cx > 0 && area.Area.cy > 0 => {
                let x = (area.OffsetX.value.max(0) as u32).min(size[0]);
                let y = (area.OffsetY.value.max(0) as u32).min(size[1]);
                let width = (area.Area.cx as u32).min(size[0] - x);
                let height = (area.Area.cy as u32).min(size[1] - y);
                [x, y, width, height]
            }
            _ => [0, 0, size[0], size[1]],
        };
        Ok(Picture {
            size,
            stride,
            visible,
        })
    }
}

unsafe fn audio(kind: &IMFMediaType) -> windows::core::Result<Audio> {
    unsafe {
        let float = kind.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_Float;
        let bits = kind.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
        if bits != if float { 32 } else { 16 } {
            return Err(windows::core::Error::empty());
        }
        Ok(Audio {
            channels: kind.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as u16,
            rate: kind.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
            float,
        })
    }
}

/// How far one stream has been read.
#[derive(Default)]
struct Track {
    present: bool,
    /// Read to its end.
    done: bool,
    /// Read up to here, in seconds.
    time: f64,
    /// Reached the seek's target.
    ready: bool,
}

impl Track {
    fn start(&mut self) {
        self.done = !self.present;
        self.ready = !self.present;
        self.time = 0.0;
    }
}

/// Read ahead of the clock: whichever stream is behind, while it's less
/// than `LEAD` ahead (and frames don't pile up).
fn decode(mut reader: Reader, shared: &Shared) -> Result<(), String> {
    // The speakers, kept open while it plays (or none: it plays silently).
    let speakers = reader.audio.and_then(|audio| {
        let sound = shared.lock().sound.clone();
        speakers(audio, sound)
    });
    if speakers.is_none() && reader.audio.take().is_some() {
        unsafe { reader.reader.SetStreamSelection(AUDIO, false) }.ok();
    }
    let mut video = Track {
        present: reader.video.is_some(),
        ..default()
    };
    let mut audio = Track {
        present: reader.audio.is_some(),
        ..default()
    };
    video.start();
    audio.start();
    let mut target = 0.0;
    // While seeking, the frame before the target.
    let mut earlier: Option<IMFSample> = None;
    {
        let mut state = shared.lock();
        let size = reader
            .video
            .map_or([0; 2], |picture| [picture.visible[2], picture.visible[3]]);
        state.info = Ok(Some(Info {
            size,
            duration: reader.duration,
        }));
    }
    loop {
        let (stream, generation) = {
            let mut state = shared.lock();
            loop {
                if state.quit {
                    return Ok(());
                }
                if let Some(at) = state.seek.take() {
                    reader.seek(at)?;
                    target = at;
                    earlier = None;
                    video.start();
                    audio.start();
                    continue;
                }
                let now = if state.clock.seeking {
                    target
                } else {
                    state.clock.now()
                };
                // Frames passed over (nothing's showing them): drop them.
                while state.frames.len() > 1 && state.frames[1].time <= now {
                    state.frames.pop_front();
                }
                if state.clock.seeking && video.ready && audio.ready {
                    state.clock.seeking = false;
                    state.sync();
                }
                if video.done && audio.done && state.duration() <= 0.0 {
                    let end = video.time.max(audio.time);
                    if let Ok(Some(info)) = &mut state.info {
                        info.duration = end;
                    }
                }
                let ahead = state.frames.iter().filter(|frame| frame.time > now).count();
                let wants_video =
                    !video.done && ahead < QUEUED && (!video.ready || video.time < now + LEAD);
                let wants_audio = !audio.done && (!audio.ready || audio.time < now + LEAD);
                let stream = match (wants_video, wants_audio) {
                    (true, true) if audio.time < video.time => Some(AUDIO),
                    (true, _) => Some(VIDEO),
                    (false, true) => Some(AUDIO),
                    (false, false) => None,
                };
                if let Some(stream) = stream {
                    break (stream, state.generation);
                }
                state = shared
                    .wake
                    .wait_timeout(state, Duration::from_millis(10))
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0;
            }
        };
        let (flags, time, sample) = reader.read(stream)?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err("It can't be decoded".into());
        }
        // Converted before locking, so the main thread never waits on it.
        let mut frames = Vec::new();
        let mut sound = Vec::new();
        if stream == VIDEO {
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                let kind = unsafe { reader.reader.GetCurrentMediaType(VIDEO) };
                reader.video = kind.and_then(|kind| unsafe { picture(&kind) }).ok();
            }
            if let (Some(sample), Some(picture)) = (sample, reader.video) {
                video.time = time;
                if !video.ready && time <= target + 1e-4 {
                    // Decoding on from a keyframe: the last one before the
                    // target is what shows there.
                    earlier = Some(sample);
                } else {
                    if let Some(earlier) = earlier.take() {
                        frames.push(frame(&earlier, picture, target)?);
                    }
                    frames.push(frame(&sample, picture, time)?);
                    video.ready = true;
                }
            }
        } else if let (Some(sample), Some(format)) = (sample, reader.audio) {
            sound = unsafe { samples(&sample, format) }.map_err(message)?;
            let channels = format.channels.max(1) as usize;
            let end = time + (sound.len() / channels) as f64 / format.rate as f64;
            audio.time = end;
            if audio.ready || end > target {
                if !audio.ready && time < target {
                    let skip = ((target - time) * format.rate as f64) as usize * channels;
                    sound.drain(..skip.min(sound.len()));
                }
                audio.ready = true;
            } else {
                sound.clear();
            }
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            let track = if stream == VIDEO {
                &mut video
            } else {
                &mut audio
            };
            track.done = true;
            track.ready = true;
            if stream == VIDEO
                && let (Some(earlier), Some(picture)) = (earlier.take(), reader.video)
            {
                frames.push(frame(&earlier, picture, target)?);
            }
        }
        let mut state = shared.lock();
        // A seek came while reading: this is from before it (and the seek
        // starts the tracks over).
        if state.generation != generation || state.seek.is_some() {
            continue;
        }
        state.frames.extend(frames);
        lock(&state.sound.samples).extend(sound);
    }
}

/// A frame to show at `time`.
fn frame(sample: &IMFSample, picture: Picture, time: f64) -> Result<Frame, String> {
    let pixels = unsafe { pixels(sample, picture) }.map_err(message)?;
    let size = [picture.visible[2], picture.visible[3]];
    Ok(Frame { time, pixels, size })
}

/// A frame's pixels, as RGBA (Media Foundation's RGB32 is BGRX).
unsafe fn pixels(sample: &IMFSample, picture: Picture) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let [x, y, width, height] = picture.visible;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        let mut copy = |first: *const u8, pitch: isize| {
            for row in y..y + height {
                let start = first.offset(row as isize * pitch + x as isize * 4);
                let row = std::slice::from_raw_parts(start, width as usize * 4);
                for bgrx in row.as_chunks::<4>().0 {
                    pixels.extend_from_slice(&[bgrx[2], bgrx[1], bgrx[0], 255]);
                }
            }
        };
        if let Ok(buffer) = windows::core::Interface::cast::<IMF2DBuffer>(&buffer) {
            let (mut first, mut pitch) = (std::ptr::null_mut(), 0);
            buffer.Lock2D(&mut first, &mut pitch)?;
            copy(first, pitch as isize);
            buffer.Unlock2D()?;
        } else {
            let (mut start, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut start, None, Some(&mut length))?;
            let stride = picture.stride as isize;
            let needed = stride.unsigned_abs() * picture.size[1] as usize;
            if (length as usize) >= needed {
                // A negative stride: bottom-up rows.
                let first = if stride < 0 {
                    start.offset(-stride * (picture.size[1] as isize - 1))
                } else {
                    start
                };
                copy(first, stride);
            }
            buffer.Unlock()?;
        }
        Ok(pixels)
    }
}

/// A sound sample's samples, as `f32`.
unsafe fn samples(sample: &IMFSample, format: Audio) -> windows::core::Result<Vec<f32>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut start, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut start, None, Some(&mut length))?;
        let bytes = std::slice::from_raw_parts(start, length as usize);
        let samples = if format.float {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect()
        } else {
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|bytes| i16::from_le_bytes(*bytes) as f32 / 32768.0)
                .collect()
        };
        buffer.Unlock()?;
        Ok(samples)
    }
}

/// Open the speakers and play `sound` through them.
fn speakers(format: Audio, sound: Arc<Sound>) -> Option<rodio::OutputStream> {
    let mut stream = rodio::OutputStreamBuilder::open_default_stream().ok()?;
    stream.log_on_drop(false);
    stream.mixer().add(Feed {
        sound,
        channels: format.channels.max(1),
        rate: format.rate.max(1),
        chunk: Vec::new(),
        at: 0,
        volume: 1.0,
    });
    Some(stream)
}

/// The speakers' source: the decoded sound while playing, else silence.
struct Feed {
    sound: Arc<Sound>,
    channels: u16,
    rate: u32,
    /// Taken from `sound` a bit at a time (to lock it less).
    chunk: Vec<f32>,
    at: usize,
    volume: f32,
}

impl Feed {
    fn refill(&mut self) {
        let span = 256 * self.channels as usize;
        self.chunk.clear();
        self.at = 0;
        self.volume = f32::from_bits(self.sound.volume.load(Ordering::Relaxed));
        if self.sound.playing.load(Ordering::Relaxed) {
            let mut samples = lock(&self.sound.samples);
            let take = span.min(samples.len());
            self.chunk.extend(samples.drain(..take));
        }
        if self.chunk.is_empty() {
            self.chunk.resize(span, 0.0);
        }
    }
}

impl Iterator for Feed {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.at == self.chunk.len() {
            self.refill();
        }
        self.at += 1;
        Some(self.chunk[self.at - 1] * self.volume)
    }
}

impl rodio::Source for Feed {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
#[path = "player_windows_tests.rs"]
mod tests;
