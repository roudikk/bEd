# Bevy as a desktop-app host: performance notes

Versions this covers: **bevy 0.20.1**, **bevy_egui 0.43.1**, **egui 0.36.2**
(vendored in `vendor/egui`), **bevy_framepace 0.23.0**, wgpu 30.0.2, and the
patched `vendor/bevy_render`. Most claims below come from the crate sources in
`~/.cargo/registry/src/index.crates.io-*/` or from `vendor/`, with file
references. Web sources are linked. Anything I could not confirm for these
exact versions is marked **(unverified)**.

Sibling docs: `text-rendering.md`, `gpu-cpu-bottlenecks.md` and
`ui-toolkit.md` (egui-specific).

---

## 0. What bEd already does

Read this first so the rest isn't re-done:

| Choice | Where | Effect |
|---|---|---|
| `PipelinedRenderingPlugin` disabled (`BEDTIME_PIPELINED=1` turns it back on) | `bedtime/crates/bedtime-ui/src/latency.rs` `low_latency()` | Measured typing-to-screen went from 27 ms to 16 ms median at 120 Hz |
| `SingleThreadedExecutor` on every schedule of every sub-app (`BEDTIME_EXECUTOR=multi` reverts) | `latency.rs` `LowLatencyPlugin::cleanup` | Update 4.6 ms to 4.2 ms idle, and 9.5 ms to 4.2 ms under a full-core cargo build |
| `bevy_framepace::FramepacePlugin` (Limiter::Auto) | `latency.rs` | Sleeps before input so input is sampled late |
| `wake_when_egui_asks`: rewrites `WinitSettings` `wait` to egui's `repaint_delay_for`, drops `RequestRedraw` for delayed repaints, sets `react_to_device_events: false` | `latency.rs` | Fixes bevy_egui turning every delayed repaint into an immediate one (see section 1.3) |
| `BED_REPAINT_CAUSES=1` logs `Context::repaint_causes()` | `latency.rs` | Finds out what keeps the app drawing |
| `WinitSettings::desktop_app()` when effects are off, `game()` when on | `bed/visuals/effects.rs:197-199` | Continuous mode only while animated effects run |
| Bevy features trimmed (`default-features = false`) | `bed/Cargo.toml:37` | See section 8 |
| egui patches: `Context::repaint_delay_for`, Spinner at 80 ms, and #8595 (no early wake) backported | `vendor/egui/BED_PATCHES.md` | |

---

## 1. Getting to zero CPU while idle

### 1.1 `WinitSettings` / `UpdateMode` (bevy_winit 0.20.1, `src/winit_config.rs`)

- `UpdateMode::Continuous` runs updates back to back. On Windows and macOS, when
  the window is visible, it uses `ControlFlow::Wait` plus `request_redraw`, so
  the rate is bounded by vsync (`state.rs:690-722`).
- `UpdateMode::Reactive { wait, react_to_device_events, react_to_user_events, react_to_window_events }`:
  the app updates when `wait` has elapsed, on `RequestRedraw`, on an
  `EventLoopProxy` `WakeUp`, or on the event kinds whose flag is true
  (`should_update`, `state.rs:767-790`).
  - `UpdateMode::reactive(wait)` sets **all three flags true**, so a raw
    `DeviceEvent` wakes the app. That includes mouse motion anywhere on the
    desktop, even over other apps' windows.
  - `UpdateMode::reactive_low_power(wait)` sets `react_to_device_events: false`.
- Presets:
  - `WinitSettings::desktop_app()`: focused `reactive(5 s)`, unfocused
    `reactive_low_power(60 s)`. **Note:** while focused, raw device events
    still wake it. bEd's `wake_when_egui_asks` forces the flag off.
  - `game()` (the `Default`): `Continuous` when focused, `reactive_low_power(1/60 s)` when unfocused.
  - `continuous()`, `mobile()`.
- With `wait = Duration::MAX`, `checked_add` fails and the loop uses
  `ControlFlow::Wait` with no timer (`state.rs:739-745`). That is true zero
  wake-ups. The 5 s / 60 s defaults are "safety ticks" that cost one full frame each.
- Changing `WinitSettings` inside an update forces one redraw and resets the
  timer (`state.rs:675-685`). So rewriting it every frame with a *different*
  value would itself cause frames. bEd's `wake_when_egui_asks` only writes
  when the value changes (`same()`), which is correct.
