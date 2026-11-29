# How fast modern editors and terminals render

Survey for bEd's performance overhaul: how each renders text and UI, what it
caches, what runs off the main thread, and how it handles input latency and
idle. Where a detail is from source code or the project's own writing it is
linked; unlinked statements are general knowledge of the codebases and should
be re-verified before relying on them.

## Zed (GPUI)

**Rendering.** Immediate-mode-style element tree each frame produces a `Scene`
of a handful of primitive kinds — quads (rounded, bordered, SDF in the fragment
shader), shadows (closed-form erf blur), underlines, monochrome sprites
(glyphs, tinted icons), polychrome sprites (emoji, images), paths. Each kind has
its own shader and is drawn **instanced** from a unit quad; layers order
overlays ([Zed: 120 FPS UI](https://zed.dev/blog/videogame)). Backends: Metal on
macOS; **DirectX 11 + DirectWrite on Windows** (chosen over Vulkan because
Vulkan failed on many user machines; also lower memory; Direct2D was dropped
because RenderDoc can't capture it)
([Windows progress report](https://zed.dev/blog/windows-progress-report),
[zed.dev/windows](https://zed.dev/windows)); Linux moved from Blade to **wgpu**
in Feb 2026 (PR #46758, ~20 % CPU improvement reported)
([commit](https://git.secluded.site/zed/commit/af8ea0d6c26192c45f44f473c0d4a7d6f72ed018)).

**Text.** Platform shaping (CoreText / DirectWrite / cosmic-text-ish on Linux),
alpha-only rasterization, up to 16 subpixel variants, `etagere` atlas, colour
applied in shader. `LineLayoutCache` per window: layouts hit if used in the
**current or previous frame**, keyed optionally by content hash, wrap
boundaries stored with the unwrapped layout
([line_layout.rs](https://docs.rs/crate/gpui/0.2.2/source/src/text_system/line_layout.rs)).

**Data structures.** `SumTree` (a B+-tree with monoid summaries) underlies the
rope, the display map stack (inlays → folds → tabs → wraps → blocks), the
multi-buffer and the project file tree. Every coordinate conversion
(offset↔point↔display row) is O(log n). Buffers are CRDT-based so snapshots
are cheap clones that background threads can read.

**Off main thread.** Soft-wrap computation (`WrapMap` on a background
executor, with an interim stale layout), tree-sitter parsing (sync parse with a
short timeout, falling back to a background parse), syntax highlighting queries,
LSP I/O, git diff, file scanning, search, buffer snapshots for language
servers. The main thread only lays out the visible rows.

**Latency / idle.** Frames are requested on demand (`cx.notify()`), not
continuously. On macOS they found that blocking presentation
(`presentsWithTransaction` + `waitUntilCompleted`) caused jank, switched to
triple-buffered instance buffers, present-before-commit, and keep presenting for
**1 s after the last input** so ProMotion doesn't down-clock the display and
drop the first frames of a cursor move ([Zed: 120fps](https://zed.dev/blog/120fps)).
Built-in frame-time measurement ([dev docs](https://zed.dev/docs/development.html)).
Independent typometer runs found Zed not clearly faster than Sublime
([Sublime forum](https://forum.sublimetext.com/t/zed-is-faster-than-sublime-text4/67482?page=2)) —
fast rendering does not automatically mean low input-to-photon latency.

## Lapce / Floem

Floem is a reactive (signals-based) retained view tree; only views whose
signals changed are re-laid/repainted. Renderers: Vello (default, wgpu compute),
Vger (instanced SDF-ish 2D), Skia, tiny-skia CPU fallback
([floem renderer](https://docs.rs/crate/floem/latest/source/src/renderer.rs),
[deepwiki](https://deepwiki.com/lapce/floem/4.3-rendering-backends)). Text moved
from cosmic-text to **Parley** ([floem text](https://lapce.dev/floem/src/floem_renderer/text/mod.rs.html)).
Lapce runs a separate "proxy" process for LSP, plugins (WASI) and file I/O, and
uses a rope (`lapce-xi-rope`) with tree-sitter highlighting off the UI thread.
Lesson: retained/reactive invalidation means idle frames cost ~nothing.

## Helix

Terminal UI (crossterm), so rendering is a cell buffer diffed against the
previous frame and only changed cells are written (tui-rs model). Ropey rope,
tree-sitter for highlights and text objects, async LSP via tokio. Not a GPU
story, but the cell-buffer diff is exactly the damage-tracking idea.

## Warp

Rust + Metal, own UI framework; the renderer only needs rectangles, images and
glyphs from an atlas, and porting to another GPU API was estimated at under 250
lines of shader ([How Warp works](https://www.warp.dev/blog/how-warp-works),
[styled rectangles](https://www.warp.dev/blog/how-to-draw-styled-rectangles-using-the-gpu-and-metal)).
Glyph atlas with subpixel-positioned variants and kerning-aware placement
([Warp text rendering](https://warp.dev/blog/adventures-text-rendering-kerning-glyph-atlases)).
Reports >60 fps of terminal text at 4K.

## Sublime Text 4

Custom C++ UI toolkit, historically Skia/Cairo software rendering; ST4 added a
fully hardware-accelerated **OpenGL** renderer, "faster at 4k/8k with hardware
acceleration than at 1080p without", within 16 ms at 60 Hz
([Sublime blog April 2021](https://www.sublimetext.com/blog/articles/2021/04),
[GPU rendering docs](https://www.sublimetext.com/docs/gpu_rendering.html)). GPU
rendering is on by default on macOS, off on Windows/Linux
([May 2021](https://www.sublimetext.com/blog/articles/2021/05)); some Windows
users see higher CPU with OpenGL. Syntax highlighting (sublime-syntax, custom
regex engine) and indexing run on background threads; only visible regions
are re-rendered. Lesson: a well-engineered CPU path with good caching was
already fast; GPU is about scaling to large DPI, not about raw latency.

## Alacritty

OpenGL (GLSL3 and GLES2 renderers). Glyph cache keyed by font/size/char,
rasterized via crossfont (DirectWrite/CoreText/FreeType), packed into atlases;
**new atlas page when full**; batched instanced cell rendering; a
`DamageTracker` turns per-line terminal damage into rects and, where the
platform supports it, swap-with-damage
([renderer](https://docs.rs/crate/alacritty/0.17.0/source/src/renderer/text/glsl3.rs),
[atlas](https://docs.rs/crate/alacritty/0.17.0/source/src/renderer/text/atlas.rs),
[damage](https://docs.rs/crate/alacritty/0.17.0/source/src/display/damage.rs)).
PTY reading on its own thread; the terminal grid is behind a mutex that the
render thread locks briefly per frame. Redraws only on PTY output or input.

## Ghostty

Zig. One renderer per build (Metal on macOS, OpenGL 4.3 elsewhere) unified
behind a generic renderer layer; **dedicated render thread** and separate I/O
thread; grayscale A8 and colour RGBA atlases; glyph constraint/fitting work done
once at rasterization, not per frame
([ghostty](https://github.com/ghostty-org/ghostty),
[deepwiki](https://deepwiki.com/ghostty-org/ghostty)). Rebuilds the per-cell
GPU buffers only for dirty rows; frame pacing via CVDisplayLink on macOS.

## WezTerm

Rust; OpenGL (glium) or WebGPU (wgpu) front ends; HarfBuzz shaping with an LRU
**shape cache** keyed by text run + attributes, LRU line-to-quads caches, glyph
atlas that is grown and fully re-rendered when it overflows (a known hitch).
Lesson: cache shaped runs and generated quads per line, not just glyphs.

## Rio (and rio-vt, which bEd uses)

Rio's renderer, **sugarloaf**, targets wgpu plus a native Metal path. Recent
versions draw per-instance quads with underline styles, clip rects and colour
space conversion (sRGB / Display P3 / Rec.2020) in the shader
([sugarloaf renderer.metal](https://docs.rs/crate/sugarloaf/0.5.14/source/src/renderer/renderer.metal)),
and have a grid renderer modeled on Ghostty's with a 2048² starting atlas,
separate A8 and RGBA atlases
([sugarloaf grid/metal.rs](https://docs.rs/crate/sugarloaf/0.4.3/source/src/grid/metal.rs),
[grid/webgpu.rs](https://docs.rs/crate/sugarloaf/0.4.6/source/src/grid/webgpu.rs)).
bEd only takes `rio-vt` (the VT parser/grid), so the sugarloaf grid renderer is
the most directly portable reference for bEd's terminal view — same grid model,
wgpu backend.

## Neovide (Neovim GUI)

Rust + Skia (GL/Metal/D3D backends). Receives Neovim's `ext_linegrid` redraw
events over msgpack RPC on a separate thread; keeps per-grid line caches
(rendered lines as Skia pictures) and re-renders only changed lines; smooth
scrolling and cursor animation are done in the GUI by translating cached lines,
not re-rendering them. Lesson: decouple "model updated" from "frame drawn"; let
animation reuse cached line images.

## VS Code (the modern parts)

- **Viewport-only DOM**: the editor creates DOM only for visible lines and
  recycles line elements on scroll.
- **Piece table** text buffer (2018 rewrite) with line-start caches —
  load/memory improvements for large files
  ([VS Code text buffer blog](https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation)).
- **Tokenization off the renderer thread**: async TextMate tokenization on a
  web worker since 1.76, user-enableable via
  `editor.experimental.asyncTokenization` in 1.81
  ([1.81 notes](https://code.visualstudio.com/updates/v1_81)); earlier,
  tokenization was time-sliced (process a chunk, yield) and binary-encoded
  tokens (two u32 per token) cut memory
  ([syntax highlighting optimizations](https://code.visualstudio.com/blogs/2017/02/08/syntax-highlighting-optimizations)).
- **Terminal**: xterm.js canvas renderer with an ASCII ImageBitmap atlas
  (5–45× faster than DOM) ([2017 blog](https://code.visualstudio.com/blogs/2017/10/03/terminal-renderer)),
  then the WebGL renderer: glyph atlas, instanced cell quads, multiple atlas
  pages with immutable large pages to avoid re-uploads
  ([xterm.js 5.1](https://github.com/xtermjs/xterm.js/discussions/4334),
  [GlyphRenderer.ts](https://cdn.jsdelivr.net/npm/xterm-addon-webgl@0.16.0/src/GlyphRenderer.ts)).
- Extension host and language servers in separate processes.

## JetBrains Fleet

Fleet's UI ("Noria") is a Kotlin/Skia-based reactive framework with a
distributed backend; little public detail on rendering beyond Skia, and Fleet
has been de-emphasized by JetBrains. Not a useful reference.

## Cross-cutting patterns

| Pattern | Who |
| --- | --- |
| Alpha glyph atlas + instanced quads, colour in shader | Zed, Warp, Alacritty, Ghostty, WezTerm, Rio, xterm.js |
| Multiple atlas pages instead of regrow+reupload | Alacritty, xterm.js, Ghostty/sugarloaf |
| Cache shaped/laid-out lines across ≥2 frames | Zed, WezTerm, Neovide |
| Damage tracking (only dirty rows rebuilt/uploaded) | Alacritty, Ghostty, Helix, Neovide |
| Tokenize/parse/wrap off the UI thread, show stale results meanwhile | Zed, VS Code, Lapce, Sublime |
| B-tree/rope with summaries; O(log n) coordinate mapping | Zed (SumTree), Lapce/Helix (ropes), VS Code (piece table) |
| Draw only on change; idle = zero frames | All of them |
| Keep presenting briefly after input to avoid display down-clocking | Zed |

## Lessons for bEd (ranked)

1. **Draw only when something changed, and measure idle.** bEd already
   switches `WinitSettings` between desktop/reactive modes
   (`bed/visuals/effects.rs`, `bedtime-ui/src/latency.rs`). Verify that an idle
   window does zero egui passes and zero presents (PresentMon). Every animation
   must schedule exactly its next frame, not force continuous mode.
2. **Cache text layout across frames, keyed by content hash.** Two-frame
   retention (Zed) or explicit per-line caches (WezTerm/Neovide) instead of
   epaint's one-frame retention; invalidate on atlas generation. Cheapest big
   win (see `text-rendering.md`, options A/B).
3. **Damage-tracked terminal rendering.** rio-vt already reports dirty lines;
   rebuild galleys/instances only for those rows (Alacritty, Ghostty). Port the
   sugarloaf/Ghostty grid renderer pattern into a bevy_egui paint callback.
4. **Instanced glyph renderer for the editor text area** (Zed/Warp model) via
   `EguiBevyPaintCallbackImpl`: removes per-frame tessellation and vertex
   upload, which dominate frames with lots of code on screen.
5. **Move tokenization/highlighting, soft-wrap and diagnostics layout off the
   frame.** Compute on a background task against a snapshot; the frame uses the
   latest finished result (stale highlights for one frame are acceptable — Zed
   and VS Code do it).
6. **O(log n) coordinate mapping.** Rope + summary tree for line/byte/UTF-16
   (LSP) conversions and fold/inlay/wrap display maps, so scrolling a 100k-line
   file costs the same as a 100-line one.
7. **Multiple fixed atlas pages, no full resets.** Avoid epaint's
   grow-and-reupload and 80 %-full reset hitch.
8. **Frame pacing details**: present promptly after input, don't block the main
   thread on GPU completion, keep swapchain latency at 1–2 frames (see
   `gpu-cpu-bottlenecks.md`).
9. **Measure input-to-photon latency**, not just frame time — Zed's example shows
   a fast renderer can still lose to Sublime on typometer.
