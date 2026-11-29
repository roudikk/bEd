# bEd's structure and performance: what the measurements say

This is the codebase side of the performance work. The research docs beside
it cover Bevy, egui, text rendering, other editors, LSP and viewers. This one
covers how bEd spends a frame, which structural habits caused the hot spots
found (`benchmarks.md`), how bEd's egui use measures against the checklist in
`ui-toolkit.md`, and what to change next, project structure included.

## 1. Where a frame goes now

Debug build (`opt-level = 1`). `tools/perf.py` on omorfia-copy, with
ChatViewModel.kt open beside the file tree, idle frame:

| Part | ms | Notes |
|---|---|---|
| Whole update (`First` to `Last`) | ~2.2–2.4 | 5.3 before this work |
| UI pass (`bedtime_ui::runtime::draw`) | ~1.0–1.1 | 4.0 before |
| editor panel | ~0.5 | 2.7 before |
| file tree panel | ~0.2 | |
| title bar, status bar, tab bars | ~0.2 | title bar alone was 0.37 |
| `bevy_egui::process_output_system` (tessellation) | ~0.2–0.6 | grows with shape count |
| every other system (~25 measured, hundreds in all) | ~0.8 | none above 0.1 ms |

Left alone with an editor focused, bEd now draws only when the caret blinks
(~3 frames a second, 0–3% of a core). Before, it drew at the display's rate
(100% of a core).

What remains is spread thin. No single system or panel stands out, the
single-threaded executor's per-system overhead is a fixed cost, and the
editor's painting is mostly unavoidable glyph work.

## 2. Structural habits behind the hot spots

Every hot spot found had one of four causes. Each is a habit the
structure makes easy, so each comes with a rule.

### 2.1 Panels pull their whole state every frame

The editor panel's `draw` (`editor/panel.rs`) copies settings, diagnostics,
bookmarks, inlay hints, baselines and the syntax palette into the
`EditorView` on every frame. Then `EditorView::show` works out what changed.
That is cheap only while each step is cheap. Two steps weren't:

- The runnables search ran every frame whenever none had been found
  (step 2 in `benchmarks.md`).
- The text was copied every frame for import folding (step 3).

**Rule:** anything derived from the document is keyed by what it's derived
from. Use the revision, or better the rope root's identity
(`TextBuffer::ptr_eq`, which is free), plus the inputs' identities (`Arc`
pointers). Compute it on change, never on a frame. The pattern now exists in
`MinimapCache`, `LineCache`, `doc_measured` and the runnables key. New
features should copy it rather than invent a per-feature "dirty" flag.

### 2.2 Many features analyse the whole text on each edit, each on its own

On each keystroke, independently:

| Feature | Work per revision |
|---|---|
| doc blocks (`docs::blocks_in`) | `to_string()` + scan |
| conflicts | `to_string()` + scan for `<<<<<<<` |
| rainbow brackets | `to_string()` + bracket scan |
| runnables + implementables | `to_string()` + two line scans (now throttled) |
| minimap search marks | `to_string()` + `match_indices` |
| LSP sync | incremental (good); full text only on open |
| local history | reads only on save transitions (good) |

Each is cheap for 52 KB, but they add up: about 1–2 ms per keystroke in this
debug build before steps 11–12, and they grow linearly with the file. They
also duplicate what tree-sitter already knows: doc blocks, brackets and
runnable functions are all syntax.

**Proposal: one `DocumentFacts` per (document, revision).** It would be
computed once, off the UI thread, from the rope and the tree-sitter
`Observation`. It holds the doc-comment blocks, bracket pairs and depths,
conflict markers, runnable and implementable declarations, and the import
range. Features read it by `Arc` and stop scanning text themselves. It
belongs in bedtime-code next to `syntax::documents`, which already runs
analysis per revision on a worker. This is the one structural change worth
making. It takes typing cost out of the UI thread altogether and gives
every feature the same, correct view of the code. Today the runnables use
text heuristics while the highlights use tree-sitter.

### 2.3 Rope APIs that invite `to_string()`

`TextBuffer` is a good rope (`Arc` nodes, O(1) clone, identity
comparison). But most consumers want a `&str`, so they call `to_string()`.
`grep` shows about 30 such sites in bedtime-code alone. Two additions would
remove most of them:

- `TextBuffer::chunks(range)`: an iterator of `&str` pieces, for scanners.
- `TextBuffer::find(range, needle)` and `match_indices`: search without
  flattening.

Until then, the rule is: never `to_string()` a whole document in a draw
function. Do it in a per-revision cache or on a worker.

### 2.4 Work hidden inside "just drawing"

The other half of the hot spots were costs in the UI layer, invisible until
the UI pass was split into timed scopes:

- Menus resolved every item each frame (step 6).
- Rounded clipping did exact geometry for every shape (step 7).
- The minimap issued thousands of shapes (step 8).
- Whitespace marking copied every row (step 10).

**Rule:** keep `bedtime_ui::perf::scope` around new panels and their
phases. `python tools/perf.py idle` takes a minute and points straight at
the part to fix. A panel that costs more than ~0.2 ms on an idle frame
(debug build) deserves a look.

## 3. Does the crate structure block optimisations?

No. The crates are cut along features (code, git, search, terminal,
viewers), on a framework (bedtime-workbench) and a UI layer (bedtime-ui).
None of the hot spots crossed a crate boundary, and nothing found needed a
crate merged or split. Specifically:

