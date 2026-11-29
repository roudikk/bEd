# UI toolkit: egui's performance model, bevy_egui, and alternatives

Versions: **egui 0.36.2** (vendored at `vendor/egui`, patches in
`vendor/egui/BED_PATCHES.md`), **epaint 0.36.2**, **bevy_egui 0.43.1**,
**bevy 0.20.1**. Line references are to those sources. Upstream egui is at
**0.37.0** (2026-10-15; <https://crates.io/crates/egui>). Facts I couldn't
confirm for these versions are marked **(unverified)**. The Bevy side
(winit wake-ups, present modes, texture uploads) is in `bevy.md`.

---

## 1. egui's performance model

### 1.1 Immediate mode: what runs every frame

On every frame bEd draws (each frame, not each change), egui does all of the following:

1. **Run all UI code.** Every visible `ui.*` call allocates a rect, hashes an
   `Id`, checks interaction, and pushes `Shape`s. Code that isn't reached
   (collapsed sections, off-screen rows skipped by virtualisation) costs nothing.
2. **Lay out text.** For each label or text shape: hash the `LayoutJob`
   (including its **full text**), then do a cache lookup (§1.2).
3. **Tessellate.** The *entire* shape list is turned into triangles
   (`Context::tessellate`, called by bevy_egui's `process_output_system`,
   `bevy_egui/src/output.rs:51`, on the main thread). Nothing is retained
   between frames; a static panel is re-tessellated whenever anything else
   repaints.
4. **Upload.** bevy_egui copies all vertices and indices into one buffer per
   context and `write_buffer`s it every frame (`render/systems.rs:339-510`).
   Buffers grow to the next power of two and never shrink.

The cost therefore scales with **what's on screen times frames drawn**. The
two levers are fewer frames (`bevy.md` §1) and less per frame (virtualise,
cache layout, avoid huge shape lists).

### 1.2 Galley cache (`epaint/src/text/fonts.rs`)

- Key: `hash((LayoutJob, pixels_per_point))` (`fonts.rs:1104`). The
  `LayoutJob` includes the text, every section's `TextFormat`, wrap width
  (rounded to integer points, line 1099), and alignment. **Hashing is O(text
  length) every call**, even on a cache hit.
- Lifetime: **one frame**. `flush_cache` (called from `Fonts::begin_pass`)
  keeps only galleys whose `last_used == current generation`
  (`fonts.rs:1285-1291`). A galley not requested during a frame is dropped,
  and laid out from scratch when it reappears. Examples are a tab you switch
  back to, a row that scrolls out of view and back, or a tooltip.
- Paragraph splitting: for jobs with `break_on_newline`, no `max_rows`, and
  a `'\n'` in the text, each paragraph is cached separately
  (`should_cache_each_paragraph_individually`, `fonts.rs:1297`; from egui#3086
  / PR #5411, <https://github.com/emilk/egui/issues/3086>). Editing one line
  of a big string re-lays out one paragraph, but splitting and hashing are still O(N).
- `layout_job` is always allowed to split. `Painter::layout*` and
  `fonts.layout(...)` are the convenience wrappers (`fonts.rs:890-960`).
- **Implication for an IDE**: never hand egui a whole file as one
  `LayoutJob`. Lay out **visible lines only**, one job per line, built from
  cached styled spans. Lines the user scrolls past re-lay out when they come
  back, unless bEd keeps its own `Arc<Galley>` per line keyed by
  (line content hash, style version, wrap width, ppp). An `Arc<Galley>` you
  keep yourself survives egui's per-frame flush, and painting it with
  `painter.galley(pos, galley, color)` skips layout entirely.
- Atlas full: when the font atlas is more than 80% full, `begin_pass`
  **recreates the whole `Fonts`**, including the atlas and galley cache
  (`fonts.rs:728-743`). Your retained `Arc<Galley>`s then point at stale UVs.
  Detect this by watching `ctx.fonts(|f| f.texture_atlas()...)` or the
  font-texture `ImageDelta` being a full image, and drop your cache when it happens.
- egui 0.37 #8528 "Avoid cross-viewport GalleyCache eviction" only matters for
  multiple viewports in one context.

### 1.3 LayoutJob costs

- Building a `LayoutJob` allocates (`String` + `Vec<LayoutSection>`), and each
  `TextFormat` contains a `FontId` (an `Arc` family name for named families).
  Building 200 jobs per frame for visible lines is fine; rebuilding the
  syntax-highlighted job for a 10k-line buffer each frame is not.
- Shaping is harfrust (egui 0.35, #8031), and rasterisation is skrifa +
  vello_cpu (0.34, #7694). The open egui#8093 measured vello_cpu at **3.6x to 6.5x
  slower per glyph** than the old ab_glyph rasteriser. The glyph cache key
  hashes the exact `pixels_per_point`, so **continuous zoom misses the glyph
  cache on every frame** (<https://github.com/emilk/egui/issues/8093>).
  bEd's zoom (Ctrl+wheel, pinch) should snap to discrete font sizes, or
  freeze text while animating.
- `TextOptions::subpixel_binning` (0.35, #8072) multiplies glyph variants per
  size: more atlas use, sharper text.

### 1.4 Repaint API

- `request_repaint()`: next frame immediately. `request_repaint_after(d)`: at
  most `d` from now. Requests merge, and the minimum wins
  (`vendor/egui/src/context.rs:1820-1917`).
- `has_requested_repaint()` is true for any pending request, delayed or not.
  bevy_egui upstream uses it to send `RequestRedraw` (immediate), so
  **delayed repaints become immediate** without bEd's `wake_when_egui_asks`
  (`bedtime-ui/src/latency.rs`). The patch adds `Context::repaint_delay_for`.
- `repaint_causes()` returns file:line for each request (bEd: `BED_REPAINT_CAUSES=1`).
- Any input event makes egui request a repaint. Animations
  (`animate_bool`, scroll easing, bEd's widget colour transitions and
  popup motion in `BED_PATCHES.md`) request repaints until they settle.
  **Every running transition keeps the app at full frame rate.**
  `Style::animation_time` = 0 is the escape hatch for "reduced motion".
- egui 0.37: #8595 (no early wake before deadlines; already backported in
  bEd), and #8644 `Context::set_repaint_observer`.

### 1.5 Virtualisation: `ScrollArea::show_rows` / `show_viewport`

- `show_rows(ui, row_height, total_rows, |ui, range|)`
  (`vendor/egui/src/containers/scroll_area.rs:983`) needs a **uniform row
  height** and only calls you for the visible range. That makes it O(visible)
  per frame. Good for file trees, search results, the log view and tables.
- `show_viewport(ui, |ui, viewport: Rect|)` (`:1020`) passes the visible rect.
  You compute which items intersect, and call `ui.set_min_height(total)` /
  `allocate_space`, so the scrollbar is right. Use it for variable-height
  rows: keep a prefix-sum of heights and binary-search the viewport.
- Without either, `ScrollArea::show` runs **all** content every frame and
  only clips the painting. A 10k-row `Grid` inside a plain `ScrollArea` is
  the classic egui perf bug. egui#3682 was the same for `Table::rows`.
- egui_extras `TableBuilder::body(|b| b.rows(h, n, ..))` / `heterogeneous_rows`
  virtualise too (**unverified** whether bEd uses egui_extras; `bedtime-table` exists).

### 1.6 `Memory` / `IdTypeMap`

- `IdTypeMap::get_temp<T: Clone>` **clones** the value
  (`vendor/egui/src/util/id_type_map.rs:448-451`). Storing a large `Vec`/`String`
  and `get_temp`ing it each frame copies it each frame. Use
  `data_mut(|d| d.get_temp_mut_or_default::<T>(id))` (borrow, no clone), or store `Arc<T>`.
- Persisted entries (`insert_persisted`) are serialized on save (with the
  `persistence` feature) and lazily deserialized on first `get_persisted`.
  `max_bytes_per_type` is 256 KiB (`id_type_map.rs:417`), a GC budget for
  *persisted* data per type. Don't persist big blobs.
- Temp data is never garbage-collected automatically. Ids that vanish (closed
  documents) leak their state until `remove_temp`/`clear`. That matters for
  long IDE sessions with many opened and closed files.
- `warn_on_id_clash` defaults to `cfg!(debug_assertions)`
  (`memory/mod.rs:346`). It does extra bookkeeping in debug builds only.

### 1.7 Context locking (`ctx.input`, `ctx.memory`, ...)

- `Context` is `Arc<RwLock<ContextImpl>>`. Every `ctx.input(|i| ..)`,
  `ctx.memory(..)`, `ctx.style()` and `ui.ctx().*` takes the lock. There is no
  cross-thread contention in bEd (single-threaded executor; the UI runs on one
  thread), so this is **per-call overhead**, not contention. Thousands of
  calls per frame (per line, per glyph) add up.
- Read once per frame: `let (pointer, modifiers, dt) = ctx.input(|i| (i.pointer.hover_pos(), i.modifiers, i.stable_dt));`.
- **Never nest** a write lock inside a closure (for example `ctx.input(|i| ctx.memory_mut(..))`):
  that deadlocks (parking_lot `RwLock`, not re-entrant for writes).
- Background threads calling `ctx.request_repaint()` *do* take the lock
  briefly. That is fine.

### 1.8 `TextEdit` with big text

- `TextEdit` lays out the **entire buffer** through the `layouter` every frame
  it's shown, then tessellates every visible glyph. With paragraph caching a
  hit costs O(N) hashing plus splitting. egui#3086 measured 15 M chars at over 1 s
  per keystroke before #5411. Text selection was O(n²) for large documents
  until 0.34.2 (#7917).
- Custom layouters must memoize (the docs say so). A layouter that rebuilds a
  highlighted `LayoutJob` every call defeats everything.
- Undo history (`TextEditState` + `Undoer`) snapshots the **whole string**
  per undo point (**unverified** for 0.36; historically true).
- bEd already uses a virtualized custom editor canvas with
  `Context::register_text_input(id)` (`BED_PATCHES.md`, "Verification"). Keep
  `TextEdit` for small fields only (search box, inputs, commit message).
  Audit for any `TextEdit::multiline` bound to file-sized strings (diff
  views, output panels, the HTTP-client body, the markdown preview).

### 1.9 Shapes vs meshes vs `PaintCallback`

- `Shape::Rect/Circle/Path/Text` are tessellated each frame. Feathering
  (`TessellationOptions::feathering`, default true, `epaint/src/tessellator.rs:658+`)
  adds an anti-aliasing edge strip, about 2x the vertices for strokes and
  fills. Text is unaffected.
- `Shape::Mesh(Arc<Mesh>)` (`epaint/src/shapes/shape.rs:61`) skips
  tessellation logic. Build once, keep the `Arc`, and re-add each frame. The
  vertices are still appended into the frame's buffers and uploaded. This
  suits minimaps, git graph lanes and other heavy static geometry.
- `Shape::Callback(PaintCallback)` with bevy_egui's `EguiBevyPaintCallback`
  (`bevy_egui/src/render/mod.rs:470-510`: `update` → `prepare_render` →
  `render` with a `TrackedRenderPass`). Here bEd owns the GPU buffers and
  egui only passes a rect. This is the **escape hatch for retained GPU
  rendering** of the editor text, the terminal grid or the 3D model. Callback
  data is prepared in `prepare_egui_pass` (`render_pass.rs:20-42`), an
  exclusive render-world system.
- `TessellationOptions` knobs (via `ctx.tessellation_options_mut`):
  `coarse_tessellation_culling` (default true; skips shapes outside the clip
  rect), `prerasterized_discs` (small circles from the atlas), `round_*_to_pixels`,
  `bezier_tolerance`, and `parallel_tessellation`, which **only parallelises
  large shapes** and needs epaint's `rayon` feature (`tessellator.rs:2267`).
  Feathering off saves vertices but looks bad on HiDPI-less screens.
  Leave the defaults on and reduce shape count instead.

### 1.10 Textures and the font atlas

- `ctx.load_texture(name, image, options)` returns a `TextureHandle`.
  Keeping the handle keeps the texture alive. Dropping it frees it.
  **Creating a new handle every frame re-uploads the image every frame.**
  Store handles in state, and use `TextureHandle::set` / `set_partial` for updates.
- Managed textures flow through `TexturesDelta` into bevy_egui's
  `update_egui_textures_system` (`bevy_egui/src/lib.rs:1609-1679`):
  - Full delta → a new Bevy `Image` asset (`MAIN_WORLD | RENDER_WORLD`).
  - Partial delta → **per-pixel `set_color_at`** into the main-world image,
    which marks the asset modified. The result is a full clone of the image to
    the render world and a full `write_texture` of the whole texture
    (`bevy.md` §2.5).
- Font atlas (`epaint/src/texture_atlas.rs`): starts at width =
  `max_texture_side` (capped at 16384) and height 32, and grows in height.
  **Each height growth marks the whole atlas dirty**, which means a full delta
  and a new `Image` asset (`texture_atlas.rs:243-252`). On overflow it reuses
  space from one third of the way down and sets `overflowed`. Next frame
  `fill_ratio()` = 1.0, and **all fonts are rebuilt** (§1.2).
  `RawInput::max_texture_side` defaults to **2048** (`raw_input.rs:42-45`);
  bevy_egui doesn't set it.
- User textures (Bevy `Image` → `EguiUserTextures::add_image`) skip
  egui's delta path. Use these for big images, previews and the 3D viewport
  (render-to-texture), and update them Bevy-side.

### 1.11 `set_fonts` / `add_font`

- `set_fonts` compares **all TTF bytes** with the current definitions on
  every call ("this comparison is expensive", `context.rs:2125-2130`). If they
  differ, it rebuilds `Fonts` at the next pass: new atlas, re-rasterised
  glyphs, empty galley cache, full atlas upload. Call it on font or zoom
  setting changes only, never per frame. Changing `pixels_per_point` /
  zoom also invalidates every galley, because ppp is part of the key.

### 1.12 Multi-pass: `request_discard`, sizing passes

- `Options::max_passes` defaults to **2** (`vendor/egui/src/memory/mod.rs:344`).
  `ctx.request_discard(reason)` (`context.rs:2008`) makes egui re-run the
  whole UI closure in the same frame. In bevy_egui that re-runs the
  **entire `EguiPrimaryContextPass` schedule** (`run_egui_context_pass_loop_system`,
  `lib.rs:1871-1910`, via `ctx.run_ui`).
- Built-ins that discard: first show of `Grid`s or windows whose size isn't
  known, popups reopening (sizing pass, #8315), and `Area`s on first frame.
  When it happens often, frame cost doubles. Check `ctx.will_discard()` /
  discard reasons (shown in egui's debug "repaint/discard" info) while profiling.
- `ui.is_sizing_pass()` lets custom widgets skip expensive painting during the sizing pass.

### 1.13 Known pitfalls and issues

| Issue | Status | Relevance |
|---|---|---|
| [#8093](https://github.com/emilk/egui/issues/8093) Text layout perf regression (vello_cpu rasteriser; ppp-exact glyph cache keys) | Open | Zoom, animated text size |
| [#3086](https://github.com/emilk/egui/issues/3086) Re-layout of 1 MB+ text in TextEdit | Closed by #5411 (paragraph cache) | Big TextEdits |
| [#1196](https://github.com/emilk/egui/issues/1196) Optimization opportunities (tracking) | Open | Background |
| [#1098](https://github.com/emilk/egui/issues/1098) `Cow`-like type for RichText/LayoutJob | Open | Allocation per label |
| [#4527](https://github.com/emilk/egui/issues/4527) High CPU with accesskit | Closed | If bEd enables `accesskit` |
| [#4963](https://github.com/emilk/egui/issues/4963) Second immediate viewport = big FPS loss | Open | Multiple windows (bEd uses separate Bevy windows and contexts, not egui viewports) |
| [bevy_egui#504](https://github.com/vladbat00/bevy_egui/issues?q=repaint) Reactive never idles (ModifiersChanged every frame) | Fixed in 0.43 | bEd is on 0.43.1 |
| Delayed repaint → immediate redraw in bevy_egui | Upstream behaviour | Worked around by `wake_when_egui_asks` |
| Full atlas re-upload on every new glyph (bevy_egui texture path) | Upstream behaviour | See `bevy.md` §8 item 1 |

List of open egui perf issues: <https://github.com/emilk/egui/issues?q=is%3Aissue+label%3Aperformance>.

---

## 2. bevy_egui 0.43.1 specifics

### 2.1 Schedules and system sets (`bevy_egui/src/lib.rs:871-1290`)

- **PreUpdate**: `EguiPreUpdateSet::{InitContexts, ProcessInput, BeginPass}`.
  Input systems are in `EguiInputSet::{InitReading, FocusContext, ReadBevyMessages, WriteEguiEvents}`,
  each gated by `EguiInputSystemSettings` flags. Turn off unused ones
  (`run_write_pinch_gesture_messages_system`, touch, and so on) to save a few
  run-condition evaluations.
- **`EguiPrimaryContextPass`** (a `ScheduleLabel`): UI systems go here. It runs
  inside `run_egui_context_pass_loop_system` (exclusive, in
  `PostUpdate`/`EguiPostUpdateSet::EndPass`), once per pass, so **up to
  `max_passes` times per frame**. Each context needs its own schedule
  (`EguiSchedule`). Reusing one panics.
- **PostUpdate**: `EndPass` → `ProcessOutput` (`process_output_system`:
  tessellation, clipboard, cursor icon, `RequestRedraw`;
  `write_egui_wants_input_system`; IME) → `PostProcessOutput`
  (`update_egui_textures_system`, accessibility). `Last`: `free_egui_textures_system`.
- **Render world**: `prepare_egui_transforms_system` and
  `prepare_egui_render_target_data_system` (`RenderSystems::Prepare`: builds
  the vertex/index buffers), `queue_bind_groups_system` and
  `queue_pipelines_system` (`Queue`), and `prepare_egui_pass` + `egui_pass`
  chained into the `Core2d`/`Core3d` schedules after the main pass
  (`lib.rs:1217-1243`). Bevy 0.19+ has no render graph (`bevy.md` §2.1).
- Bindless texture arrays: `EguiPlugin::bindless_mode_array_size` defaults to
  `Some(16)`. It avoids rebinding bind groups between meshes with different
  textures.

### 2.2 Per-window contexts

- A context entity is created for the first camera
  (`EguiGlobalSettings::auto_create_primary_context`). Additional windows need
  a camera + `EguiContext` + their own schedule.
- **Each context owns its own `Fonts`, atlas and galley cache.** N windows
  means N atlases, N rasterisations of the same glyphs, and N full re-uploads.
  egui viewports would share one context's fonts, but bEd uses Bevy windows.
  Weigh this before adding more native windows (**unverified** whether bEd
  sets `set_fonts` per context; it must, and each call is a full rebuild).
- `enable_focused_non_window_context_updates`: render-to-texture contexts get
  input when focused.

### 2.3 Input absorption

- `enable_absorb_bevy_input_system` defaults to **false** (`lib.rs:263-277`).
  When true it clears Bevy input messages and resets `ButtonInput` while egui
  wants input. Cheap, but it fights other systems that need raw input.
  bEd's IDE logic sits inside egui, so leave it off and use the
  `egui_wants_any_pointer_input` / `egui_wants_any_keyboard_input` run
  conditions for any Bevy-side system (camera controls in the model viewer).

### 2.4 Render to texture

- A context can target an `Image` render target, with picking via
  `add_picking_observers_for_context` (needs the `picking` feature, off in
  bEd). The cost is one extra pass and texture per context. The reverse
  direction, a Bevy 3D camera rendering into an `Image` shown with
  `ui.image(egui_user_texture_id)`, is what the model viewer should use.
  Only re-render that camera when the scene or camera changed
  (`Camera::is_active = false` otherwise).

### 2.5 Cost summary per frame (bevy_egui's own work)

| Stage | Cost driver |
|---|---|
| Input systems | Number of input events (negligible) |
| UI schedule | bEd's code times passes |
| `end_pass` | Egui bookkeeping, proportional to widgets |
| `tessellate` | Number and complexity of shapes, glyph count |
| `update_egui_textures_system` | **Pixels in deltas** (per-pixel loop) plus full re-upload |
| Extract | Clone of paint jobs (all vertices) **(unverified: clone vs move)** |
| Prepare | Copy into a Vec, then `write_buffer` (all vertices) |
| Pass | One draw per mesh / clip rect / texture switch |

---

## 3. Alternatives (state as of late November 2026)

Versions come from the crates.io API on 2026-11-29.

| Toolkit | Latest | Model | Rendering | Text | IDE track record | Coexists with Bevy? |
|---|---|---|---|---|---|---|
| **GPUI** (Zed) | `gpui` 0.2.2 on crates.io (2025-10-22, published by Zed; [crates.io](https://crates.io/crates/gpui)); main moves much faster | Hybrid: retained entities and views, element tree rebuilt by `render()` for views that `notify()` ([README](https://github.com/zed-industries/zed/tree/main/crates/gpui)) | Metal (macOS). Linux moved from Blade to **wgpu** in Feb 2026 ([zed#46758](https://git.secluded.site/zed/commit/af8ea0d6c26192c45f44f473c0d4a7d6f72ed018)). Windows: DirectX (**unverified** version) | CoreText / DirectWrite / cosmic-text (Linux) | **Zed itself**: the strongest proof for an IDE in Rust | No. Owns the platform loop and renderer |
| **Floem** (Lapce) | 0.2.0 (2024-11) on crates.io; main active ([repo](https://github.com/lapce/floem)) | Fine-grained reactive signals; view tree built once | vger / vello / Skia (AnyRender); tiny-skia CPU fallback | cosmic-text historically (**unverified** now) | Lapce | No |
| **Xilem / Masonry** | xilem 0.4.0 (2025-10) ([repo](https://github.com/linebender/xilem)) | Retained widget tree (Masonry) plus a declarative reactive layer | Vello on wgpu | Parley + Fontique; AccessKit | None; self-described "experimental" | No (own winit loop). Vello could be embedded (**unverified**) |
| **Iced** | 0.14.0 (2025-12-07) ([release](https://github.com/iced-rs/iced/releases/tag/0.14.0)) | Elm architecture; retained widgets, `view()` rebuild on message; **reactive rendering** added in 0.14 (#2662) | wgpu, tiny-skia | cosmic-text 0.15; `text_editor` widget with highlighter | COSMIC desktop apps (COSMIC Edit) | No |
| **Slint** | 1.19.1 (2026-11-24) ([crates.io](https://crates.io/crates/slint)) | Declarative `.slint` DSL compiled to retained property graph | FemtoVG (GL or wgpu), Skia, software (only it has partial rendering), Vello (experimental) ([docs](https://docs.slint.dev/latest/docs/slint/guide/backends-and-renderers/backends_and_renderers/)) | Per renderer (**unverified**) | None at IDE scale. Licence: GPLv3 / royalty-free / commercial | No |
| **Makepad** | makepad-widgets 1.0.0 (2025-05); main active ([repo](https://github.com/makepad/makepad)) | Retained with an immediate-style draw API; live DSL | Own shader DSL → Metal / DX11 / OpenGL / WebGL | Own (**unverified**) | Makepad Studio | No |
| **Freya** | 0.5.4 stable, 0.6.0-alpha.2 (2026-11-22) ([repo](https://github.com/marc2332/freya)) | Own reactive core since 0.4 (Dioxus-inspired) | Skia | Skia paragraph (**unverified**); `CodeEditor` with rope + tree-sitter, virtualization | Small apps | No |
| **bevy_ui + bevy_feathers** (0.20) | In-tree | Retained ECS entities; Taffy layout; BSN scenes | Bevy renderer | parley 0.11 + swash | None. `EditableText` (0.19) lacks undo/redo/placeholder ([0.19 notes](https://bevy.org/news/bevy-0-19/)). 0.20 adds List View, Dropdown, Lazy Menu, headless Tabs ([0.20 notes](https://bevy.org/news/bevy-0-20/)) | **Yes**, native |
| **Dioxus Native / Blitz** | blitz 0.3.0-beta.6 (2026-11-27) ([repo](https://github.com/DioxusLabs/blitz)) | Dioxus VirtualDOM → HTML/CSS (Stylo, Taffy) | Vello via AnyRender | Parley | None; "beta" | No |

### Per-option assessment for bEd

- **GPUI**: the only option proven at Zed's scale for exactly this workload
  (huge buffers, many panes, low latency). Its text system is platform-native
  and its renderer is purpose-built: instanced quads, sprites from a glyph
  atlas, retained views that only re-render on `notify`. Migration is a **full
  rewrite**: leave Bevy, whose ECS, scheduling, `bedtime-model` 3D view and
  plugin architecture bEd is built around. Crates.io releases lag main by a
  year, so in practice you track git. API stability is explicitly not promised.
- **Floem / Xilem**: architecturally attractive (fine-grained or retained,
  Vello/Parley), but immature for an IDE-sized app. Floem's crates.io release
  is two years old, and Xilem calls itself experimental. Both are full
  rewrites that also leave Bevy.
- **Iced 0.14**: mature, with a real `text_editor` and now reactive rendering.
  Elm-style message plumbing for an IDE's state is heavy. A full rewrite, and it leaves Bevy.
- **Slint**: excellent for forms and dashboards with a DSL and tooling. Custom
  text-heavy canvases (editor, terminal) would be custom renderers anyway.
  Licensing needs a decision. A full rewrite.
- **Makepad / Freya**: capable, but small ecosystems. Makepad has a bespoke
  everything (shader DSL). Both are full rewrites.
- **bevy_ui + feathers**: the only alternative that keeps Bevy. It's retained,
  so idle frames cost nothing beyond render. As of 0.20 it lacks a code
  editor, a virtualised large-text view, mature text input, and docking.
  You'd write the editor and terminal as custom render code anyway, the same
  as with egui. Worth re-evaluating at 0.22+ for *chrome* (menus, dialogs,
  settings), not for the editor. Migration is per-panel and possible
  incrementally (both can render to the same window; bevy_egui's
  `ui_render_order`), but bEd's `bedtime-ui2` and workbench layer is egui-shaped.
- **Dioxus Native / Blitz**: beta HTML engine. Not for an IDE yet.

### Recommendation: stay on egui, fix usage, and move the two hot views to retained GPU rendering

1. bEd's measured problems are **integration and usage costs**, not
   immediate-mode limits: repaint policy (already fixed), font atlas upload
   path, per-frame layout of off-screen text, discard passes, and animations
   keeping frames alive. All are fixable inside the current stack.
2. Immediate mode's per-frame cost is bounded by **what's visible** once lists
   are virtualised. An IDE frame typically has under 5k glyphs and a few
   hundred widgets: well under 1 ms of egui work in release, when layout is
   cached (**unverified** for bEd; measure with Tracy).
3. bEd has deep egui investment: the vendored egui with animation, popup and
   repaint patches, `bedtime-ui2`/workbench, and a virtualised editor using
   `register_text_input`. Every alternative except bevy_ui means **leaving Bevy**,
   which also loses the 3D model viewer, the ECS plugin model and the
   schedules tooling.
4. For the two views where immediate mode genuinely hurts (the **editor text
   area** and the **terminal grid**: thousands of glyphs, changing every
   keystroke), adopt GPUI's approach inside egui. Render them through a
   `PaintCallback` (§1.9) with a retained per-line glyph-run cache, an
   instanced-quad pipeline and a glyph atlas updated by sub-rect
   `write_texture`. egui still owns layout, focus and input around them.
   This is the same split Zed uses (custom text system plus retained element
   caching), without a rewrite. `text-rendering.md` covers the glyph side.
5. Revisit in 2027: bevy_ui + feathers maturity (chrome only), and GPUI
   crates.io cadence if a rewrite ever becomes desirable.

---

## 4. Correct-usage checklist (audit bEd's code against this)

**Frames**
- [ ] No unconditional `ctx.request_repaint()` or `request_repaint_after(<100 ms)`
      outside a live animation or pending-work condition. Each of the ~25
      `request_repaint_after` call sites (for example `bedtime-datatree` 16 ms,
      `bedtime-markdown` 16 ms, `bedtime-table` 16 ms, `bedtime-terminal`
      50 ms, `bedtime-code/lsp/assist/completions.rs` 50 ms,
      `bedtime-search` 30 ms) stops when its condition ends.
- [ ] `BED_REPAINT_CAUSES=1` prints nothing while idle (apart from the caret).
- [ ] Animations settle. Hover transitions don't loop. `animation_time = 0`
      works as "reduced motion".
- [ ] Off-thread producers wake via `ctx.request_repaint()` (zero delay) or
      the winit proxy, never `request_repaint_after` from another thread.

**Layout and text**
- [ ] No `LayoutJob` / `TextEdit` holds a whole file. The editor, diff,
      output, log and markdown views lay out visible lines only.
- [ ] Highlighted lines are cached as `Arc<Galley>` (or as styled spans plus a
      job cache) keyed by content, style generation, wrap width and ppp. The cache
      is dropped on a font rebuild or ppp change.
- [ ] Custom `TextEdit::layouter`s memoize.
- [ ] Zoom snaps to discrete sizes (egui#8093). No per-frame font-size animation.
- [ ] `set_fonts`/`add_font` only on settings change, once per context.
- [ ] `max_texture_side` set from device limits, so the atlas doesn't hit 80% and rebuild.

**Lists and trees**
- [ ] Every list that can exceed about 200 rows uses `show_rows`,
      `show_viewport`, or virtualised table rows: file tree, search results,
      problems, git history and log, completion list, symbol list, the
      datatree and table crates.
- [ ] No `Grid` with unbounded rows inside a plain `ScrollArea`.

**State**
- [ ] No `get_temp::<BigType>` per frame (it clones). Use `get_temp_mut_or_default` or `Arc`.
- [ ] Temp state for closed documents and panels is removed (`remove_temp`)
      or uses `Id`s that are reused.
- [ ] `ctx.input(..)` is read once per frame per widget, not per row or glyph.
      No nested `ctx.*_mut` inside `ctx.input` closures.

**Painting**
- [ ] Heavy static geometry (minimap, graph lanes, icons) is cached as
      `Arc<Mesh>` / `Shape::Mesh`, not rebuilt from thousands of
      `Shape::line_segment`s per frame.
- [ ] Off-screen painting is skipped (check `ui.is_rect_visible(rect)` before painting).
- [ ] Image previews and icons: `TextureHandle` is created once and stored;
      it's never `load_texture` per frame. Big or frequently changing images
      use Bevy `Image` + `EguiUserTextures`, with `RENDER_WORLD`-only usage where possible.

**Passes and schedules**
- [ ] `EguiPrimaryContextPass` holds UI only. Side effects there must
      tolerate running twice in a frame (discard).
- [ ] Discards are rare: log `request_discard` reasons while profiling.
      Grids and windows have fixed or known sizes where possible.
- [ ] `ui.is_sizing_pass()` short-circuits expensive custom painting.

**bevy_egui integration**
- [ ] Unused `EguiInputSystemSettings` flags are off (touch, pinch, file DnD if unused).
- [ ] `enable_absorb_bevy_input_system` stays off. Bevy-side input systems
      use `egui_wants_any_*_input` run conditions.
- [ ] Number of egui contexts is minimal, since each has its own atlas and cache.
- [ ] Font atlas partial updates don't go through the per-pixel
      `set_color_at` path (requires a bevy_egui patch; see `bevy.md` §8 item 1).
