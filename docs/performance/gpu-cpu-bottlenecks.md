# GPU/CPU bottlenecks in an IDE, and how to measure them on Windows

bEd stack: Bevy 0.20.1 (wgpu, DX12 or Vulkan on Windows), bevy_egui 0.43.1,
egui/epaint 0.36.2. An IDE frame is usually **CPU-bound** (UI build, layout,
shaping, tessellation, buffer upload) with a GPU that idles at a few percent;
the GPU side matters mostly for power, high-DPI fill, and latency through the
swapchain/compositor.

## 1. Bottlenecks

### 1.1 Draw calls and state changes
- bevy_egui issues one `draw_indexed` per clipped primitive run sharing a
  texture and scissor (`bevy_egui-0.43.1/src/render/render_pass.rs`), plus one
  per paint callback. Hundreds of small clip rects (tree rows, tabs, tooltips)
  become hundreds of draws. Usually fine on DX12 (<0.5 ms) but each paint
  callback breaks batching.
- Bevy's own render graph (cameras, post effects, bEd visual effects) adds
  passes even when the UI is all that's visible. Every extra full-screen pass
  is full-resolution fill at 4K.

### 1.2 Overdraw / fill rate
- Stacked translucent panels, blurs, shadows and full-window backgrounds each
  touch every pixel. At 3840×2160 one full-screen RGBA8 pass ≈ 33 MB of
  writes; at 144 Hz several such passes are visible on integrated GPUs and in
  battery drain. Prefer opaque panels, scissor/clip effects to their rect, and
  skip effects passes when idle.

### 1.3 Vertex count from tessellated text
- epaint emits 4 vertices (20 B each) + 6 u32 indices per glyph ≈ 104 B, plus
  feathered AA fringe vertices for every rounded rect/line. A full 4K code view
  (≈ 250 cols × 90 rows ≈ 22k glyphs) is ≈ 2.3 MB of vertex/index data
  re-tessellated on the CPU and re-uploaded via `write_buffer` **every painted
  frame** (`bevy_egui render/systems.rs`). Instanced glyphs (≈ 24 B) cut this
  4–5× and remove the tessellation CPU time. See `text-rendering.md`.

### 1.4 Texture uploads / atlas re-uploads
- epaint's single font atlas is up to 16384 px wide; each height growth marks
  it fully dirty → full upload; reaching 80 % fill (or any `TextOptions`/DPI
  change) rebuilds fonts, re-rasterizes all glyphs and re-uploads. These show
  as one-off 10–100 ms hitches (e.g. first time opening a CJK file, moving the
  window to a monitor with a different scale).
- Images/icons uploaded as separate egui textures each frame they change;
  watch for icons re-uploaded per frame (a classic bug: recreating a
  `TextureHandle` instead of reusing it).

### 1.5 CPU layout and shaping
- egui rebuilds the whole UI every pass; cost scales with widgets *visited*,
  not visible. Collapsed or scrolled-away content that still runs layout code
  is a frequent hidden cost (use `ScrollArea::show_rows`/`show_viewport` for
  long lists).
- Galley cache hashes the full `LayoutJob` each frame and keeps entries for one
  frame only; harfrust shaping + vello_cpu rasterization on misses.
- Syntax highlighting, diagnostics, soft-wrap and inlay layout computed in the
  frame instead of a background task.

### 1.6 Allocation churn
- Per-frame `Vec`/`String` building for layout jobs, `format!` in labels,
  cloning `LayoutJob`s (bEd's `editor/layout.rs:417` clones a galley's job),
  `Arc<Galley>` creation, and Bevy ECS command buffers. Symptoms: high time in
  `HeapAlloc`/`RtlpAllocateHeap` and `memcpy` in a sampling profile. Fixes:
  reuse buffers across frames (`Local<Vec<_>>`), intern strings, consider
  `mimalloc` as global allocator (measure first).

