//! Record a window's frames as Windows composites them, through
//! Windows.Graphics.Capture: what reaches the screen after bEd presents,
//! even with the window covered or off the screen (it isn't brought
//! forward, and nothing is shown).
//!
//!     wgc-probe HWND SECONDS [X0 Y0 X1 Y1]
//!
//! One line per frame on stdout: `TIME MEAN ALPHA HASH`, TIME the frame's
//! composition time in seconds since the Unix epoch (the system's precise
//! clock, as Python's `time.time()`), MEAN the frame's mean brightness
//! (0–255, all of it), ALPHA its mean alpha (a transparent window's
//! see-through), HASH a hash of the region X0..X1 × Y0..Y1 (pixels of
//! the frame; all of it without one). tools/latency.py reads them.

#[cfg(not(windows))]
fn main() {
    eprintln!("wgc-probe is for Windows");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    if let Err(error) = windows_main() {
        eprintln!("wgc-probe: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn windows_main() -> windows::core::Result<()> {
    use std::{
        hash::{Hash, Hasher},
        io::Write,
        sync::mpsc,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use windows::{
        Foundation::TypedEventHandler,
        Graphics::{
            Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem},
            DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        },
        Win32::{
            Foundation::HWND,
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                Direct3D11::{
                    D3D11_BIND_FLAG, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_FLAG,
                    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice,
                    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
                },
                Dxgi::IDXGIDevice,
            },
            System::{
                Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
                WinRT::{
                    Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                    Graphics::Capture::IGraphicsCaptureItemInterop,
                },
            },
        },
        core::{Interface, factory},
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = || windows::core::Error::new(windows::core::HRESULT(-1), "usage: wgc-probe HWND SECONDS [X0 Y0 X1 Y1]");
    let hwnd: isize = args.first().and_then(|a| a.parse().ok()).ok_or_else(usage)?;
    let seconds: f64 = args.get(1).and_then(|a| a.parse().ok()).ok_or_else(usage)?;
    let region: Option<[u32; 4]> = (args.len() >= 6).then(|| {
        let n = |i: usize| args[i].parse::<u32>().unwrap_or(0);
        [n(2), n(3), n(4), n(5)]
    });

    // QPC (the frames' clock) to the Unix clock.
    let (mut frequency, mut counter) = (0i64, 0i64);
    unsafe {
        QueryPerformanceFrequency(&mut frequency)?;
        QueryPerformanceCounter(&mut counter)?;
    }
    let unix_now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
    let offset = unix_now - counter as f64 / frequency as f64;

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let (device, context) = (device.unwrap(), context.unwrap());
    let winrt_device: IDirect3DDevice =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)? }.cast()?;
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(hwnd as *mut _))? };
    let size = item.Size()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        3,
        size,
    )?;
    let session = pool.CreateCaptureSession(&item)?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);

    let (send, receive) = mpsc::channel::<String>();
    let handler_device = device.clone();
    let handler_context = context.clone();
    pool.FrameArrived(&TypedEventHandler::new(move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
        let Some(pool) = pool.as_ref() else { return Ok(()) };
        let frame = pool.TryGetNextFrame()?;
        let time = frame.SystemRelativeTime()?.Duration as f64 / 1e7 + offset;
        let surface = frame.Surface()?;
        let texture: ID3D11Texture2D = unsafe { surface.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = D3D11_BIND_FLAG(0).0 as u32;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = D3D11_RESOURCE_MISC_FLAG(0).0 as u32;
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe {
            handler_device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            handler_context.CopyResource(&staging, &texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            handler_context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let (width, height) = (desc.Width, desc.Height);
            let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, (mapped.RowPitch * height) as usize);
            let (mut sum, mut alpha) = (0u64, 0u64);
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            let [x0, y0, x1, y1] = region.unwrap_or([0, 0, width, height]);
            for y in 0..height {
                let row = &bytes[(y * mapped.RowPitch) as usize..][..(width * 4) as usize];
                for pixel in row.chunks_exact(4) {
                    sum += (pixel[0] as u64 + pixel[1] as u64 + pixel[2] as u64) / 3;
                    alpha += pixel[3] as u64;
                }
                if (y0..y1.min(height)).contains(&y) {
                    row[(x0.min(width) * 4) as usize..(x1.min(width) * 4) as usize].hash(&mut hasher);
                }
            }
            handler_context.Unmap(&staging, 0);
            let pixels = width as f64 * height as f64;
            let (mean, alpha) = (sum as f64 / pixels, alpha as f64 / pixels);
            let _ = send.send(format!("{time:.6} {mean:.3} {alpha:.3} {:016x}", hasher.finish()));
        }
        Ok(())
    }))?;
    session.StartCapture()?;
    let stdout = std::io::stdout();
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if let Ok(line) = receive.recv_timeout(left.min(Duration::from_millis(50))) {
            let mut out = stdout.lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
    session.Close()?;
    pool.Close()?;
    Ok(())
}
