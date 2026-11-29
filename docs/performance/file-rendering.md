# Rendering non-text files fast in an editor

Research notes for bEd's viewers (markdown, images incl. animated and SVG, audio, video,
glTF, CSV, SQLite, hex, fonts, Compose previews, terminal), on Bevy 0.20.1 + egui 0.36.2.
Each section: technique, Rust crates, what bEd should verify or do. Sources cited inline.

Cross-cutting rules that apply to every viewer:

- **Decode/parse off the main thread; upload once; draw from cache.** The frame only
  draws already-prepared textures/galleys. A viewer tab that is not visible does no work.
- **Work proportional to what is on screen**, never to file size (virtualize rows,
  tile images, render visible pages, lay out visible blocks).
- **Cache by (content hash or mtime, display size, scale factor, theme).** Throw away
  caches for closed tabs; bound total GPU/CPU memory with an LRU.
- **Idle = no repaint.** Animated content (GIF, video, spinners) requests repaints only
  while visible and playing, at the content's frame rate, not the monitor's.

---

## 1. Markdown preview

**How others do it**
- VS Code renders with markdown-it into HTML in a webview, maps source lines to
  elements (`data-line` attributes) for scroll sync, and re-renders on change. The
  community fork "Markdown Fast" cut time-to-first-paint on large code-heavy documents
  by deferring and time-slicing work the built-in preview does eagerly (project's own
  claim): <https://github.com/mash/markdown-fast>. Markdown Monster attributes
  large-document slowness mainly to rendering/layout of the huge HTML, not parsing:
  <https://markdownmonster.west-wind.com/docs/_5ch1bv9en.htm>.
