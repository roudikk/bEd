# bEd performance: benchmark report

Each step below was measured before and after with `tools/perf.py` on
`F:\Documents\omorfia-copy` (a Kotlin Multiplatform app: 3,206 `.kt` files,
22,250 files in all). The file is `feature/chat/.../ChatViewModel.kt` (52 KB),
the project's largest Kotlin source. The build is a debug build with
`opt-level = 1` (`cargo build --features automation`), on Windows 11. Every
number comes from the running app.

## How it's measured

- **Frame log** (`bedtime.frames`, added for this work): each frame's main
  schedule time (`First` to `Last`, which includes the UI pass) and its UI
  pass alone. While a script drives the app it updates every frame, so the
  "idle" scenario is the cost of a frame with nothing new.
- **Scopes** (`bedtime_ui::perf::scope`): named parts of the UI pass, such as
  each panel and the editor's phases, reported as ms per frame.
- **CPU left alone** (`cpu`): the app is paced as for a person
  (`bedtime.pace`). Windows' process times are read over 8–10 s with an
  editor focused, so its caret blinks.
- The accessibility tree that `bedtime.ui` reads is turned off while frames
  are measured. It costs the UI pass, and only scripts and screen readers
  ask for it.
- kotlin-lsp is off in the editor scenarios. Its indexing runs in another
  process and its answers arrive at random times.

Scenarios: `startup`, `open` (dropping the file on the editor), `idle`
(240 frames), `typing` (150 characters on one line), `lines` (5 lines of
code typed), `zoom` (Ctrl+= ×4, Ctrl+− ×4), `scroll` (300 wheel steps),
`tree` (scrolling and hovering the file tree), `search` (Find in Files
for "remember"), `cpu`.

Run: `python tools/perf.py --label NAME [scenario ...]`. Results are
appended to `target/automation/perf.jsonl`.

## Baseline (before any change)

| Scenario | Update median / p95 (ms) | UI pass median (ms) | Other |
|---|---|---|---|
| startup | | | window 0.55 s, tree listed 0.58 s |
| open | 4.77 / 33.4 | 2.73 | shown in 0.13 s |
| idle frame | 5.34 / 6.43 | 3.97 | |
| typing | 8.88 / 14.4 | 6.96 | |
| scroll | 3.93 / 4.60 | 2.90 | |
| tree | 3.89 / 4.17 | 2.88 | |
| search | 3.75 / 4.29 | 2.56 | results settled in 2.75 s |
| **CPU left alone** | | | **99.8% of a core** |

## Steps

### 1. Idle: a focused editor drew back to back (commit 6b7c253)

**Found:** with the app left alone and an editor focused, bEd used a whole
core. The main thread drew ~160 frames a second, but egui asked for only 11
immediate repaints in 8 s. `wake_when_egui_asks` (bedtime-ui `latency.rs`)
wrote each frame's remaining repaint delay into `UpdateMode::Reactive`'s
`wait`. bevy_winit treats any change of update mode as "redraw now and count
the wait as elapsed" (`bevy_winit` `state.rs`, "The update mode could have
been changed"). The delay to the caret's next blink shrinks every frame, so
every frame changed the mode.

**Fix:** `WinitSettings` stay as the app set them (minus device events). A
timer thread wakes the event loop (`WinitUserEvent::WakeUp`) when egui's
delay runs out.