- **Shared caches across components** fit the existing seams. Document
  facts (2.2) live with the documents' syntax analysis in bedtime-code, and
  every editor feature is in that crate. The minimap, line and doc caches
  are per `EditorView`, which is right: each view has its own viewport.
- **The UI pass is one exclusive system** (`runtime::draw` with
  `&mut World`). That rules out parallel panel drawing, but egui is
  single-threaded anyway. The cost of a frame is in what panels do, not in
  how they're scheduled. The single-threaded executor bEd chose
  (`latency.rs`) measured better than the multi-threaded one.
- **Background work** already has its own channel (`ManagedWork`, `UiWaker`
  for results). LSP servers parse JSON on a worker per server and sync text
  incrementally, as the research recommends.

What would pay off structurally, in order:

1. `DocumentFacts` (2.2), computed off-thread per revision.
2. Rope chunk APIs (2.3).
3. A retained text renderer for the editor and terminal grids (section 5).
   It would be a new module in bedtime-ui (`code_text`?) used by
   bedtime-code and bedtime-terminal. No re-layering is needed.

## 4. egui usage audit (against `ui-toolkit.md` §4)

| Checklist item | bEd | Notes |
|---|---|---|
| No needless repaints | **fixed** | The pacing bug (step 1) was the big one. `BED_REPAINT_CAUSES=1` shows only the caret, rainbow (2 s after input) and spinners while idle. |
| Off-thread producers wake via the event loop | yes | `UiWaker`, and now `WakeTimer` for delayed repaints |
| No `LayoutJob` holding a whole file | yes | The editor lays out visible lines only (`Geometry::line`) |
| Highlighted lines cached | **added** | `LineCache` (step 9); egui's own galley cache already covered idle frames |
| Zoom snaps to discrete sizes | partly | Steps of the font size, but every zoom step re-rasterises all glyphs (`zoom` worst frame ~20 ms) |
| `set_fonts` only on change | yes | `runtime.rs` compares the wanted family first |
| `max_texture_side` from device limits | no | bevy_egui leaves it at 2048; the atlas then rebuilds at 80% full |
| Long lists virtualised | yes | Tree, git, search, usages, todos, tables use `show_rows`/`show_viewport` |
| No `get_temp::<BigType>` per frame | mostly | 14 uses, all small types |
| Heavy static geometry cached as meshes | **fixed** | The minimap was the case (step 8) |
| Off-screen painting skipped | yes | Rows outside the viewport aren't laid out |
| Textures created once | yes | Image and icon caches keep `TextureHandle`s |
| `EguiPrimaryContextPass` UI only | yes | bEd draws from its own `UiSystems::Draw` |
| Font atlas partial updates not per texel | **fixed** | Step 5 (vendored bevy_egui) |
| Whole atlas re-uploaded on any glyph added | no | Needs a render-world sub-rect upload path (section 5) |

## 5. Text rendering: what to do next

`text-rendering.md` ranks the options. The measurements narrow them:

- **Idle and scroll are no longer text-bound.** With the line cache, an
  idle frame lays out no line. egui's galley cache already made that cheap,
  so option B (a bEd-side galley cache) is done in effect.
- **Typing pays for re-laying out the changed rows**, ~0.2 ms (`editor:
  lines laid out` with kotlin-lsp on). Keying lines by content instead of by
  text identity would cut that to the edited row. That is a contained change
  to `LineCache` (key on the row's text hash and its spans).
- **Zoom and first open pay for rasterising glyphs**, a ~20 ms worst frame,
  and for re-uploading the whole atlas. These are the costs a bEd-owned glyph
  atlas fixes. Option A (vendor epaint: keep galleys two frames, start the
  atlas tall, expose an atlas generation) is the cheap half. Option C (an
  instanced-glyph renderer through bevy_egui's paint callback, terminal
  first) is the full fix, and the one modern editors use (Zed, Alacritty,
  Ghostty, Rio).
- **Tessellation** (`process_output_system`, 0.2–0.6 ms a frame) also falls
  to option C for text-heavy panels. Each glyph is 4 vertices rebuilt and
  re-uploaded every painted frame.

Recommended order: A (small, removes the zoom/atlas hitches), then C for the
terminal, then C for the editor. Measure each with `tools/perf.py zoom open
typing`.

## 6. Not yet done, measured

| Where | Cost now | Idea |
|---|---|---|
| Doc comment heights while a long line scrolls sideways | ~1.2–1.5 ms a frame while typing past the right edge (`typing`) | Their width follows the view's right edge; wrap docs at the view's width instead, or quantise the width |
| Rows re-laid out per keystroke | ~0.2–0.7 ms | `LineCache` keyed by row content (5) |
| Per-revision text scans | ~0.5–1 ms a keystroke | `DocumentFacts` (2.2) |
| Tessellation | 0.2–0.6 ms a frame | Fewer shapes; option C |
| First frame of a file and zoom steps | 14–20 ms worst frame | Option A, then C |
| Present mode and frame latency | not measured | A/B `desired_maximum_frame_latency = 1` with `tools/latency.swift` (macOS) or a typometer (`gpu-cpu-bottlenecks.md`) |
| kotlin-lsp's first completion | 2.7 s | Server side (first request warm-up); check bEd sends `$/cancelRequest` for superseded completions (`lsp-and-ide-architecture.md`) |