- Windows quirk: `about_to_wait` calls `redraw_requested` every loop iteration
  in Reactive mode (`state.rs:493-511`, workaround for bevy#17488/#18027).
  That costs a check only; `should_update` still gates `app.update()`.
- Docs: <https://docs.rs/bevy/0.20.1/bevy/winit/struct.WinitSettings.html>,
  <https://docs.rs/bevy/0.20.1/bevy/winit/enum.UpdateMode.html>, and the example
  <https://bevy.org/examples/window/low-power/>.

### 1.2 Waking the loop

- `RequestRedraw` is a **Message** (`MessageWriter<RequestRedraw>`). The
  runner reads it *after* `app.update()` and schedules one more frame
  (`state.rs:649-657`). Writing one each frame is "continuous mode in disguise".
- From other threads (LSP, file watcher, PTY reader, git), use
  `EventLoopProxyWrapper` (`bevy::winit::EventLoopProxyWrapper`, a Resource)
  and `send_event(WinitUserEvent::WakeUp)`. bevy_egui clones this proxy for
  its repaint callback (`bevy_egui/src/input.rs:203-235`). The alternative,
  polling a channel each frame with a short `wait`, keeps the app awake.
- Every update is a **full frame**: Main schedule, extract, prepare, queue,
  render, present. Bevy has no damage or partial-present path, so the only way
  to make idle cheap is to not update at all.

### 1.3 How bevy_egui requests repaints (0.43.1)

- `process_output_system` (`bevy_egui/src/output.rs:111-117`) writes
  `RequestRedraw` if `ctx.has_requested_repaint()` and the render output is
  non-empty. `has_requested_repaint` is true for **any** request, including
  `request_repaint_after(250 ms)`. Unpatched, a blinking caret therefore draws
  every vsync. bEd's `wake_when_egui_asks` clears those messages when the
  delay is > 0 and sets `wait` to the delay.
- The egui repaint callback (`input.rs:226-233`) only sends `WakeUp` when
  `repaint_info.delay.is_zero()`; the TODO says non-zero delays are
  unsupported. A `request_repaint_after` issued **from another thread** does
  nothing until something else wakes the loop. Off-thread code should call
  `ctx.request_repaint()` (zero delay) or the proxy directly.
- Fixed upstream in 0.43: bevy_egui#504, "Reactive update modes never go idle
  since 0.42: ModifiersChanged is sent every frame". `write_modifiers_keys_state_system`
  now only pushes `ModifiersChanged` when the modifiers differ (`input.rs:1570-1576`).
  <https://github.com/vladbat00/bevy_egui/issues?q=repaint>
- Any egui input event (pointer move over the window, key, scroll) makes egui
  request an immediate repaint. Mouse motion over the window is therefore
  always one frame per winit event, and pointer-move frames are the common
  "busy" case to optimise.
- egui 0.37 adds `Context::set_repaint_observer` (#8644), which is a cleaner hook
  than bEd's after-the-fact `repaint_delay_for` read. See
  <https://github.com/emilk/egui/blob/main/CHANGELOG.md>.

### 1.4 Idle checklist

1. `focused_mode = Reactive { wait: Duration::MAX or large, react_to_device_events: false, .. }`.
   bEd does this dynamically; keep it.
2. No system writes `RequestRedraw` unconditionally. Grep for `RequestRedraw`
   and for `request_repaint()` that is not inside an `if changed`.
3. Background threads wake the loop through the proxy or `ctx.request_repaint()`,
   not with timers.
4. Measure: Windows Task Manager or `perf stat`, plus `BED_REPAINT_CAUSES=1`.
   The target is 0 frames/s with the mouse over another app, and 0 frames/s
   with the window focused and nothing animating, apart from the caret blink
   (2 frames per 500 ms period).
5. Consider whether the caret should blink at all when unfocused (VS Code
   stops blinking after a timeout; **unverified**).

---

## 2. Render pipeline

### 2.1 Main world vs render world

- The render world is a separate `SubApp` (`RenderApp`). Each frame:
  **ExtractSchedule** copies data from the main world (main world locked) →
  **Render** schedule sets: `ExtractCommands`, `PrepareAssets`,
  `ManageViews` (`prepare_windows` acquires the swapchain image), `Prepare`,
  `Queue`, `PhaseSort`, `Render`, `Cleanup`.
- **0.19 change:** "Render Graph as Systems". The `RenderGraph` is gone, and
  passes are systems in `Core2d`/`Core3d` schedules
  (<https://bevy.org/news/bevy-0-19/>). bevy_egui 0.43 adds `egui_pass` to
  `Core2d` after `Core2dSystems::MainPass` and to `Core3d` after
  `Core3dSystems::PostProcess`, before `upscaling` (`bevy_egui/src/lib.rs:1217-1243`).
  Old docs that talk about "render graph nodes" for egui no longer apply.
- Extraction cost scales with what's extracted. For egui that's
  `EguiRenderOutput` (paint jobs, i.e. all tessellated vertices) every frame.
- `prepare_windows` / `get_current_texture` **blocks** when the swapchain
  queue is full (Fifo). The vendored doc comment (`vendor/bevy_render/src/view/window/mod.rs:239-257`)
  warns that this shows up as several prepare systems "all finishing at the
  same time". With pipelining off it blocks the main thread. That is usually
  fine for an IDE, since it is the vsync wait.

### 2.2 Pipelined rendering

- `PipelinedRenderingPlugin` (in `DefaultPlugins` when `multi_threaded`, non-wasm;
  `bevy_internal/src/default_plugins.rs`) runs the render world on its own
  thread, one frame behind the main world. Throughput goes up for heavy
  scenes. **Latency goes up by about one frame**: input sampled in frame N
  shows when frame N's render finishes, after N+1's update.
- For an IDE with light frames, disabling it is correct. bEd measured it (section 0).
- Docs: <https://docs.rs/bevy/0.20.1/bevy/render/pipelined_rendering/struct.PipelinedRenderingPlugin.html>.

### 2.3 Present modes and latency (`bevy_window/src/window.rs:1219+`)

| Mode | Behaviour | Latency | Tearing |
|---|---|---|---|
| `Fifo` (default) | Queue of about 3 frames; `get_current_texture` blocks when full | Highest if the app renders faster than refresh; for a reactive app the queue is usually empty, so about 1 vblank | No |
| `FifoRelaxed` | Like Fifo but presents late frames immediately | ≈ Fifo | Only when late |
| `Mailbox` | Single-slot queue, newest frame replaces the old one | Low; the app can render faster than refresh and wastes power doing so in Continuous mode | No |
| `Immediate` | No queue | Lowest | Yes |
| `AutoVsync` | FifoRelaxed → Fifo | | |
| `AutoNoVsync` | Immediate → Mailbox → Fifo | | |

- `Window::desired_maximum_frame_latency: Option<NonZero<u32>>` defaults to
  `None`, which means **2** (`window.rs:324-332`). It maps to
  `wgpu::SurfaceConfiguration::desired_maximum_frame_latency`
  (<https://docs.rs/wgpu/latest/wgpu/type.SurfaceConfiguration.html>).
  `Some(1)` cuts queued frames, and so latency, at some throughput cost. In
  egui#8093 a user got less perceived lag with
  `AutoNoVsync` + `desired_maximum_frame_latency: Some(1)`
  (<https://github.com/emilk/egui/issues/8093>).
- bEd sets neither (grep for `present_mode`/`frame_latency` returns nothing),
  so it runs Fifo with latency 2, plus framepace. Worth an A/B test with
  `tools/latency.swift`: (a) Fifo + latency 1, (b) Mailbox + latency 1 +
  framepace. Mailbox is supported on Vulkan and DX12 on Windows (**unverified**
  per driver; wgpu falls back). In Reactive mode Mailbox doesn't burn power,
  because frames are only produced on demand.
- **Frame pacing** (`bevy_framepace 0.23`): `framerate_limiter` runs in
  `Render` / `RenderSystems::Cleanup` and `spin_sleep`s until the next frame
  start (`bevy_framepace/src/lib.rs:247-275`), so input is sampled as late as
  possible. `spin_sleep` **spins** the last part of each sleep, which costs
  CPU only while frames are being produced, never when idle. Limiter::Auto
  uses the monitor refresh (`get_display_refresh_rate` runs in `Update` every frame).

### 2.4 Custom passes, WGSL/WESL, pipeline-cache stalls

- **0.20 change:** Bevy's shaders use **WESL** and the custom WGSL dialect is
  removed (<https://bevy.org/news/bevy-0-20/>). bevy_egui ships `render/egui.wesl`.
- Pipelines are compiled **asynchronously** by default
  (`RenderPlugin::synchronous_pipeline_compilation: false`,
  `vendor/bevy_render/src/lib.rs:160-167`). Until a pipeline is ready, draws
  that need it are skipped. The result is "pop-in" (a 3D preview or a custom
  effect appears a few frames late), not a stall. Set it to `true` only for
  screenshot tests.
- **Specialization keys**: every new key (format, MSAA, HDR, blend) is a
  new pipeline compile. bevy_egui keys on `target_format` only
  (`render/systems.rs` `EguiPipelineKey`). Avoid toggling HDR or MSAA on the
  egui camera at runtime.
- Warmup: render the first frame of every effect or material offscreen at
  startup, or accept pop-in. On DX12 the first compile is noticeably slow
  (**unverified** for wgpu 30's DXC/FXC choice). Bevy does not persist a
  driver pipeline cache to disk (**unverified** for 0.20).
- PaintCallbacks for custom GPU drawing inside egui are covered in `ui-toolkit.md`.

### 2.5 Texture uploads (important for egui)

- Modifying an `Image` asset via `Assets::get_mut` emits
  `AssetEvent::Modified`. The image is re-extracted, which **clones the
  whole pixel buffer** if `RenderAssetUsages::MAIN_WORLD` is set, and then
  re-prepared: `GpuImage::prepare_asset` reuses the texture when the size
  matches but `write_texture`s **the full data**
  (`vendor/bevy_render/src/texture/gpu_image.rs:63-125`).
- bevy_egui creates every managed texture with
  `MAIN_WORLD | RENDER_WORLD` (`bevy_egui/src/render/mod.rs:406-415`). A
  *partial* egui delta (a few new glyphs) is applied **pixel by pixel** with
  `Image::set_color_at` (with an sRGB `Color` round-trip) on the main-world
  copy (`bevy_egui/src/lib.rs:1660-1678`). That marks the asset modified,
  which leads to a full clone and a full re-upload of the font atlas. The
  atlas is 2048 px wide by default (egui's `RawInput::max_texture_side`
  default, which bevy_egui does not set). See `ui-toolkit.md` §1.10.
- `RenderAssetBytesPerFrameLimiter` exists to throttle large uploads
  (`vendor/bevy_render/src/erased_render_asset.rs:57`). It isn't useful for the atlas.
- For bEd's own textures (image previews, the 3D model viewer, terminal
  graphics), prefer `RenderAssetUsages::RENDER_WORLD` only, so the main-world
  copy is dropped, or write into a GPU texture directly with
  `RenderQueue::write_texture` on a sub-rect.

---

## 3. Text in Bevy vs text in egui

- **bevy_text 0.20** uses **parley 0.11** + **swash** (`bevy_text-0.20.1/Cargo.toml`).
  The move from cosmic-text happened in 0.19 ("Richer text",
  <https://bevy.org/news/bevy-0-19/>). Glyphs are rasterised into per-font, per-size
  `FontAtlasSet`s (`font_atlas.rs`, `font_atlas_set.rs`), which are Bevy `Image` assets.
- **bEd does not enable `bevy_text`/`bevy_ui`** (`bed/Cargo.toml:37`), so none
  of that runs. All of bEd's text is **epaint**: harfrust shaping (egui
  0.35+), skrifa + vello_cpu rasterisation (egui 0.34+, "Replace ab_glyph",
  #7694), its own atlas, and its own galley cache. Details in `ui-toolkit.md`.
- The two systems share nothing: separate font databases, atlases and
  shaping caches. Don't enable `bevy_text` "just for one label", because it
  brings parley, a second font DB, the `TextPlugin` systems and their atlas.

---

## 4. Threading

- `TaskPoolPlugin` defaults (`bevy_app-0.20.1/src/task_pool_plugin.rs:115-145`):
  **IO** 25% of cores (min 1, max 4), **AsyncCompute** 25% (min 1, max 4),
  **Compute** gets the rest. On a 16-thread machine that's 4 + 4 + 8.
  - `IoTaskPool`: file reads, network, LSP sockets.
  - `AsyncComputeTaskPool`: CPU work that spans frames (indexing, search,
    syntax highlighting of a whole file, git diff).
  - `ComputeTaskPool`: work that must finish *this* frame
    (`par_iter`, the multi-threaded executor). With bEd's single-threaded
    executor, it is mostly idle.
  - Blocking calls (sync file IO, `std::process::Command::output`) in any of
    these pools starve the pool. Spawn a dedicated `std::thread` for
    long-blocking work (PTY reads, LSP stdio).
- Completing tasks: `Task<T>` + `futures_lite::future::block_on(future::poll_once(&mut task))`
  in a system means polling every frame. That forces frames unless the
  system only runs when woken. Better: the task sends the result on a channel
  and calls the `EventLoopProxy`/`ctx.request_repaint()` to wake the loop once.
- **Executor**: `multi_threaded` feature + `MultiThreadedExecutor` (default)
  versus `SingleThreadedExecutor`. bEd chose single-threaded based on
  measurements (section 0). Consequences:
  - Exclusive systems (`&mut World`) cost nothing extra, since there is no
    parallelism to lose. Ambiguity and ordering bugs can still exist.
    `ScheduleBuildSettings::shuffle_seed` (0.20, needs the `debug` feature) finds them.
  - 0.20's `chain_weak` / `before_weak` / `after_weak` only matter for the
    multi-threaded executor (<https://bevy.org/news/bevy-0-20/>).
  - `bevy_egui::run_egui_context_pass_loop_system` is exclusive
    (`lib.rs:1871`) and runs the `EguiPrimaryContextPass` schedule *inside*
    `ctx.run_ui`. If egui requests a discard, **that whole schedule runs
    again** (up to `Options::max_passes`, default 2). Put non-UI work
    elsewhere (see `ui-toolkit.md`).
- **Run conditions** are evaluated every update: cheap, but not free. They're
  ideal for gating systems on `resource_changed::<T>`, `on_message::<M>`, or
  state. A system skipped by its run condition doesn't touch its queries.
- **Change detection**: `Changed<T>`/`Added<T>` filters, `Ref<T>::is_changed()`,
  `Res<T>::is_changed()`. Any `&mut T` / `ResMut<T>` deref marks the value
  changed even if nothing changed; use `set_if_neq` or `bypass_change_detection()`.
  0.20 adds per-column **summary ticks** (`#[component(summary_tick)]`), so
  queries can skip whole unchanged columns ("132x speedup in GPU mesh
  extraction"; <https://bevy.org/news/bevy-0-20/>). That matters only with
  many entities.
- Since 0.19, **resources are components** on singleton entities
  (<https://bevy.org/news/bevy-0-19/>), so observers and hooks work on
  resources. Change detection semantics are unchanged.
- **Schedules**: `First / PreUpdate / StateTransition / RunFixedMainLoop /
  Update / PostUpdate / Last`, then render. `FixedUpdate` runs 0..N times per
  frame depending on elapsed virtual time. **In Reactive mode a long idle
  followed by a frame can run FixedUpdate many times** (catch-up, clamped by
  `Time<Virtual>::max_delta`, 250 ms default; **unverified** default for
  0.20). Don't use FixedUpdate for UI or IDE logic.

## 5. ECS: modelling UI and IDE state

- **Resources vs entities**: a single editor/workbench state is a Resource
  (or a few). Per-document or per-panel data can be entities if you want
  queries and observers, but egui UI state lives in egui `Memory`, not the ECS.
  Don't mirror every widget into entities.
- **Archetype moves**: `insert`/`remove` of a component moves the entity's
  whole row to another table. That is fine occasionally, but bad as a
  per-frame toggle ("Dirty" marker added and removed each frame). Prefer a
  `bool` field, a `SparseSet` storage component
  (`#[component(storage = "SparseSet")]`), or change detection.
- **Commands** are deferred: they're queued and applied at the next sync
  point (`ApplyDeferred`). Each command is a boxed closure write into a queue.
  Hundreds per frame are fine; per-glyph or per-line commands are not.
- **Messages** (`MessageWriter`/`MessageReader`, formerly `Events`) are
  double-buffered and swapped every frame by `message_update_system`. They're
  cheap, but a message type with no readers still costs a write.
  **Observers** (`commands.trigger`, `world.trigger`, entity `.observe()`)
  run synchronously when triggered. They suit rare, structural events (file
  opened, panel closed) and are a poor fit for per-frame fan-out.
- **0.20 catches panics** in systems, commands and observers and routes them
  to `FallbackErrorHandler` (<https://bevy.org/news/bevy-0-20/>). That has no
  perf cost on the happy path (**unverified**).
- `despawn_all` batches despawns (1.3 to 1.7x, same source).

## 6. Profiling

From <https://github.com/bevyengine/bevy/blob/main/docs/profiling.md>:

- `bevy/trace` adds spans for systems and schedules. `trace_tracy` streams them
  to Tracy (match the Tracy GUI version to `tracy-client` via
  `cargo tree --features bevy/trace_tracy | grep tracy`). `trace_tracy_memory`
  adds allocation tracking (high overhead). `trace_chrome` writes a JSON trace
  for <https://ui.perfetto.dev>. Combine with `bevy/debug` for system names.
- GPU timing: with `RenderDiagnosticsPlugin`
  (`vendor/bevy_render/src/diagnostic/mod.rs:37-64`), Tracy shows a
  `RenderQueue` row. Timestamp queries are supported **only on Vulkan and
  DX12**; Metal records CPU time only. Custom passes, including egui, must
  add spans themselves via `render_context.diagnostic_recorder()`.
- `RUST_LOG=info` (or at least `wgpu=info,naga=info`) includes wgpu spans.
- Diagnostics (`bevy_diagnostic-0.20.1/src/`): `FrameTimeDiagnosticsPlugin`,
  `EntityCountDiagnosticsPlugin`, `SystemInformationDiagnosticsPlugin` (needs
  `sysinfo_plugin`, which polls the OS and so costs CPU itself; don't ship it
  on), `LogDiagnosticsPlugin`. 0.19 adds `DiagnosticsOverlayPlugin` (in-app
  overlay; it uses bevy_ui, which bEd doesn't enable).
  `render_asset_diagnostic_plugin` and `mesh_allocator_diagnostic_plugin`
  live in `bevy_render::diagnostic`.
- Frame time in Reactive mode is meaningless as an average (frames are
  sparse). Measure **per-event latency** (bEd's `tools/latency.swift`) and
  **frames per idle minute**.
- bEd's own profiling: the `profile` feature with `bedtime::schedules::profile::layer`
  as a `LogPlugin` `custom_layer` (`bed/runtime.rs:15-21`).
- Profile **optimized** builds (the doc's advice). A debug build exaggerates
  per-pixel loops like bevy_egui's `set_color_at` (§2.5) by 10-50x
  (**unverified** factor). Per memory: bEd's user does release builds; ask them for a profiled release run.

## 7. Plugins and features that cost time

bEd enables `std, async_executor, multi_threaded, bevy_asset, bevy_render,
bevy_core_pipeline, bevy_pbr, bevy_winit, bevy_log, png, keyboard, mouse, x11,
wayland` (`bed/Cargo.toml:37`). Bevy's `default` (`bevy-0.20.1/Cargo.toml`
`[features]`) is `2d, 3d, ui, audio`, which pulls in `default_platform` (gilrs, clipboard, `default_font`,
`webgl2`, `custom_cursor`, `sysinfo_plugin`) and `default_app` (`bevy_state`,
`reflect_auto_register`). bEd already avoids most of these. Remaining candidates:

| Plugin / feature | Cost | Recommendation |
|---|---|---|
| `bevy_pbr` (PbrPlugin, lights, clustering, shadows, prepasses), pulled in for `bedtime-model` | Main- and render-world systems run every frame even with no 3D views (mostly empty-query early-outs, plus extraction). Also compile time | Measure with Tracy. If significant, only add `PbrPlugin` when a model view is open (not possible at runtime in Bevy: plugins are build-time), or render models in a separate `SubApp`/world. **(unverified magnitude)** |
| `bevy_gilrs` (gamepads) | Polls gilrs every `PreUpdate` | Not enabled; keep it off |
| `bevy_audio` | Audio thread | bEd uses rodio directly; keep Bevy's off |
| `bevy_a11y` / AccessKit | egui#4527 reported high CPU with accesskit on | `AccessibilityPlugin` is in `DefaultPlugins` regardless; bevy_egui's `accesskit` feature is **off** in bEd. If turning it on, measure |
| `TransformPlugin` | Transform propagation each frame | Negligible with few entities |
| `sysinfo_plugin` | Polls OS | Off |
| `bevy_picking` (+ bevy_egui `picking` feature) | Pointer raycasts | Off in bEd (bevy_egui features are `render, default_fonts`) |
| `bevy_egui` `bevy_ui` feature | Pulls `bevy_ui_render` | Off; keep it off |
| `PipelinedRenderingPlugin` | +1 frame latency | Already disabled |
| `bevy_state` | StateTransition schedule each frame | Tiny |
| `LogPlugin` | `tracing` overhead; `trace` spans if the feature is on | Release builds: keep `trace` off unless profiling |

`bevy_egui`'s `default_fonts` embeds about 1 MB of fonts. bEd loads its own
fonts anyway; check whether it still needs `default_fonts` (fallback emoji/symbols).

## 8. What bEd should check or do

Ordered by likely payoff.

1. **Font atlas upload path** (biggest hidden per-frame cost when text
   changes): every frame that rasterises a new glyph clones and fully
   re-uploads the whole egui font atlas, via bevy_egui's per-pixel
   `set_color_at` loop, a `MAIN_WORLD` clone, and a full `write_texture`
   (§2.5). Typing new characters, scrolling to new code or zooming all hit
   it. Options: (a) patch bevy_egui (or vendor it) to write deltas straight to
   the `GpuImage` with `RenderQueue::write_texture` on the sub-rect, and keep
   the atlas `RENDER_WORLD`-only; (b) at least replace `set_color_at` with a
   row `copy_from_slice` on `image.data`. Measure first with Tracy around
   `update_egui_textures_system` and `prepare_assets::<GpuImage>`.
2. **Set `max_texture_side`** in `EguiInput` (egui defaults to 2048). With a
   2048² atlas, egui **recreates all fonts and drops the galley cache when the
   atlas is 80% full** (`epaint/src/text/fonts.rs:728-743`). Many sizes, zoom
   levels or CJK text trigger periodic full rebuilds. Set it from
   `RenderDevice::limits().max_texture_dimension_2d`, clamped to 8192.
   Note the trade-off: a wider atlas makes each full re-upload in item 1 bigger, so do item 1 first.
3. **Present mode / latency A/B**: Fifo + `desired_maximum_frame_latency = Some(1)`,
   and Mailbox + `Some(1)`, measured with `tools/latency.swift`. Today it's
   Fifo with 2.
4. **Audit `request_repaint_after` callers** (about 25 call sites; grep shows
   16 ms loops in `bedtime-datatree`, `bedtime-markdown`, `bedtime-table`, and 50 ms
   in the terminal and completions). Each is a 60 Hz or 20 Hz wake-up while
   its condition holds. Confirm every one is conditional on an active
   animation or pending work, and stops. `BED_REPAINT_CAUSES=1` with the app
   idle should print nothing.
5. **Off-thread wakes**: LSP, git, file-watcher and terminal threads must wake
   via `EventLoopProxyWrapper` or `ctx.request_repaint()` (zero delay).
   `request_repaint_after` from another thread is silently ignored by
   bevy_egui's callback until the next frame (§1.3).
6. **No per-frame polling systems**: any system that `poll_once`s tasks or
   `try_recv`s channels each frame is fine only because frames are rare.
   Make sure none of them *causes* frames.
7. **`EguiPrimaryContextPass` contains UI only**: it can run twice per
   frame (discard / sizing passes). Move ECS bookkeeping to `Update` or `PostUpdate`.
8. **FixedUpdate**: don't use it for IDE logic (catch-up bursts after idle).
9. **bevy_pbr cost while no model is open**: Tracy-profile an idle-but-active
   frame (mouse moving) and sum PBR/light/cluster systems. If more than about
   0.3 ms, consider isolating the model viewer.
10. **Textures bEd creates** (image preview, terminal graphics, mascots,
    backdrop): use `RenderAssetUsages::RENDER_WORLD` where the CPU copy isn't
    needed. Never `get_mut` an `Image` per frame unless its content changed.
11. **Avoid archetype churn**: no per-frame insert/remove of marker
    components. Use `set_if_neq` on hot resources so change detection stays meaningful.
12. **Profiling recipe**: release build with
    `--features bevy/trace_tracy,bevy/debug` + `RenderDiagnosticsPlugin`.
    Capture (a) a keystroke in a large file, (b) a scroll fling, (c) a mouse
    move over the file tree, (d) idle for 60 s, which should show about 0 frames.
13. **Consider upgrading to egui 0.37** (when bevy_egui supports it):
    #8528 (no cross-viewport GalleyCache eviction), #8595 (already
    backported), #8644 `set_repaint_observer`, #8653 widget-cache pruning.