| `cpu`, ChatViewModel.kt focused, 8 s alone | Before | After |
|---|---|---|
| CPU | **100.4%** of a core | **2.9%** |
| Frames drawn | ~160/s | ~3/s (the caret's blink) |

### 2. Editor: a file without tests was searched for them every frame (174075f)

**Found** with scopes: `gather: gutter marks` took 0.73 ms on every idle
frame. `gutter_marks` treated "no runnables found at revision 0" as "not
looked for yet". Any just-opened file with no tests was therefore copied to
a `String` and searched (runnables, then implementables) on every frame.

**Fix:** the runnables are keyed by `Option<(revision, language)>`.

| idle frame, ChatViewModel.kt | Before | After |
|---|---|---|
| `gather: gutter marks` | 0.73 ms | 0.00 ms |
| editor panel | 2.65 ms | 1.88 ms |
| whole update (median) | 5.47 ms | 4.70 ms |

### 3. Editor: the whole text copied every frame for early import folding (a987a39)

**Found:** `draw` read the document and called `to_string()` on it every
frame, for `fold_imports_early`, which returns at once after the first
frame.

**Fix:** the text is read only while `wants_early_imports()`.

| idle frame | Before | After |
|---|---|---|
| `editor panel: gather state` | 0.035 ms | 0.025 ms |

This is small for a 52 KB file, but the cost grew with the file: about
1 ms a frame per few MB.

### 4. Editor: every doc comment laid out again on each edit (860a28e)

**Found:** `doc_shrinks` laid out the markdown galley of every rendered doc
comment in the file whenever the revision changed, which is every keystroke.

**Fix:** each block's measured height is kept, keyed by the hash of its
source, its width, its room and the font. An edit measures only the block
it touched.

| `lines` (typing code line by line) | Before | After |
|---|---|---|
| `editor: doc comment heights` | 0.58 ms a frame | 0.00 ms |

Typing a line long enough to scroll sideways still re-measures every block,
because their width follows the view's right edge. That shows in the
`typing` scenario, which types one 150-character line.

### 5. bevy_egui: font atlas updates per texel (04ad1df)

**Found** (research: `bevy.md`, `ui-toolkit.md`): bevy_egui wrote partial
texture updates with `Image::set_color_at`, converting every texel through
`Color`.

**Fix:** bevy_egui is vendored (`vendor/bevy_egui`). Partial updates copy
each row's bytes, and the system is timed for `bedtime.frames`.

| `zoom` (new glyphs at each size) | Before | After |
|---|---|---|
| `update_egui_textures_system` | 0.15 ms a frame | 0.10 ms |

The worst zoom frame (~80 ms) is egui rasterizing new glyphs inside the UI
pass. Most texels arrive as whole-atlas replacements. The whole atlas is
still uploaded to the GPU on any change; see "Not yet done".

### 6. Menus: a closed menu bar worked out every item each frame (ede8388)

**Found:** the title bar took a full menu snapshot every frame. For each of
~76 items it asked whether its action is available and what its shortcut
is, even with every menu closed.

**Fix:** a closed bar reads `Menus::outline` (structure only). The full
snapshot is taken inside the popup, which runs only while a menu is open.

| idle frame | Before | After |
|---|---|---|
| `titlebar: menus` | 0.294 ms | 0.004 ms |
| title bar | 0.37 ms | 0.075 ms |

### 7. Rounded panel clipping tested every shape against every edge (e42c822)

**Found:** `clipping::finish` tested each shape a panel painted against
every edge of the panel's rounded outline (dozens), at all four of its
corners, every frame.

**Fix:** a shape inside the outline shrunk by its radius horizontally or
vertically can't touch a corner. Four comparisons settle nearly every shape.

| idle frame | Before | After |
|---|---|---|
| panels' frames less their content | 0.73 ms | 0.06 ms |
| UI pass (median) | 3.03 ms | 2.37 ms |
| whole update (median) | 4.28 ms | 3.63 ms |

### 8. Minimap painted run by run every frame (408ebf6)

**Found:** each frame the minimap read every row it shows, searched each
character's highlight and added one rectangle per run. That is thousands
of shapes, each then clipped and tessellated.

**Fix:** its code is kept as meshes of 64 rows. They're rebuilt only when
the text (its rope root, by identity), the highlights, the rows shown, the
strip or the palette change. Clipping a mesh skips triangles clear of the
corners.

| | Before | After |
|---|---|---|
| `editor: gutter, minimap, popups`, idle | 0.66 ms | 0.18 ms |
| whole update median, idle | 3.63 ms | 2.90 ms |
| whole update median, scroll | 3.82 ms | 2.29 ms |

### 9. Visible lines kept between frames (1e355b5)

The laid-out, highlighted lines are kept while what they're drawn from is
the same. On idle frames no line is laid out again. The saving was small
(`editor: paint` 1.01 → 0.94 ms), because egui's galley cache already held
the layouts. The scopes this commit added are what found step 10.

### 10. Whitespace dots looked for in every row, every frame (0221ba4)

**Found:** `row: whitespace` was 0.79 of the rows' 0.86 ms. Every visible
row's text was copied out of the rope and walked character by character,
to dot the spaces inside a selection, even with nothing selected.

**Fix:** a row is read only when whitespace is shown everywhere or a
selection reaches into it.

| | Before | After |
|---|---|---|
| `editor: paint`, idle | 0.92 ms | 0.14 ms |
| whole update median, idle | 2.83 ms | 2.16 ms |
| whole update median, scroll | 2.12 ms | 1.45 ms |

### 11. Minimap rebuilt on every keystroke (b1774f4)

While only the text changes, the minimap follows at most every 0.1 s, with
a repaint scheduled so it always catches up. Scrolling, resizing and new
highlights still show at once.

| `lines` | Before | After |
|---|---|---|
| `editor: gutter, minimap, popups` | 0.67 ms | 0.36 ms |

### 12. Gutter runnables searched on every keystroke (3d8683b)

Each keystroke copied the text and searched it twice, for runnables and
implementables. While the line count stays the same the marks stay on the
right lines, so the search then runs at most every 0.3 s. Adding or
removing a line searches at once.

| | Before | After |
|---|---|---|
| `gather: gutter marks`, `lines` | 0.56 ms | 0.03 ms |
| whole update median, `typing` | 4.86 ms | 3.43 ms (with step 11) |
| whole update median, `lines` | 3.96 ms | 3.36 ms |

### 13. Opening a file measured every doc comment in its first frame (71c2dee)

Doc comments above the view and in it are measured at once, because they
place what's shown. Those below are measured a few ms a frame afterwards,
at their source's height until then.

| `open` | Before | After |
|---|---|---|
| doc comment heights while opening | 33 ms, in the first frame | 21 ms, spread out |
| worst frame opening the file | 33–40 ms | 24–32 ms |

### 14. Document facts found once a revision, on the analysis worker

**Found:** on each keystroke the editor flattened the text and scanned it
for doc comments, rainbow brackets (twice: before and after the analysis
came in) and conflict markers, and the gutter scanned it for runnables and
implementables on the UI thread.

**Fix:** the syntax worker finds doc blocks, bracket depths and conflicts
(`bedtime_syntax::facts`) with each analysis; the editor moves the last
ones through the edits made since (`editor/facts.rs`, cost per fact, not per
byte) until the next arrives. Runnables and implementables are found on a
task-pool thread. Only a file with no analysis yet is scanned on the UI
thread (`editor: doc blocks scanned`, now absent while typing).

### 15. Lines kept by content (`LineCache`)

**Found:** any keystroke changed the text's identity, so every visible row
was laid out again (`editor: lines laid out` 0.21–0.35 ms a frame).

**Fix:** when the text or its colours change, last frame's rows are kept by
their text (a hash read from the rope's pieces) and, for a candidate only,
their colours and marks; a match is moved to its new bytes. Unwrapped rows
are keyed by the bytes in view, not the columns, so a sideways scroll keeps
rows whose visible part didn't change. A unit test checks that a keystroke
lays out one row and that kept rows equal fresh layouts.

**Measured** (2026-12-01, `tools/perf.py`, baseline and new builds run in
alternating pairs, other builds running on the machine, so noisy):

| Scenario | update median, before → after | `editor: lines laid out` | `paint: rows` |
|---|---|---|---|
| typing (long line, view scrolls sideways) | 3.46 / 3.06 → 3.00 / 2.89 ms | 0.33 → 0.24 ms | 0.81 → 0.69 ms |
| typing line by line | 3.82 / 3.56 → 3.41 / 3.23 ms | 0.21 → 0.035 ms | 0.90 → 0.67 ms |

### 16. Vendored epaint: galleys kept two frames, a taller atlas

`vendor/epaint` (see its `BED_PATCHES.md`): galleys survive a frame unused;
the font atlas starts 512 tall (no re-uploads while it doubles from 32) and
may grow to the GPU's limit (at most 8192, bevy_egui now tells egui the
limit) before egui makes it anew, about 4× later than at 2048; each atlas
has a generation, which the editor's and terminal's kept rows compare
instead of laying out a probe glyph each frame. The `zoom` scenario never
fills the atlas, so it shows only a little: texels written ~107k → ~98k a
run, median 5.45 → 5.28 ms.

### Checked and found fine

- **Project search.** The engine alone (`search_speed`, ignored test)
  takes 0.38–0.49 s for 252 files and 1,471 matches, about ripgrep's time
  on the same tree. In the app the first results show at 0.19–0.28 s and
  the last at 0.51–0.80 s. (The baseline's 2.75 s was the harness waiting
  for the status line to stand still; perf.py now times it as it changes.)
- **Git panel**, with 60 sources edited and 300 files added: changes are
  listed in 0.2–0.25 s and the panel costs 0.3–0.4 ms a frame. With the
  profile build, no Git system is above 0.03 ms a frame.
- **Language servers.** kotlin-lsp's JSON is parsed on a worker thread per
  server, and edits are sent incrementally. With kotlin-lsp ready (after
  ~100 s of Gradle import and indexing), an idle frame is 1.6 ms, a typing
  frame 3.7 ms median, and inlay hints and lenses paint in 0.03 ms. The
  first completion took 2.7 s, which is the server's warm-up.

## Total: before and after

Same scenarios, same project, same build profile. "After" is two full runs
at 20:06 on 2026-11-29 (`final-1`, `final-2` in `perf.jsonl`). Medians,
in ms, unless noted.

| Scenario | Before | After | Change |
|---|---|---|---|
| **CPU left alone, editor focused** | **99.8% of a core** | **0–2.9%** | −97 points |
| idle frame, whole update | 5.34 (p95 6.43) | 2.29–2.35 (p95 2.8–3.2) | −57% |
| idle frame, UI pass | 3.97 | 1.07–1.10 | −73% |
| typing (one long line) | 8.88 (p95 14.4) | 4.14–4.61 (p95 9.2–9.3) | −50% |
| typing line by line¹ | 6.64 (p95 9.06) | 3.73–4.41 (p95 5.2–6.0) | −38% |
| scrolling | 3.93 (p95 4.60) | 1.52–2.19 (p95 1.9–2.9) | −53% |
| file tree | 3.89 (p95 4.17) | 1.51 (p95 1.7) | −61% |
| search, per frame | 3.75 | 1.52–1.95 | −54% |
| Git panel, per frame² | 3.43 (p95 8.07) | 1.60–1.74 (p95 2.1) | −51% |
| opening a file, worst frame | 33.4 (other runs to 64) | 19.4–20.5 | −40% |
| opening a file, shown in | 0.13 s | 0.08 s | |
| zoom, worst frame³ | 82.4 | 19.3–24.9 | −73% |

¹ First measured after steps 1–4 (the scenario was added then).
² First measured after step 12 (the scenario was added then).
³ First measured after steps 1–4.

Startup (window ready, tree listed) stayed at 0.55–0.6 s.

## Frames a second

bEd paces its frames to the display (240 Hz here, a 4.17 ms budget) and,
left alone, draws only when something changes. So FPS matters while
something keeps it drawing: typing, scrolling, an animation. To see what it
*could* draw, `BEDTIME_UNCAPPED=1` turns off pacing and vsync, and
`perf.py` counts frames (fed706e). The frame interval is the main
schedule plus extracting, rendering and presenting. Rendering adds 2–3.5 ms
a frame that the update times above don't include.

"Before" is estimated: the update time measured before this work, plus
today's render overhead for the same scenario. Before, there were more
shapes to tessellate and draw, so this flatters "before" slightly.

| Scenario (uncapped, debug build) | Before (est.) | After (measured) |
|---|---|---|
| idle frame | ~113 fps (8.9 ms) | 146 fps (6.8 ms) |
| typing | ~86 fps (11.6 ms) | 131 fps (7.7 ms) |
| typing line by line | ~115 fps (8.7 ms) | 175 fps (5.7 ms) |
| scrolling | ~162 fps (6.2 ms) | 202 fps (5.0 ms) |
| file tree | ~174 fps (5.7 ms) | 253 fps (4.0 ms) |

That is roughly +30% to +50% frames a second. On a 240 Hz display, typing
went from about 86 fps to 131 fps. This is a debug build (`opt-level = 1`).
A release build is several times faster on the CPU side and would hold the
display's rate in all of these.

## Not yet done

See `architecture.md` §6: measured costs left, with what would remove them.
The largest are:

- glyph rasterisation and whole-atlas uploads on zoom and first open: a
  retained glyph renderer (instanced quads through bevy_egui's paint
  callback), the terminal first;
- present mode and frame latency: `BEDTIME_PRESENT` (fifo, relaxed,
  mailbox, immediate, novsync) and `BEDTIME_FRAME_LATENCY` set them for an
  A/B, which needs a latency measurement that doesn't go through the
  automation channel (its round trip is ~17 ms, more than the effect).