- Zed renders markdown natively in GPUI (parsed with pulldown-cmark into blocks,
  laid out as elements; code blocks highlighted with its tree-sitter languages; Mermaid
  diagrams rendered to SVG then cached as bitmaps) (secondary:
  <https://deepwiki.com/zed-industries/zed/4.7-markdown-and-rich-content-rendering>).
- Obsidian's reading view renders the document as sections and only keeps sections
  near the viewport in the DOM (virtualized), which is why very long notes stay
  scrollable.

**Techniques**
- **Parse to blocks with source ranges.** `pulldown-cmark`
  (<https://docs.rs/pulldown-cmark>) `into_offset_iter()` gives byte ranges for each
  event; split the document into top-level blocks (heading, paragraph, list, code fence,
  table, image). `comrak` (<https://docs.rs/comrak>) gives a full GFM AST with source
  positions if you need it.
- **Incremental re-parse**: on edit, find the affected top-level block(s) by source range,
  re-parse only from the start of the previous block to the next blank-line boundary,
  and reuse unchanged blocks (hash each block's source). Full reparse with
  pulldown-cmark is fast (hundreds of MB/s), so the real cost to avoid is **re-layout**,
  not parsing.
- **Cache laid-out blocks** (egui `Galley`s / layout jobs) keyed by (block hash, wrap
  width, theme, font size). Only re-layout on width change for visible blocks; others lazily.
- **Virtualize**: keep a prefix-sum of block heights (estimated for un-laid-out blocks,
  corrected once measured) and only lay out and paint blocks intersecting the viewport.
  That is the egui `ScrollArea::show_viewport` pattern.
- **Code blocks**: highlight with the same tree-sitter pipeline as the editor, cached per
  block hash; highlight lazily when the block first becomes visible.
- **Images in markdown**: async load and decode, display at layout size with a placeholder
  of known aspect ratio (read dimensions from the header first via `imagesize`:
  <https://docs.rs/imagesize>) so layout doesn't jump.
- **Scroll sync** via the block source ranges (map editor top line to block, block to
  y-offset), not percentage of height (which drifts:
  <https://dbarsam.github.io/blog/articles/vscode-editor-preview-sync>).
- Existing egui renderer: `egui_commonmark` (<https://github.com/lampsitter/egui_commonmark>)
  — check whether it re-parses every frame (older versions did unless using its
  cached/`commonmark_str!` path); bEd should own the cache either way.

**bEd should verify**: no parse or layout per frame for an unchanged document; a 10k-line
README scrolls at 60 fps with only visible blocks laid out; code blocks and images load
lazily; editing one paragraph re-lays-out one block.

---

## 2. Raster images (PNG/JPEG/WebP/GIF/APNG/AVIF…)

**Techniques**
- **Decode off-thread**: `image` (<https://docs.rs/image>) on a worker; faster decoders
  for hot formats: `zune-jpeg`/`zune-png` (<https://github.com/etemesi254/zune-image>),
  `jpeg-decoder`, `image-webp`. The `image` crate already uses `zune-jpeg` for JPEG in
  recent versions.
- **Read the header first** (`imagesize` or `image::ImageReader::into_dimensions`) to lay
  out immediately and to decide on a decode strategy for huge images.
- **Downscale to display size before upload.** A 6000×4000 photo is 96 MB RGBA; showing it
  in a 1200 px pane needs ~1/25 of that. JPEG can decode at 1/2, 1/4, 1/8 scale directly
  (DCT scaling: `zune-jpeg`/libjpeg-turbo support it); otherwise resize with
  `fast_image_resize` (SIMD: SSE4.1/AVX2/NEON; <https://github.com/Cykooz/fast_image_resize>),
  which is much faster than `image::imageops::resize`. Re-decode at higher resolution when
  the user zooms past the cached scale.
- **Mipmaps / GPU sampling**: when zooming out, generate mips (wgpu doesn't auto-generate;
  do a compute/blit pass or CPU-built levels) or keep a few CPU-downscaled levels to
  avoid aliasing and to keep sampling cheap. egui textures have no mips; use a Bevy
  `Image` with mip levels rendered via a custom pass, or just pick the closest
  pre-downscaled level.
- **Huge images: tile.** Above e.g. 8192 px (also the common max texture dimension on
  older GPUs: `wgpu::Limits::max_texture_dimension_2d`), split into 512–1024 px tiles
  across zoom levels (a deep-zoom pyramid), upload only visible tiles, LRU the rest.
- **Animated GIF/WebP/APNG**: stream frames rather than decoding all frames up front
  (`image::AnimationDecoder` / `gif` crate frame-by-frame); keep a small ring of
  decoded frames (or all frames only if total size is small, e.g. < 64 MB); upload each
  frame into one reused texture (`queue.write_texture` into the same texture) instead of
  creating a texture per frame; schedule the next repaint with
  `ctx.request_repaint_after(frame_delay)`; pause when the tab isn't visible. Honour the
  minimum frame delay quirk (browsers clamp delays < 20 ms to 100 ms for GIF).
- **Texture memory accounting**: egui's loaders cache by URI and expose `byte_size`;
  `forget(uri)` evicts: <https://docs.rs/egui/latest/egui/load/index.html>. Caveat: the
  default cache is keyed by URI, not size hint, so loading the same SVG at two sizes can
  yield a blurry result (<https://github.com/emilk/egui/issues/3501>) — use a custom
  loader keyed by (uri, size) or manage textures directly.
- Colour management: decode ICC/EXIF orientation (`image` supports EXIF orientation via
  `ImageDecoder::orientation`) so photos aren't sideways.

**bEd should verify**: decode happens on a worker and the tab shows a placeholder in
< 1 frame; uploaded texture size ≈ display size × scale factor, not source size; animated
images reuse one texture and stop repainting when hidden; closing a tab frees textures.

---

## 3. SVG

**Techniques**
- `resvg` + `usvg` + `tiny-skia` (<https://github.com/linebender/resvg>): parse once into a
  `usvg::Tree` (the expensive part for big SVGs, includes text layout via fontdb — load
  the system font database once and share it, it takes tens to hundreds of ms), then
  rasterize at **display size × pixels-per-point** and cache the bitmap keyed by (tree,
  size). Re-rasterize on zoom with a debounce, showing the scaled previous bitmap in the
  meantime.
- Large or complex SVGs: rasterize off-thread; for zoomed-in views rasterize only the
  visible viewport region (resvg accepts a transform; render a tile with a translate).
- GPU alternative: `vello` + `vello_svg` (<https://github.com/linebender/vello>,
  <https://github.com/linebender/vello_svg>) renders vector paths on the GPU via compute
  shaders, so zoom is resolution-independent per frame. It brings its own wgpu pipeline;
  integrating with Bevy's renderer is possible (bevy_vello:
  <https://github.com/linebender/bevy_vello>) but heavier than caching resvg bitmaps.
  `vello_cpu` (<https://docs.rs/vello_cpu>) is a SIMD + multithreaded CPU renderer from
  the same project, a possible faster drop-in for tiny-skia rasterization.
- Animated SVG (SMIL/CSS) isn't supported by resvg; if bEd animates SVG, cost is a full
  re-rasterize per frame — cap the size and frame rate.

**bEd should verify**: `fontdb` loaded once; `usvg::Tree` cached per file revision;
rasterization off-thread at the right scale; markdown/egui icons don't re-rasterize every
frame.

---

## 4. PDF

**Techniques**
- `pdfium-render` (<https://github.com/ajrcarey/pdfium-render>) binding to Google's PDFium
  (needs the PDFium dynamic library shipped), or MuPDF bindings (`mupdf` crate, AGPL).
  Pure Rust: `hayro` (<https://github.com/LaurenzV/hayro>), an experimental PDF
  interpreter/rasterizer on `vello_cpu`, no GPU or C dependencies.
- **Render visible pages only**, at display scale, on a worker; placeholder pages sized
  from the page boxes (cheap to read without rendering). Zoomed in: tile pages
  (PDF.js and Chrome both tile and render progressively low-res then high-res).
- Cache rendered pages in an LRU keyed by (page, scale); prefetch ±1 page.
- Text selection/search uses the text layer extraction, separate from rasterization.

**bEd should verify** (if adding PDF): page count/dimensions known before any raster;
only visible pages rasterized; memory bounded.

---

## 5. Video and audio

**Techniques**
- **Hardware decode**: FFmpeg with D3D11VA/DXVA2 on Windows (`ffmpeg-next`,
  <https://github.com/zmwangx/rust-ffmpeg>), or Media Foundation directly
  (`windows` crate), or GStreamer (`gstreamer-rs`, d3d11 elements). Software decode of
  4K H.264/HEVC on the CPU burns cores and adds a large CPU→GPU copy per frame.
- **Zero-copy textures**: decode into a D3D11 texture created shared, open the shared
  handle in D3D12 and wrap it for wgpu via `wgpu-hal` + `create_texture_from_hal`. Rust
  examples of the bridge: `vtsampler`'s D3D11 bridge
  (<https://docs.rs/crate/vtsampler/0.1.1/source/src/bridge/d3d11.rs>), CEF's OSR
  texture import (<https://docs.rs/crate/cef/latest/source/src/osr_texture_import/d3d11.rs>),
  and Firefox importing D3D video frames into wgpu for WebGPU external textures
  (<https://bugzilla.mozilla.org/show_bug.cgi?id=1979100>). NV12 needs a YUV→RGB
  shader (sample Y and UV planes). This is advanced; a pragmatic middle ground is HW
  decode + one `write_texture` of NV12 planes (1.5 bytes/px instead of 4) and convert in
  a shader.
- **Present at video frame rate**, decode ahead into a small bounded queue (3–5 frames),
  drop frames if behind, sync to the audio clock. Pause decode when the tab is hidden.
- Thumbnails/poster frames: seek to a keyframe and decode one frame on open; don't start
  the full pipeline until play.
- Audio: decode with `symphonia` (<https://github.com/pdeljanov/Symphonia>) streaming
  (never decode whole files into memory), output with `cpal`/`rodio`; waveform overviews
  computed once in a background pass into a min/max-per-bucket array cached per file,
  and drawn at the pane width.

**bEd should verify**: whether video decode is HW-accelerated; CPU usage while playing
1080p; frames uploaded into one reused texture; no decoding while paused/hidden;
waveform computed once off-thread.

---

## 6. 3D models (glTF)

**Techniques**
- Load with `gltf` crate / Bevy's glTF loader on the asset task pool (already async in
  Bevy). Large binary glTF: textures dominate — decode textures off-thread, prefer
  KTX2/Basis (Bevy supports KTX2 with `basis-universal` / `zstd` features) and generate
  or use mips.
- Render to an offscreen target (Bevy `Camera` with `RenderTarget::Image`) only while the
  viewer is visible; set the camera `is_active = false` when hidden or when the model is
  static and the view hasn't changed — re-render only on orbit/zoom or animation.
- Meshopt-compressed (`EXT_meshopt_compression`) and Draco need decoders; report rather
  than hang on unsupported extensions.

**bEd should verify**: the offscreen camera is deactivated when the tab is not visible and
when nothing changes; glTF loading never blocks the main schedule.

---

## 7. Large CSV / tables

**Techniques**
- **Memory-map** (`memmap2`, <https://docs.rs/memmap2>) or read in chunks; build a
  **row-offset index** in a background pass (scan for record boundaries with SIMD —
  `memchr`; `csv-core` handles quoted newlines correctly:
  <https://docs.rs/csv-core>). Show the first screen as soon as the first N rows are
  indexed; continue indexing progressively with a progress indicator.
- **Virtualized rows and columns**: `egui_extras::TableBuilder` with `body.rows(height,
  n, |row| ...)` only builds visible rows (<https://docs.rs/egui_extras>). Parse only
  visible rows from the index on demand (`csv::Reader` over the slice), cache a window of
  parsed rows.
- Column widths: estimate from the first ~1000 rows, not the whole file.
- Sorting/filtering large files: do it in a background job producing a permutation
  array of row indices; Polars (<https://pola.rs>) or Arrow if bEd wants SQL-like
  operations; DuckDB for "query this CSV".
- Truncate very long cells for display; never lay out a 1 MB cell.

**SQLite**: use `rusqlite` with `LIMIT/OFFSET` (or keyset pagination on rowid) for
visible pages only; get row counts via `count(*)` lazily in the background (it can be
slow on big tables); open read-only (`SQLITE_OPEN_READ_ONLY`) and with
`immutable=1`/`mode=ro` URI to avoid locking the user's app database.

**bEd should verify**: opening a 1 GB CSV shows rows in < 100 ms and memory stays
near the index size; scrolling parses only visible rows; SQLite queries are paged and run
off-thread.

---

## 8. Hex viewer

**Techniques**
- `memmap2` the file (or `pread` fixed-size pages into an LRU for files that may change);
  render **only visible rows** (16 bytes each) with `ScrollArea::show_rows`; total height
  = rows × row_height computed arithmetically.
- Format each visible row into a reused `String`/layout job; monospace layout is
  constant-width, so a single galley per row (or per screen) is enough.
- Very large files (> 2^24 rows) exceed f32 scroll precision in egui; implement a
  virtual scroll offset (row index + intra-row offset) rather than relying on pixel
  offsets.
- Search: SIMD `memchr::memmem` over the mmap in a background task.

**bEd should verify**: no full-file read on open; huge files (multi-GB) scroll smoothly
and the scrollbar precision holds at the end of the file.

---

## 9. Fonts viewer

- Parse with `ttf-parser`/`skrifa` (<https://github.com/googlefonts/fontations>) — zero-copy,
  no rasterization until needed. Render the glyph grid virtualized (only visible
  glyphs), rasterize glyphs at display size (`swash` or `skrifa` + `vello_cpu`/
  `tiny-skia`), cache in an atlas. Don't register a previewed font into egui's global
  font definitions per frame (rebuilding egui fonts invalidates the whole font atlas).

---

## 10. Compose / UI previews

**How Android Studio does it**
- Renders `@Preview` composables with **layoutlib**, a host-JVM build of the Android
  framework with a Skia backend; Studio has to compile the module, load classes into a
  render session and execute the composable:
  <https://developer.android.com/develop/ui/compose/tooling/previews>, deep dive:
  <https://proandroiddev.com/inside-android-layoutlib-how-view-and-compose-previews-reach-the-canvas-dc5d7f8ac21c>.
- Performance techniques Studio uses: keep a warm render session/classloader per module
  and re-render only previews whose file changed; render previews lazily as they scroll
  into view in the gallery; "Live Edit"/fast preview compiles only the changed file with
  an in-process compiler daemon rather than a Gradle build; cache rendered images and
  show the stale image while re-rendering. Community reports show cold renders taking
  30–60 s and typing lag when live preview was on, which is what these avoid
  (<https://slack-chats.kotlinlang.org/t/9126461/is-it-normal-for-the-compose-preview-to-take-around-a-minute>).

**Compose Multiplatform / desktop (what bEd likely does)**
- Desktop previews render through Skiko (Skia) on the JVM, offscreen
  (`ImageComposeScene` / `renderComposeScene` into a Skia `Image` → PNG bytes).
- **Compose Hot Reload** (JetBrains, 1.0 in Jan 2026):
  <https://blog.jetbrains.com/kotlin/2026/01/the-journey-to-compose-hot-reload-1-0-0/>,
  <https://github.com/JetBrains/compose-hot-reload>,
  <https://kotlinlang.org/docs/multiplatform/compose-hot-reload.html>. Runs on the
  JetBrains Runtime with DCEVM (`-XX:+AllowEnhancedClassRedefinition`) so changed
  classes (including new methods/fields) are redefined in a running JVM, then the
  composition is re-invalidated, keeping state. The expensive part (JVM start, classpath,
  Compose runtime warm-up) is paid once.

**Techniques for bEd**
- **Keep one warm JVM** (daemon) per project/module instead of spawning per preview;
  communicate over a socket/pipe; send "render preview X at W×H, density D" and get raw
  RGBA or PNG back. JVM start + Compose/Skiko init is seconds; a warm render is tens of ms.
- **Recompile incrementally**: only the changed file's classes (Kotlin compiler daemon or
  Gradle's incremental compilation with configuration cache and the Gradle daemon kept
  alive), then reload via a fresh child classloader for user classes (keeping library
  classloader warm) or DCEVM redefinition on JBR.
- **Render lazily and at display size**: only previews visible in the panel; cache PNGs
  keyed by (preview FQN, source hash of the file + dependency classpath hash, size,
  density, theme); show the last image with a "stale" badge while re-rendering; debounce
  re-renders after typing (e.g. 500 ms after last edit or on save).
- Transfer raw RGBA over shared memory or a pipe rather than PNG encode/decode for
  large previews; upload into a reused texture.
- Cancel superseded renders (newer edit) at the JVM side.

**bEd should verify**: JVM is reused across renders; one edit triggers at most one
recompile and one render per visible preview; no main-thread blocking while waiting for
the JVM; image upload reuses a texture.

---

## 11. Terminal

**How fast terminals do it**
- Ghostty: separate IO thread (parsing PTY output, SIMD scanning for control sequences)
  and renderer thread drawing at a steady frame rate from the terminal state:
  <https://mitchellh.com/writing/ghostty-and-useful-zig-patterns>,
  <https://mitchellh.com/writing/ghostty-devlog-006>, <https://ghostty.org/docs/about>.
- Alacritty: glyph atlas on the GPU, one instanced draw for the grid, damage tracking to
  redraw only changed lines: <https://github.com/alacritty/alacritty>.
- Zed's terminal (alacritty_terminal) fixed scroll performance with long lines in Dec
  2025: <https://zed.dev/blog/quality-week-december-2025>.

**Techniques for bEd (rio-vt)**
- Parse PTY output on a reader thread into the grid; the UI thread only snapshots the
  visible grid (rows × cols) when **damaged** and when a frame is due — never per byte.
  Coalesce output: during `cat bigfile` or a Gradle build, render at most once per frame
  (or less, ~30 Hz when output is streaming and the terminal is not focused).
- Build the visible grid into one egui mesh / layout job per changed row, cache rows by
  (content, style) hash; keep a glyph atlas (egui's font atlas works for monospace; avoid
  per-cell `ui.label`).
- Scrollback: ring buffer of rows; only visible rows touched; search scrollback off-thread.
- Cursor blink via `request_repaint_after(500 ms)`, only when focused.
- Hidden terminal tabs keep parsing (state must stay current) but never render.

**bEd should verify**: CPU while a build spews output in a background terminal tab; that
render rate is capped; no per-cell widget allocation; idle terminal = no repaints except
blink.

---

## Checklist for bEd viewers (ranked)

1. Every viewer: decode/parse on a worker, placeholder with known dimensions in the
   first frame, no work while the tab is hidden, textures freed on close, LRU budget.
2. Images: upload at display size (JPEG scaled decode, `fast_image_resize`), tile huge
   images, animated formats stream frames into one reused texture and repaint at frame
   delay only while visible.
3. Compose previews: one warm JVM, incremental compile + classloader reload (or Hot
   Reload/DCEVM on JBR), render only visible previews, cache by source hash, show stale
   image while re-rendering, cancel superseded renders.
4. Markdown: block-level cache of parsed blocks and laid-out galleys with source ranges,
   virtualized by block, lazy code highlighting and images, range-based scroll sync.
5. Terminal: damage-driven, frame-capped rendering from a reader-thread grid; cached rows;
   no per-cell widgets.
6. CSV/hex/SQLite: mmap or paged reads, background row index, virtualized rows, paged SQL
   queries, read-only DB open.
7. SVG: shared fontdb, cached `usvg::Tree`, rasterize at display scale off-thread, custom
   loader keyed by size.
8. Video/audio: hardware decode, bounded decode-ahead queue, NV12 upload + shader
   conversion (zero-copy D3D11→D3D12→wgpu later), streaming audio decode, cached waveform.
9. glTF: offscreen camera inactive when hidden or static.
10. Fonts: zero-copy parse, virtualized glyph grid, never rebuild egui's global fonts for
    a preview.
