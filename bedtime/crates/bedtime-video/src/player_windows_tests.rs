//! Plays a video made here with a sink writer: two seconds at 30 fps, red
//! for the first second and blue for the next, with a tone.
use super::*;
use std::thread::sleep;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FRAMES: i64 = 60;
const FRAME: i64 = 333_333;
const RATE: u32 = 44_100;

#[test]
fn plays_a_video() {
    let path = std::env::temp_dir().join(format!("bedtime-video-{}.mp4", std::process::id()));
    make_video(&path).expect("making the test video");
    let result = std::panic::catch_unwind(|| check(&path));
    std::fs::remove_file(&path).ok();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn check(path: &Path) {
    // Its streams decode: a frame, and some sound.
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    with_media_foundation(|| {
        let reader = Reader::open(&wide).unwrap();
        assert!(reader.video.is_some(), "no picture");
        let audio = reader.audio.expect("no sound");
        assert!(audio.channels >= 1 && audio.rate > 0);
        let loud = (0..20).any(|_| {
            let (_, _, sample) = reader.read(AUDIO).unwrap();
            let samples = unsafe { samples(&sample.expect("no sound sample"), audio) }.unwrap();
            samples.iter().any(|sample| sample.abs() > 0.1)
        });
        assert!(loud, "silent");
    });

    // As the app opens it: canonical, with the `\\?\` prefix.
    let player = Player::open(&path.canonicalize().unwrap()).unwrap();
    wait("ready", || player.ready().unwrap());
    assert_eq!(player.size(), [WIDTH as f32, HEIGHT as f32]);
    let duration = player.duration();
    assert!((duration - 2.0).abs() < 0.1, "duration {duration}");

    // Paused at the start: the first frame shows, red.
    let (pixels, size) = wait_for("first frame", || player.frame());
    assert_eq!(size, [WIDTH, HEIGHT]);
    assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
    assert_color(&pixels, "red", |[r, g, b]| r > 180 && g < 70 && b < 70);
    assert!(!player.playing());
    assert_eq!(player.position(), 0.0);

    // Playing: the clock moves and frames keep coming.
    player.play();
    assert!(player.playing());
    let mut frames = 0;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        frames += player.frame().is_some() as u32;
        sleep(Duration::from_millis(5));
    }
    let position = player.position();
    assert!((0.3..0.8).contains(&position), "position {position}");
    assert!(frames >= 8, "{frames} frames in half a second");

    // Seeking while paused: exactly there, showing blue.
    player.pause();
    player.seek(1.5);
    assert!((player.position() - 1.5).abs() < 1e-9);
    let (pixels, _) = wait_for("frame after seeking", || player.frame());
    assert_color(&pixels, "blue", |[r, g, b]| b > 180 && r < 70 && g < 70);
    sleep(Duration::from_millis(100));
    assert!((player.position() - 1.5).abs() < 1e-9, "moved while paused");

    // Back again, into the red; and either side of the change, exactly.
    player.seek(0.25);
    let (pixels, _) = wait_for("frame after seeking back", || player.frame());
    assert_color(&pixels, "red", |[r, g, b]| r > 180 && g < 70 && b < 70);
    player.seek(0.99);
    let (pixels, _) = wait_for("the last red frame", || player.frame());
    assert_color(&pixels, "red", |[r, g, b]| r > 180 && g < 70 && b < 70);
    player.seek(1.0);
    let (pixels, _) = wait_for("the first blue frame", || player.frame());
    assert_color(&pixels, "blue", |[r, g, b]| b > 180 && r < 70 && g < 70);

    // Playing to the end stops there.
    player.seek(1.8);
    player.set_volume(0.5, true);
    player.play();
    wait("the end", || !player.playing());
    assert!((player.position() - duration).abs() < 1e-6);
}

fn assert_color(pixels: &[u8], name: &str, test: impl Fn([u8; 3]) -> bool) {
    let middle = ((HEIGHT / 2 * WIDTH + WIDTH / 2) * 4) as usize;
    let rgb = [pixels[middle], pixels[middle + 1], pixels[middle + 2]];
    assert!(test(rgb), "expected {name}, got {rgb:?}");
    assert_eq!(pixels[middle + 3], 255);
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    wait_for(what, || done().then_some(()));
}

fn wait_for<T>(what: &str, mut get: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = get() {
            return value;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "waited for {what}"
        );
        sleep(Duration::from_millis(5));
    }
}

fn with_media_foundation<T>(run: impl FnOnce() -> T) -> T {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok();
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).unwrap();
        let value = run();
        MFShutdown().ok();
        value
    }
}

/// Encode the test video: H.264 and AAC, in an MP4.
fn make_video(path: &Path) -> windows::core::Result<()> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    with_media_foundation(|| unsafe {
        let writer = MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, None)?;
        let video = |subtype: &GUID| -> windows::core::Result<IMFMediaType> {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            kind.SetUINT64(&MF_MT_FRAME_SIZE, (WIDTH as u64) << 32 | HEIGHT as u64)?;
            kind.SetUINT64(&MF_MT_FRAME_RATE, 30 << 32 | 1)?;
            kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            Ok(kind)
        };
        let output = video(&MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, 800_000)?;
        let picture = writer.AddStream(&output)?;
        writer.SetInputMediaType(picture, &video(&MFVideoFormat_RGB32)?, None)?;
        let audio = |subtype: &GUID| -> windows::core::Result<IMFMediaType> {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
            kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            Ok(kind)
        };
        let output = audio(&MFAudioFormat_AAC)?;
        output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
        let sound = writer.AddStream(&output)?;
        let input = audio(&MFAudioFormat_PCM)?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)?;
        writer.SetInputMediaType(sound, &input, None)?;
        writer.BeginWriting()?;
        let per_frame = RATE as usize / 30;
        for frame in 0..FRAMES {
            let bgrx: [u8; 4] = if frame < FRAMES / 2 {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            };
            let bytes = bgrx.repeat((WIDTH * HEIGHT) as usize);
            writer.WriteSample(picture, &sample(&bytes, frame * FRAME, FRAME)?)?;
            let tone: Vec<u8> = (0..per_frame)
                .flat_map(|i| {
                    let t = (frame as usize * per_frame + i) as f32 / RATE as f32;
                    let value = ((t * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16;
                    [value.to_le_bytes(), value.to_le_bytes()].concat()
                })
                .collect();
            writer.WriteSample(sound, &sample(&tone, frame * FRAME, FRAME)?)?;
        }
        writer.Finalize()
    })
}

unsafe fn sample(bytes: &[u8], time: i64, length: i64) -> windows::core::Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut start = std::ptr::null_mut();
        buffer.Lock(&mut start, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(length)?;
        Ok(sample)
    }
}