### 1.7 Present / vsync latency and swapchain frame latency
- Bevy defaults to `PresentMode::AutoVsync` (FIFO). wgpu's
  `desired_maximum_frame_latency` (default 2) maps on DX12 to
  `IDXGISwapChain2::SetMaximumFrameLatency` — max refreshes between
  `get_current_texture` and present
  ([wgpu SurfaceConfiguration](https://docs.slint.dev/latest/docs/rust/slint/wgpu_29/wgpu/wgt/struct.SurfaceConfiguration);
  Bevy exposes it per window, [bevy_render window](https://docs.rs/crate/bevy_render/0.18.1/source/src/view/window/mod.rs)).
  With FIFO and latency 2–3, input-to-photon is 2–3 refreshes + the frame's
  own time. Microsoft: waitable swapchains with latency 1 avoid queueing
  ([DXGI 1.3 latency](https://learn.microsoft.com/it-it/previous-versions/windows/apps/dn448914(v=win.10))),
  though practice sometimes shows 2 frames
  ([gamedev.net](https://www.gamedev.net/topic/688536-how-to-get-only-1-frame-of-latency-with-capped-framerate-and-vsync/)).
  wgpu has a DX12 frame-latency-waitable-object option
  (`Dx12UseFrameLatencyWaitableObject`, env `WGPU_DX12_USE_FRAME_LATENCY_WAITABLE_OBJECT`)
  ([docs](https://docs.slint.dev/latest/docs/rust/slint/wgpu_29/wgpu/enum.Dx12UseFrameLatencyWaitableObject)).
- For an editor: set `desired_maximum_frame_latency = 1`, keep FIFO (or
  Mailbox where available) to avoid tearing, and **sample input as late as
  possible** before building the UI.
- Bevy pipelined rendering (`PipelinedRenderingPlugin`) overlaps frame N's
  render with frame N+1's main world — throughput win, but adds one frame of
  latency. For a reactive IDE consider disabling it and measuring.

### 1.8 Compositor (DWM)
- Windowed apps go through DWM composition. With the **flip model**
  (`DXGI_SWAP_EFFECT_FLIP_DISCARD`, what wgpu DX12 uses) DWM can promote the
  window to **Independent Flip** or a hardware **MPO overlay** when it is the
  topmost, unoccluded, non-transparent surface — saving a composition copy and
  ~1 frame. Transparency (`CompositeAlphaMode` other than opaque, acrylic/mica
  backdrops), overlapping windows, or certain scaling modes force composition
  ([NVIDIA swap chain advice](https://developer.nvidia.com/blog/advanced-api-performance-swap-chains),
  [Intel flip model sample](https://intel.com/content/www/us/en/developer/articles/code-sample/sample-application-for-direct3d-12-flip-model-swap-chains.html)).
  bEd's vendored bevy_render patch falls back from unsupported composite alpha
  modes to `Auto` — check which mode is actually in effect; a non-opaque
  swapchain disables independent flip.
- PresentMon reports the present mode per frame ("Hardware: Independent
  Flip", "Composed: Flip", "Hardware Composed: Independent Flip").

### 1.9 Integrated vs discrete GPU
- On hybrid laptops Windows picks the GPU per app (Settings › Display ›
  Graphics). wgpu's `PowerPreference::HighPerformance` asks for the dGPU, but
  on Optimus/hybrid systems the dGPU's frames are copied to the iGPU-driven
  display → extra copy, latency and power. For an IDE, **LowPower (iGPU) is
  usually the better default**; make it configurable. Integrated GPUs are
  fill-rate/bandwidth limited (shared memory), so overdraw and full-screen
  effects hurt there first.

### 1.10 High-DPI scaling
- Pixels scale with the square of the scale factor: 200 % = 4× fill and 4×
  glyph atlas area per glyph; atlas fills faster and epaint resets sooner.
  Per-monitor DPI changes rebuild epaint fonts (§1.4).
- Window resize: swapchain recreation every resize step; wgpu/DX12 resize is
  cheap but re-layout of the whole UI per step is not — throttle expensive
  relayouts (soft wrap) during live resize.

### 1.11 Idle power
- Any continuous redraw (spinner, caret blink at 60 fps, a stuck animation,
  `request_repaint()` in a loop) keeps CPU and GPU out of deep idle states.
  Caret blink should wake exactly twice per second. Reactive mode with a
  correct "next wake" (bEd's `bedtime-ui/src/latency.rs` does this) is the
  goal; verify with PresentMon (presents/s at idle should be ~0) and Task
  Manager's "Power usage".
- Background tasks polling (LSP, file watchers, git status) on timers also
  wake the CPU — batch timers.

## 2. Input-to-photon latency

- **Typometer** ([pavelfatin/typometer](https://github.com/pavelfatin/typometer),
  background: [Typing with pleasure](https://www.gwern.net/docs/www/pavelfatin.com/685fb796a1193f8ab42877e1925c28abc1255bee.html)):
  synthesizes key presses and screen-captures to time the glyph appearing.
  Measures up to "frame composed", not the display; needs matched window size
  and caret style. Good for A/B within bEd and vs Zed/VS Code.
- **Hardware light sensor**: photodiode/Arduino taped to the screen
  ([Tristan Hume's latency tester](https://thume.ca/2020/05/20/making-a-latency-tester/)),
  or NVIDIA LDAT / Reflex Latency Analyzer monitors — the only way to include
  display scan-out.
- **High-speed camera** (240–960 fps phone) filming key + screen: cheap and
  end-to-end, ±1–4 ms resolution.
- **GNOME's 2026 approach** to automated keyboard-latency testing
  ([chergert](https://blogs.gnome.org/chergert/2026/06/13/testing-keyboard-input-latency/)).
- **Software-side**: timestamp the winit `KeyboardInput` event, the egui pass
  that consumed it, `queue.submit`, and present (PresentMon gives
  "MsUntilDisplayed"/"DisplayLatency" from present to scan-out). Zed has a
  frame-time measurement mode ([Zed dev docs](https://zed.dev/docs/development.html)).
- Measurements to watch: Zed's work found blocking presents and display
  down-clocking (ProMotion) cost more than render time
  ([Zed 120fps](https://zed.dev/blog/120fps)); typometer comparisons showed Zed
  not clearly ahead of Sublime
  ([forum](https://forum.sublimetext.com/t/zed-is-faster-than-sublime-text4/67482?page=2)).

## 3. Tools on Windows for a Bevy/wgpu app

| Question | Tool | How |
| --- | --- | --- |
| Where does CPU frame time go (systems, egui layout, tessellation)? | **Tracy** | Build with Bevy feature `trace_tracy` (and `trace_tracy_memory` for allocations); bevy_egui/epaint emit `profiling` scopes — enable the `profiling/profile-with-tracy` feature to see `Fonts::layout`, tessellation spans. Connect Tracy GUI of the matching protocol version. Add `info_span!` around bEd's editor layout, terminal row rebuild, highlight. |
| Hot functions, allocator churn, lock contention without instrumentation | **Superluminal** | Sampling + context switches; reads PDBs; shows `HeapAlloc`, `memcpy`, waits on GPU fences. Has a Rust instrumentation crate (`superluminal-perf`). |
| System-wide: DWM, GPU queues, context switches, present timing, power | **ETW + WPA** (Windows Performance Recorder/Analyzer), **GPUView** | `wpr -start GeneralProfile -start CPU -start GPU` … `wpr -stop trace.etl`; WPA "GPU Utilization", "DxgKrnl present", "CPU Usage (Precise)". GPUView shows the CPU→GPU queue depth and flip queue — the direct way to see swapchain frame latency. |
| Present mode, frame pacing, display latency, presents/s at idle | **PresentMon** (CLI or PresentMon 2 overlay) | `PresentMon -process_name bed.exe` → `PresentMode`, `MsBetweenPresents`, `MsUntilDisplayed`, `MsGPUActive`. |
| GPU frame capture: draw calls, overdraw, buffers, texture uploads | **RenderDoc** | Vulkan or DX12 backend (`WGPU_BACKEND=vulkan`/`dx12`). Event browser shows each egui `draw_indexed`; Texture viewer shows the font atlas; overlay "Quad Overdraw" visualizes overdraw. |
| GPU timing and DX12 specifics, upload copies, barriers | **PIX on Windows** | DX12 backend; GPU captures + Timing captures (CPU and GPU timelines with present). Use `WGPU_BACKEND=dx12`. |
| NVIDIA GPU hardware counters, throughput limiters | **Nsight Graphics / Nsight Systems** | Nsight Systems shows CPU/GPU/OS timeline incl. WDDM queues; Nsight Graphics GPU Trace for per-pass limiters. AMD equivalent: Radeon GPU Profiler; Intel: GPA. |
| wgpu-level | wgpu timestamp queries (`Features::TIMESTAMP_QUERY`), Bevy `RenderDiagnosticsPlugin` | Per-pass GPU time in Bevy diagnostics; cheap to leave on in dev builds. |
| Allocation counts | Tracy memory, `dhat` crate (heap profiler), Superluminal | Count allocs per frame; target ~0 in steady state. |

### Suggested in-app counters (cheap, always-on in dev)
- egui: `ctx.fonts(|f| f.font_atlas_fill_ratio())`, galleys in cache
  (`num_galleys_in_cache`), galley cache misses per frame (needs a vendored
  epaint counter), tessellated vertices/indices per frame (sum of `Mesh`
  sizes from `ctx.tessellate`), number of clipped primitives/draws.
- Upload bytes per frame: vertex+index buffer size in bevy_egui, texture
  delta bytes (`TexturesDelta`).
- Frame: time from input event to submit; passes per second at idle.
- bEd's `bedtime-frame-rate` crate already reports update mode; extend it with
  the above.

## 4. Priorities for bEd

1. Prove idle is idle (PresentMon presents/s ≈ 0, no continuous mode).
2. Set swapchain `desired_maximum_frame_latency = 1`, opaque composite alpha,
   check Independent Flip in PresentMon, measure with typometer before/after;
   try without pipelined rendering.
3. Tracy-profile a 4K frame with a full editor + terminal: expect egui layout,
   galley hashing, tessellation and vertex upload at the top — the case for
   the text work in `text-rendering.md`.
4. Watch for atlas resets/regrowth hitches (fill ratio counter, RenderDoc atlas
   size) and allocation churn (Superluminal).
5. Prefer iGPU by default on hybrid laptops; keep effects passes off when idle.
