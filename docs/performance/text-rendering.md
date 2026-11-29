# Text rendering: modern techniques and what fits bEd

Research notes for the performance overhaul. bEd draws everything through
Bevy 0.20.1 + bevy_egui 0.43.1 + egui/epaint 0.36.2. Sources are linked
inline; statements about epaint are from the 0.36.2 crate source in the cargo
registry (`epaint-0.36.2/src/text/*`, `src/texture_atlas.rs`).

## 1. What egui/epaint 0.36.2 actually does today

This is newer than most write-ups assume. **egui is no longer on ab_glyph.**

| Stage | epaint 0.36.2 |
| --- | --- |
| Font parsing / outlines | `skrifa` 0.44 (fontations) — switched from ab_glyph in egui 0.34 ([release notes](https://newreleases.io/project/github/emilk/egui/release/0.34.0), PRs [#7694](https://github.com/emilk/egui/pull/7694), #7859) |
| Hinting | skrifa `HintingInstance` (autohinter / TrueType hinting), on by default via `TextOptions::font_hinting` |
| Rasterization | `vello_cpu` 0.1 renders each glyph outline into a small pixmap (`font.rs`, `vello_cpu::RenderContext::new(w,h)` per glyph) |
| Shaping | `harfrust` 0.12 (HarfBuzz port) with a cached `ShaperData` per face and a recycled `UnicodeBuffer` (`fonts.rs`) — PR [#8031](https://github.com/emilk/egui/pull/8031) line of work |
| Subpixel positioning | 4 horizontal bins per glyph (`font.rs` "Bin for subpixel positioning"); CJK skips binning to save atlas space |
| Atlas | **One** `TextureAtlas`, width = `max_texture_side` capped at 16384, starts 32 px tall and grows. Shelf (row) packer, 1 px padding, no eviction |
| Atlas upload | `take_delta()` uploads only the dirty rect — **but every height growth marks the whole image dirty → full re-upload**; on overflow it restarts at 1/3 height and flags a recreate |
| Atlas reset | `Fonts::begin_pass`: if `fill_ratio() > 0.8` **or any `TextOptions` changed (incl. DPI)**, the whole `FontsImpl` and galley cache are rebuilt → every glyph re-rasterized, full atlas re-upload, every galley re-laid |
| Layout cache | `GalleyCache`: `IntMap<u64, CachedGalley>` keyed by `hash((LayoutJob, pixels_per_point))`. Big multi-paragraph jobs are split by `\n` and cached per paragraph |
| Cache eviction | `flush_cache()` once per frame keeps **only entries used this frame** — a galley not requested for one frame is gone |
| Tessellation | Each glyph becomes 4 `epaint::Vertex` (pos 8 B + uv 8 B + color 4 B) + 6 `u32` indices ≈ 104 B/glyph, re-generated from galleys **every painted frame** |
| GPU | bevy_egui rebuilds a single vertex/index buffer every frame (`render/systems.rs`: `vertex_data.clear()` … `write_buffer`), one draw per clip rect/texture |

Status of the parley migration: the draft PR [#5784 "Render text with
Parley"](https://github.com/emilk/egui/pull/5784) is still open/WIP (last push
June 2025, last comment Nov 2025). Its author says Parley wants "a full
rectangle to arrange text inside", which doesn't match egui, and the plan is now
to use **skrifa + HarfRust + a rasterizer directly** — which is what 0.34–0.36
shipped. Don't wait for a parley-based egui; the fontations stack *is* egui's
direction.

Consequences for bEd:

1. Shaping/rasterization quality is already modern (skrifa hinting, harfrust
   shaping). The remaining cost is **structural**: per-frame hashing of every
   `LayoutJob`, per-frame tessellation of every glyph, per-frame full vertex
   buffer upload, one-frame cache retention, and a "nuke everything" atlas
   reset.
2. `GalleyCache` hashes the whole `LayoutJob` (text + all sections + format)
   each frame for every label. For bEd's editor (`bedtime-code/src/editor/layout.rs`
   lays out one `LayoutJob::simple` per visible line) this is O(visible chars)
   hashing per frame even when nothing changed — cheap per line, but it adds up
   with many panels.
3. Hiding a panel for a frame (tab switch, collapsed tree) evicts its galleys,
   so switching back re-shapes everything.
4. bEd's terminal (`bedtime-terminal/src/view.rs`) already retains per-row
   galleys and notes (line ~1095) that "galleys contain ephemeral atlas UVs" and
   epaint gives no public signal when the atlas is rebuilt — this is the main
   hazard for any galley retention outside egui's cache.

## 2. The technique landscape

### 2.1 CPU-rasterized glyph atlas + instanced quads (the industry default)

What Zed, Alacritty, Ghostty, WezTerm, Warp, Rio/sugarloaf, xterm.js WebGL and
glyphon all do.

- Rasterize each `(font, glyph id, size, subpixel bin, [weight/variation])`
  once on the CPU into an alpha (A8/R8) atlas; colour emoji into a separate
  RGBA atlas. Zed: "the OS rasterizes only the alpha channel… up to 16
  subpixel-position variants per glyph", packed with `etagere`, colored in the
  fragment shader by multiplying the alpha by the instance colour
  ([Zed blog](https://zed.dev/blog/videogame)).
- Draw each glyph as an **instance** (≈16–32 bytes: screen pos, atlas rect,
  colour) expanded from a unit quad in the vertex shader. One instanced draw per
  atlas page per layer.
- Multiple atlas pages instead of one growing texture. xterm.js 5.1 moved from a
  single 1024² atlas to multiple pages and keeps pages ≥1024² **immutable** so a
  big texture is never uploaded twice ([xterm.js 5.1](https://github.com/xtermjs/xterm.js/discussions/4334)).
  Alacritty opens a new atlas when the current one fills
  ([alacritty atlas.rs](https://docs.rs/crate/alacritty/0.17.0/source/src/renderer/text/atlas.rs)).
- Eviction: glyphon keeps glyphs used since the last `trim()` (frame-level LRU)
  ([glyphon](https://github.com/grovesNL/glyphon)); Ghostty/sugarloaf start at a
  2048² atlas and grow/reset per page.
- Subpixel bins: 4 horizontal (egui), up to 16 (Zed: 4×4). Vertical binning is
  pointless if baselines are pixel-snapped.

Cost: tiny per-frame CPU (memcpy of instances), minimal GPU. This is the right
answer for a code editor and terminal.

### 2.2 SDF / MSDF

Single-channel SDF or multi-channel MSDF (Chlumský's msdfgen) atlases let one
bitmap serve every size, ideal for zooming/3D. For UI text at 11–14 px they are
**worse** than hinted coverage bitmaps: corners round off, no hinting, stems
look soft, and LCD-style crispness is impossible. Use for diagram canvases or
the zoomed minimap at most; not for the editor.

### 2.3 GPU curve rendering (no atlas)

- **Slug** (Eric Lengyel): per-pixel coverage from quadratic Béziers in the
  fragment shader with band acceleration. The patent was dedicated to the public
  domain on 17 March 2026 ([Hackaday](https://hackaday.com/2026/03/20/slug-algorithm-for-on-gpu-rendering-of-fonts-with-bezier-curves-now-in-public-domain),
  [Lengyel](https://terathon.com/blog/decade-slug.html)).
  **HarfBuzz 14.0 (April 2026) ships `libharfbuzz-gpu` implementing Slug** with
  GLSL/HLSL/WGSL/MSL shaders, still experimental in 14.3.1
  ([Phoronix](https://phoronix.com/news/harfbuzz-14.0-released),
  [hb-gpu docs](https://harfbuzz.github.io/harfbuzz-hb-gpu.html)).
- **"GPU text rendering with vector textures"** (Will Dobbie, 2016): curves in a
  grid texture, coverage computed in the fragment shader. Precursor of the same
  idea.
- **Pathfinder** (Mozilla, Patrick Walton): tiled CPU/GPU vector renderer;
  unmaintained, superseded by Vello in the Rust ecosystem.
- **Vello** (compute shaders: flatten → bin → coarse → fine rasterize). Great
  for complex vector scenes; requires compute and has higher fixed GPU cost.
  **vello_hybrid** does path processing on the CPU and fine rasterization on the
  GPU via wgpu (sparse strips); README: "not yet suitable for production"
  ([vello_hybrid](https://skia.googlesource.com/external/github.com/linebender/vello/+/bf5b0f968356bec23fefe76e715e2f91502893eb/sparse_strips/vello_hybrid/README.md)).
  Linebender is building **glifo**, a glyph render/cache crate in the vello repo,
  experimental ([glifo](https://docs.rs/crate/glifo/0.1.0)).
- **vello_cpu**: the CPU sparse-strip renderer that epaint already uses to
  rasterize glyphs.

Curve rendering wins at arbitrary scale/rotation and kills atlas management.
It loses on small hinted UI text (no hinting, more fragment ALU per pixel, MSAA
-ish quality differences) and adds per-glyph GPU data. Not worth it for bEd's
editor; worth watching for diagram/zoom surfaces.

### 2.4 Subpixel (LCD/ClearType) AA and gamma

- LCD AA triples horizontal resolution using RGB subpixels; needs a 3-channel
  coverage atlas, per-channel blending (dual-source blending or blending against
  a known opaque background), and breaks on transparency, rotation, and OLED
  (non-RGB-stripe) panels. macOS dropped it in 10.14; Zed/GPUI uses grayscale;
  Windows Terminal/ClearType still use it. On high-DPI (≥150 %) the benefit
  mostly disappears. Recommendation: **skip LCD AA**; grayscale + hinting.
- Gamma: coverage should be blended in linear space, but grayscale text blended
  linearly looks thin (light-on-dark too bold, dark-on-light too thin). Every
  serious renderer applies a contrast/gamma correction to the coverage value
  (DirectWrite's "enhanced contrast", Skia's gamma LUTs, Zed's
  `gamma_correction` in shaders, egui's `TextOptions`/font tweak). bEd's
  terminal and editor should share one correction so text matches between them.

### 2.5 Shaping and layout caches

- **Shape cache** keyed by `(run text hash, font, size, features)`: WezTerm
  keeps an LRU shape cache; Zed caches shaped lines "per text-font pair, reused
  across frames, evicted when they disappear" ([Zed](https://zed.dev/blog/videogame)).
- **Two-frame line layout cache** (GPUI `LineLayoutCache`): lookups hit if the
  layout was used in the current **or previous** frame; the key can be a
  content hash so a hit doesn't need a contiguous string
  ([gpui line_layout.rs](https://docs.rs/crate/gpui/0.2.2/source/src/text_system/line_layout.rs),
  [per-window cache commit](https://git.secluded.site/zed/commit/a0b52cc69a2dee14e0d3139a8e6132549ab5a71b)).
- Monospace shortcut: for ASCII runs in a monospace font with no ligatures,
  shaping is `advance × n` — Warp/Alacritty skip HarfBuzz for these
  ([Warp](https://warp.dev/blog/adventures-text-rendering-kerning-glyph-atlases)).
  A bEd fast path for pure-ASCII lines without ligature-triggering sequences
  saves most shaping.

## 3. The Rust stack, briefly

| Crate | Role | Fit for bEd |
| --- | --- | --- |
| **skrifa / read-fonts** (fontations) | Font parsing, outlines, hinting, variations | Already in epaint 0.36; use directly for any custom renderer |
| **harfrust** | HarfBuzz-compatible shaping in pure Rust | Already in epaint; reuse |
| **rustybuzz** | Older HarfBuzz port; superseded by harfrust | No |
| **swash** | Shaping + scaling + rasterization, used by cosmic-text | OK but fontations is the ecosystem direction |
| **parley** (+ fontique) | Rich text layout: bidi, line breaking, font fallback, editing | Good for markdown/rich panels; heavy for per-line code text; egui is not adopting it soon |
| **cosmic-text** | Layout + shaping (swash/harfrust) + buffer/editor | Used by glyphon, Bevy's own text; viable for a custom editor renderer |
| **glyphon** | wgpu atlas + prepare/render text renderer on cosmic-text | Closest off-the-shelf "Zed-style" renderer for wgpu; but brings a second font stack |
| **vello / vello_hybrid / vello_cpu** | Vector rendering | vello_cpu already used by epaint for rasterizing; full vello not needed |
| **ab_glyph** | Simple outline rasterizer | What egui *used* to use; obsolete for bEd |
| **fontdue** | Fast simple rasterizer, no hinting | No (no hinting, no shaping) |
| **etagere** | Shelf/bucketed atlas allocator with dealloc | Use for any custom atlas (Zed and glyphon do) |

## 4. Options for bEd, ranked by benefit/cost

### Option A — Fix the cache policy inside the vendored stack (high benefit, low cost)

bEd vendors egui but not epaint. Vendoring epaint (same pattern as
`vendor/egui/BED_PATCHES.md`) unlocks:

1. **Two-frame (or N-frame) galley retention**: change `flush_cache` to keep
   entries with `last_used + K >= generation`. Removes re-layout on tab
   switches/flicker. ~10 lines.
2. **Atlas generation counter** exposed publicly (`Fonts::atlas_generation()`),
   bumped on `begin_pass` recreate. bEd's terminal row cache and any retained
   galleys can then invalidate exactly instead of probing (`atlas_probe` in
   `bedtime-terminal/src/view.rs`).
3. **Avoid full re-uploads on atlas growth**: start the atlas at a realistic
   height (e.g. 2048) instead of 32 px so the first seconds don't re-upload a
   16384-wide texture on every grow; or switch to multiple fixed pages.
4. **Raise the 0.8 recreate threshold / evict instead of reset**: a full font
   reset costs a multi-frame hitch (re-rasterize every visible glyph through
   vello_cpu). An LRU or page-level eviction removes it.
5. **Keep DPI changes from rebuilding everything** where avoidable (moving the
   window between monitors with different scale).

### Option B — bEd-side per-line galley cache keyed by content hash (high benefit, low cost)

Even without touching epaint: in the editor and terminal, keep
`HashMap<(u64 line_hash, style_epoch, wrap_width, ppp, atlas_gen), Arc<Galley>>`
and paint retained galleys with `painter.galley(...)` instead of calling
`layout_job` every frame. The line hash comes from the rope/line content and
the syntax-highlight span version, so unchanged lines cost zero hashing of
text. Only works safely with the atlas generation from A.2 (or the terminal's
existing probe trick).

### Option C — Custom glyph renderer for the editor and terminal grids via `EguiBevyPaintCallbackImpl` (highest benefit, medium-high cost)

bevy_egui 0.43 exposes `EguiBevyPaintCallbackImpl` with `update` / `prepare_render`
/ `render` hooks (`bevy_egui-0.43.1/src/render/mod.rs:469`). Render the code
editor's visible lines and the terminal grid with:

- skrifa + harfrust (already compiled in) for shaping, a bEd-owned glyph cache
  rasterized with skrifa outlines + vello_cpu (or swash), an `etagere` A8 atlas
  with multiple pages and frame-LRU eviction, separate RGBA page for emoji;
- one instance buffer per frame (pos, atlas uv, colour, flags), updated only
  for dirty lines (persistent GPU buffer with per-line slots, like Alacritty's
  damage tracking);
- one instanced draw per page; background rects/selection/cursor as a second
  instanced quad pipeline (SDF rounded rects, Zed-style).

Benefits: no per-frame tessellation, ~4–6× fewer bytes uploaded per glyph,
no galley hashing, atlas under bEd's control, and the terminal stops depending
on epaint's ephemeral UVs. Costs: hit-testing/cursor math must come from bEd's
own layout (the editor already computes positions in `layout.rs`), IME/
accessibility via egui must still be fed, and text must match egui's label
rendering (share font files, hinting and gamma settings). Do the terminal first
— it is a fixed grid and the simplest case (this is what Alacritty, Ghostty,
Rio and xterm.js WebGL do).

### Option D — glyphon or cosmic-text inside the paint callback (medium benefit, medium cost)

Faster to prototype than C, but introduces a second font database/shaper next to
epaint's, doubling font memory and risking metric mismatches with egui labels.
Reasonable as a spike to measure the ceiling before writing C.

### Option E — Upstream contributions (medium benefit, ongoing cost)

Two-frame cache retention, atlas pages/eviction and an atlas-generation API are
generic wins; proposing them upstream keeps the vendored diff small. Track
emilk/egui issues on atlas eviction and PR #5784.

### Option F — GPU curve text (Slug via hb-gpu, vello_hybrid) (low benefit now, high cost)

Only pays off for zoomable canvases (diagram view, minimap at fractional
scale). Revisit when hb-gpu / glifo stabilize.

### Not recommended

- LCD subpixel AA (complexity, OLED/transparency issues, low benefit at HiDPI).
- SDF/MSDF for UI text.
- Replacing egui's font backend wholesale with parley.

## 5. Suggested order

1. Instrument (see `gpu-cpu-bottlenecks.md`): galley cache hit rate,
   `font_atlas_fill_ratio`, atlas upload bytes per frame, tessellated vertex
   count per frame, time in `Fonts::layout_job`.
2. Option A.1–A.3 + B (days, not weeks).
3. Option C for the terminal grid, then the editor text area.
