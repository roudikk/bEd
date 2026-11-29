# LSP clients, IDE architecture and editor data structures: what makes them fast

Research notes for the bEd performance overhaul (Bevy 0.20.1 + egui 0.36.2, tree-sitter,
LSP client driving JetBrains kotlin-lsp on large KMP projects, git via the `git`
executable, project search, file tree, terminal). Sources are cited inline; items marked
"(secondary)" come from summaries rather than the primary text.

The one idea that recurs in every source below: **a responsive IDE is lazy, not merely
incremental**. Do only the work the visible viewport needs, do it off the UI thread,
make it cancellable, and throw away results that are stale by the time they arrive.

---

## 1. Client-side LSP practices

Spec reference: LSP 3.17,
<https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/>.

### 1.1 Incremental text sync
- Advertise and honour `TextDocumentSyncKind.Incremental` (2). Send
  `contentChanges` as ranges (`{range, text}`) instead of the whole document. On a large
  Kotlin file, full sync means serialising, sending and re-parsing the entire file on
  every keystroke on both sides.
- Ranges are in the negotiated `positionEncoding` (3.17 added `general.positionEncodings`;
  default UTF-16). Offer `utf-8` first if the server accepts it, otherwise keep a cheap
  UTF-16 column conversion per line (a line index with cached UTF-16 widths). Wrong
  encoding conversion is a classic source of both bugs and O(n) per-edit costs.
- Changes in one `didChange` are applied in order; it is legal to coalesce several edits
  into one notification, and to batch per frame.

### 1.2 Debouncing / coalescing `didChange` and dependent requests
- Send `didChange` promptly (ordering matters and servers need the text), but **debounce
  the expensive follow-ups** (semantic tokens, inlay hints, code lens, document
  highlight, pull diagnostics) by ~50–200 ms after the last edit. VS Code and Zed both
  delay these follow-up requests; Zed debounces inlay-hint refreshes on edits and on
  scroll.
- Coalesce bursts (paste, multi-cursor, formatting) into one notification per frame.

### 1.3 Cancellation (`$/cancelRequest`) and stale responses
- Every request the user can outrun (completion, hover, signature help, semantic
  tokens, inlay hints, document symbols, code actions) needs an id you can cancel. When a
  newer request of the same kind for the same document goes out, send
  `$/cancelRequest` for the older one.
- The server answers a cancelled request with error `RequestCancelled` (-32800) or a
  partial result; treat both as "drop silently".
- `ContentModified` (-32801): the server says the document changed under it. Do not
  surface it as an error; re-request if still relevant (spec: "the client should
  re-trigger the request if it is still needed").
- **Version-tag every request with the document version at send time**, and drop the
  response if the document's current version differs (or transform positions through
  the intervening edits if you keep an edit log). This is what prevents highlight
  "flicker" and misplaced inlay hints after fast typing. matklad discusses exactly this
  class of issue (LSP being stateful, positions racing with edits) in
  "LSP could have been better": <https://matklad.github.io/2023/10/12/lsp-could-have-been-better.html>.
- Server-side cancellation done right (generation counter checked at safe points):
  matklad, "Zig Language Server And Cancellation":
  <https://matklad.github.io/2023/05/06/zig-language-server-and-cancellation.html>.

### 1.4 Diagnostics: pull vs push
- kotlin-lsp **uses pull diagnostics** (`textDocument/diagnostic`); the client must
  support them: <https://github.com/Kotlin/kotlin-lsp>. Pull lets the client decide *when*
  to ask (only for visible / open documents, debounced after edits, with
  `previousResultId` so the server can reply `unchanged`).
- Use `resultId`/`previousResultId` per document; an `unchanged` report should cost the
  client nothing (no re-sort, no re-layout of squiggles).
- `workspace/diagnostic` (whole-workspace pull) is expensive on big KMP projects; only
  request it when a problems panel is actually visible, and support
  `workspace/diagnostic/refresh` instead of polling.
- Push diagnostics (`publishDiagnostics`) from other servers: store per-URI, replace
  wholesale, and don't re-layout unless the URI is open.

### 1.5 Semantic tokens
- Prefer `textDocument/semanticTokens/full/delta` when the server advertises `delta`;
  keep the last `resultId` and apply edits to the integer array. Delta responses on a
  large file are tiny compared with the full array.
- `semanticTokens/range` for the visible viewport gives first paint fast on open; then
  fetch full/delta in the background.
- Decode the token array once into a per-line structure; when the user edits, shift
  existing tokens through the edit (as Zed and VS Code do) so the line keeps colour until
  the fresh response arrives, rather than flashing to tree-sitter-only colours.
- Handle `workspace/semanticTokens/refresh` by re-requesting only visible documents.

### 1.6 Inlay hints, code lens, document colours
- `textDocument/inlayHint` takes a `range`: request only the **visible viewport plus a
  margin**, cache per (document version, line range), and extend on scroll. Do not ask
  for the whole file on large Kotlin sources: kotlin-lsp has to type-resolve every
  expression in the range.
- Use `inlayHint/resolve` for tooltips / label locations lazily (on hover), only if the
  server advertises `resolveProvider`.
- Support `workspace/inlayHint/refresh`, debounced.

### 1.7 Completion
- Request on trigger characters and identifier typing, but **filter and rank client-side**
  as the user keeps typing while `isIncomplete == false`; only re-request when
  `isIncomplete == true` or the word start changes. VS Code does this; it is the single
  largest win for completion latency with a slow server.
- `completionItem/resolve` lazily, for the selected item only (documentation, detail,
  additionalTextEdits). Advertise `resolveSupport.properties` so the server can omit
  heavy fields from the initial list.
- Advertise `completionList.itemDefaults` (3.17) so servers can send shared fields
  once instead of on every item, shrinking big JSON payloads.
- Use a fast fuzzy matcher (nucleo, below) for client-side filtering; cap rendered items
  (virtualized list).

### 1.8 JSON parsing and message framing off the UI thread
- Read the `Content-Length` header frame on a dedicated reader thread, parse JSON there,
  and hand typed messages to the main thread through a channel. Never parse on the
  Bevy main schedule.
- Completion lists, semantic tokens and workspace symbol responses from kotlin-lsp can be
  megabytes. Options: `serde_json::from_slice` into typed structs (avoid
  `serde_json::Value` round-trips), `RawValue` to defer parsing of the `result` until you
  know the request is still wanted (drop cancelled/stale responses *before* fully
  decoding them), or `simd-json` (<https://github.com/simd-lite/simd-json>) for large
  payloads. Measure first; deferring via `RawValue` usually wins more than a faster
  parser because most discarded responses are never decoded.
- Writes: serialise on a writer thread with a buffered writer, one `write_all` per
  message.

### 1.9 File watching: `workspace/didChangeWatchedFiles`
- Honour the server's dynamic registration globs; only forward events that match.
- **Batch**: collect watcher events for ~100–300 ms and send one notification with all
  changes. A `git checkout` or Gradle build can produce thousands of events; sending
  them one by one makes kotlin-lsp re-index repeatedly.
- Exclude `build/`, `.gradle/`, `.git/`, `node_modules/` before matching.

### 1.10 Other client hygiene
- Respect server capabilities: don't send requests the server didn't advertise.
- Keep request queues per kind with a max in flight of 1 for viewport-type requests
  (hover, semantic tokens, inlay hints): newest wins.
- Track request latency per method (p50/p95) and surface it in a debug overlay; slow
  kotlin-lsp methods are then visible rather than felt.

---

## 2. Server and IDE architecture lessons

### 2.1 rust-analyzer
- **"Three Architectures for a Responsive IDE"** (matklad, 2020):
  <https://rust-analyzer.github.io/blog/2020/07/20/three-architectures-for-responsive-ide.html>.
  Describes map-reduce indexing (per-file indexes merged, IntelliJ / Java style), header
  files / compilation units (C++, Sorbet), and query-based demand-driven computation
  (rust-analyzer). Key takeaway: it is **laziness**, not incrementality, that makes an
  IDE fast: compute only what the current screen needs.
- **Salsa and durability**: "Durable Incrementality" (2023):
  <https://rust-analyzer.github.io/blog/2023/07/24/durable-incrementality.html>. Inputs
  are tagged LOW/MEDIUM/HIGH durability (user files vs library sources vs std); a
  revision that only changes low-durability inputs skips re-validating queries that
  depend solely on high-durability ones. Lesson for any cache in bEd: separate "changes
  every keystroke" from "changes on git checkout" from "never changes" and key
  invalidation accordingly. Salsa: <https://github.com/salsa-rs/salsa>,
  <https://rustc-dev-guide.rust-lang.org/salsa.html>.
- **Architecture doc**:
  <https://github.com/rust-lang/rust-analyzer/blob/master/docs/book/src/contributing/architecture.md>
  (mirror: <https://fuchsia.googlesource.com/third_party/github.com/rust-lang/rust-analyzer/+/HEAD/docs/dev/architecture.md>). Notable: the main loop never blocks; all
  analysis runs on a thread pool against an immutable `Analysis` snapshot; applying a
  change cancels in-flight work (salsa unwinds with a `Cancelled` panic payload), and
  requests are retried.
- matklad's "How a Zig IDE Could Work":
  <https://matklad.github.io/2023/02/10/how-a-zig-ide-could-work.html> (laziness, what to
  index, what to compute on demand).

### 2.2 IntelliJ (what kotlin-lsp is built on)
- PSI (program structure interface) trees, stub indexes (compact per-file
  serialised summaries so you can answer "which files declare X" without parsing), and
  file-based indexes rebuilt per changed file: a map-reduce architecture in matklad's
  taxonomy. Background: <https://plugins.jetbrains.com/docs/intellij/indexing-and-psi-stubs.html>.
- Threading model: read actions (many, concurrent, cancellable) vs write actions
  (exclusive). Long read actions must check `ProgressManager.checkCanceled()` so a write
  can preempt them. <https://plugins.jetbrains.com/docs/intellij/threading-model.html>.
- "The Road to Responsive IntelliJ-Based IDEs" (JetBrains Platform blog, April 2026):
  <https://blog.jetbrains.com/platform/2026/04/road-to-responsive-ides/>. Multi-year
  effort to move write actions off the UI thread (EDT) because write locks held on the UI
  thread were a main freeze source (secondary summaries cite roughly two-thirds less
  UI-thread write-lock time). Lesson for bEd: the UI thread should never hold a lock a
  background task needs, and vice versa.
- Practical consequence for bEd: kotlin-lsp **indexes the whole Gradle project at
  startup** and re-indexes on build-file changes. Avoid triggering re-imports
  (spurious `didChangeWatchedFiles` for `build.gradle.kts`, `libs.versions.toml`), and
  show indexing progress (`$/progress`, `window/workDoneProgress`) rather than issuing
  requests that will block behind indexing.

### 2.3 Roslyn
- Immutable `Solution`/`Document` snapshots: every edit produces a new solution sharing
  unchanged trees; features run against a snapshot and can be cancelled with a
  `CancellationToken`. Red/green trees: an immutable, position-independent "green" tree
  that is shared across versions plus a lazily created "red" facade with parent pointers
  and absolute positions. Eric Lippert's explanation:
  <https://ericlippert.com/2012/06/08/red-green-trees/>; Roslyn overview:
  <https://github.com/dotnet/roslyn/blob/main/docs/wiki/Roslyn-Overview.md>.
  rust-analyzer's `rowan` uses the same design: <https://github.com/rust-analyzer/rowan>.

### 2.4 Zed
- Buffers are `SumTree`-backed ropes; snapshots are cheap clones (Arc-shared tree nodes)
  that background tasks read while the foreground edits. "Zed Decoded: Rope & SumTree":
  <https://zed.dev/blog/zed-decoded-rope-sumtree>, and "Rope Optimizations, Part 1":
  <https://zed.dev/blog/zed-decoded-rope-optimizations-part-1>. The same SumTree
  abstraction backs diagnostics, folds, inlay maps, git blame, and the project tree:
  any range-annotated data rides along with the text and can be sought by offset,
  point, or line in O(log n).
- Display pipeline built from layered maps (inlay map, fold map, tab map, wrap map, block
  map), each transforming coordinates incrementally, so an edit or a new inlay hint only
  touches affected regions.
- Syntax: tree-sitter parsing runs on a background thread with a short synchronous
  timeout on the foreground (it tries to parse within ~1 ms and falls back to async);
  "Syntax-aware editing": <https://zed.dev/blog/syntax-aware-editing>.
- Zed's fix for slow tree-sitter highlighting on broken files (bounding the query
  cursor's *containing* range, not just `set_byte_range`, because a huge ERROR node is
  still traversed): <https://git.secluded.site/zed/commit/6cdf954e2ce0e1a6b83ce116b81258d3b512adf1>
  (mirror of zed-industries/zed #52674).
- Zed quality week (Dec 2025), large-file editing and terminal scrolling fixes:
  <https://zed.dev/blog/quality-week-december-2025>. Performance profiling docs:
  <https://zed.dev/docs/performance.html>.

### 2.5 Helix
- `ropey` for text (<https://github.com/cessen/ropey>), tree-sitter for syntax,
  transactions (`ChangeSet`) mapping positions through edits — the same mechanism a
  client needs to remap stale LSP positions.
- Helix's newer syntax layer `tree-house` (<https://docs.rs/tree-house>): keeps sorted
  injection ranges per layer and binary-searches them; injection layers are re-parsed
  only when their ranges change.
- `nucleo` fuzzy matcher (below) and a lock-free item stream for the file picker.

---

## 3. Editor data structures

### 3.1 Ropes vs piece tables vs line arrays
- **VS Code "Text Buffer Reimplementation"** (2018):
  <https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation>. Moved
  from an array of lines to a piece table balanced as a red-black tree with cached line
  break counts per node ("piece tree"). Memory dropped dramatically for large files
  (no per-line string objects) and line lookup stayed O(log n). The original file buffer
  is kept as loaded chunks (64 KB), never concatenated.
- **ropey** (<https://github.com/cessen/ropey>): B-tree rope with char/line/UTF-16 indexed
  metadata per node; O(log n) edits and line lookups; cheap `clone()` (Arc-shared nodes),
  i.e. free snapshots for background threads.
- **crop** (<https://github.com/noib3/crop>): B-tree rope, byte/line indexed, also with
  cheap clones; benchmarks in its README show it competitive or faster than ropey for
  many edit patterns.
- **Zed SumTree** (above): generalises the rope so that arbitrary summaries
  (line count, UTF-16 length, max line length, diagnostics count) aggregate per node.
- Recommendation: a rope with Arc-shared nodes gives bEd three things at once: O(log n)
  edits, O(log n) line/offset/UTF-16 conversion (needed for LSP positions), and O(1)
  snapshots to hand to tree-sitter / search / LSP threads **without cloning the
  document**. If bEd stores a `String` per document, every hand-off to a worker is a
  full copy.

### 3.2 Line index caching
- Keep a line-start index (or rely on the rope's). Cache per-line derived data keyed by
  (line content hash or rope chunk id): shaped glyph runs / egui `Galley`, highlight
  spans, UTF-16 widths, fold/indent levels. Invalidate only lines touched by an edit
  (plus lines whose highlight state changed, see below).

### 3.3 Tree-sitter: incremental parsing done right
- Call `tree.edit(&InputEdit{..})` with byte offsets and points for every edit, then
  `parser.parse_with(callback, Some(&old_tree))` reading directly from the rope's chunks
  (no `String` materialisation). Then `old_tree.changed_ranges(&new_tree)` gives the
  byte ranges whose syntax changed: re-highlight only those plus the edited lines.
  Docs: <https://tree-sitter.github.io/tree-sitter/using-parsers/3-advanced-parsing.html>.
- **Parse off the UI thread** with a timeout (`Parser::set_timeout_micros`, or the
  progress callback in newer versions) and a cancellation flag; show the previous tree's
  highlights until the new tree lands (Zed's approach).
- **Restrict queries to the visible range**: `QueryCursor::set_byte_range` (and a
  containing range in recent tree-sitter, see Zed fix above) so highlight queries run on
  ~100 visible lines, not the whole file. Incremental highlighting via changed ranges +
  range-limited cursor: <https://github.com/tree-sitter/tree-sitter/discussions/3044>.
- **Injections** (Markdown code fences, Kotlin string templates, KDoc, SQL in strings):
  each injection is a separate parse with `set_included_ranges`. Costs scale with the
  number of injection sites; parse injections lazily only for visible regions, and
  cache per injection range.
- Keep query objects compiled once per language (`Query::new` is expensive), reuse
  `QueryCursor`s, and avoid running `locals` queries if not needed.
- Large files: set a size threshold (e.g. > 1–5 MB or very long lines) above which
  highlighting degrades to plain text or line-local regex, as VS Code does
  ("tokenization skipped for long lines", `editor.maxTokenizationLineLength`).

### 3.4 Highlight caching per line
- Store highlight spans per line with the parser state/tree version they were computed
  for. On edit, invalidate the edited lines and any lines in `changed_ranges`; everything
  else is reused. Render from the cache every frame, compute only on change.
- Merge layers in a fixed order: tree-sitter base, LSP semantic tokens overlay,
  diagnostics underline, search matches, selection. Each layer cached independently so
  a new diagnostics report doesn't re-run syntax highlighting.

---

## 4. File tree, git and search at scale

### 4.1 File watching
- `notify` (<https://github.com/notify-rs/notify>) with `notify-debouncer-full`
  (<https://docs.rs/notify-debouncer-full>) for coalescing and rename stitching.
- Caveat: the debouncer's file-ID cache walks the entire watch root ignoring your
  ignore rules; one team reports enormous memory use on big trees and switched to
  `NoCache`: <https://dev.to/jacksonxly/our-rust-file-watcher-ate-236-gb-of-ram-and-our-ignore-rules-never-had-a-chance-49pn>.
  For a KMP repo with `build/` and `.gradle/` directories this matters.
- Filter events against the same gitignore matcher used for the tree before doing
  anything else; drop events inside `build/`, `.gradle/`, `.git/objects`.
- On Windows (bEd's platform), `ReadDirectoryChangesW` buffers can overflow during
  builds; treat overflow as "rescan the affected subtree lazily", not "rescan
  everything now".

### 4.2 Gitignore-aware walking
- `ignore` crate (from ripgrep): <https://docs.rs/ignore>. `WalkBuilder::build_parallel()`
  walks with a work-stealing thread pool and applies `.gitignore`, `.ignore`, global
  excludes and hidden-file rules during the walk (pruning ignored directories rather
  than filtering afterwards).
- File tree: walk lazily (only expanded directories), cache `read_dir` results per
  directory, update from watcher events. Never re-walk the whole project on focus.

### 4.3 Git status costs
- `git status --porcelain=v2 -z` is the stable machine format (with `--branch` for
  ahead/behind). `-z` avoids path quoting. Docs: <https://git-scm.com/docs/git-status>.
- The expensive part is untracked-file discovery and stat()ing the index. Speedups:
  - `core.untrackedCache=true` (<https://git-scm.com/docs/git-update-index#_untracked_cache>).
  - `core.fsmonitor=true` (builtin daemon since Git 2.37, Windows and macOS):
    <https://github.blog/engineering/infrastructure/improve-git-monorepo-performance-with-a-file-system-monitor/>.
    FSMonitor only helps untracked files when the untracked cache is also on
    (git mailing list: <https://lore.kernel.org/all/nycvar.QRO.7.76.6.2106111122010.57@tvgsbejvaqbjf.bet/T/>).
  - `--untracked-files=normal` (default) instead of `=all`; `-uall` is many times slower in
    large trees.
  - `feature.manyFiles=true` enables index v4 + untracked cache.
  - bEd should not change the user's repo config silently. The untracked cache is
    stored in the index, so even a per-invocation `-c core.untrackedCache=true` alters
    repo state; prefer detecting the settings and suggesting them.
- Run git off-thread, one status at a time, debounced after watcher events (e.g. 300 ms
  after the last change) and never while a previous status is running (coalesce into
  "dirty, rerun after").
- Set `GIT_OPTIONAL_LOCKS=0` (or `git --no-optional-locks status`) so background status
  doesn't take `index.lock` and collide with the user's own git commands — VS Code does
  this: <https://git-scm.com/docs/git#Documentation/git.txt-codeGITOPTIONALLOCKScode>.
- Process spawn cost on Windows is high (tens of ms). Batch queries (`git
  cat-file --batch` for blob contents, `git log` with one call rather than per file).
- **gitoxide / gix** as an in-process alternative: <https://github.com/GitoxideLabs/gitoxide>.
  `gix status` is parallelised and reported ~40% faster than git on rustc with many
  submodules (<https://github.com/Byron/gitoxide/discussions/1351>), but performance is
  inconsistent in some trees and it lacks fsmonitor integration. Good candidate for
  cheap reads (HEAD, branch name, blob at HEAD for gutter diff, index entries) without
  spawning; keep `git` for status/writes until measured.

### 4.4 Project search
- ripgrep's techniques ("ripgrep is faster than {grep, ag, git grep, ucg, pt, sift}"):
  <https://blog.burntsushi.net/ripgrep/>. Literal extraction and SIMD prefilters
  (memchr / Teddy), searching whole buffers rather than line-by-line, parallel
  gitignore-aware directory walk, avoiding mmap for many small files (read into a
  reused buffer), and UTF-8 handling without decoding.
- Use the crates directly: `grep-searcher`, `grep-regex`, `ignore`
  (<https://github.com/BurntSushi/ripgrep/tree/master/crates>). Stream results to the UI
  through a channel; render with a virtualized list; cap results; cancel on new query.
- Search open (dirty) buffers from their rope snapshots, not from disk.

### 4.5 Fuzzy finders
- `nucleo` (Helix): <https://github.com/helix-editor/nucleo>, <https://docs.rs/nucleo>.
  fzf-compatible scoring, faster matching especially for low-selectivity patterns over
  millions of items, multithreaded with a lock-free injector so items stream in while
  matching. `nucleo-matcher` for the bare matcher (completion filtering).
- fzf's algorithm notes: <https://github.com/junegunn/fzf/blob/master/src/algo/algo.go>.

### 4.6 Virtualized lists
- egui: `ScrollArea::show_rows(ui, row_height, total_rows, |ui, range| ...)` renders only
  visible rows; `show_viewport` for variable heights. Use for the file tree (flattened
  visible-node list), search results, completion list, problems panel, git log.
- Precompute the flattened tree list on change, not per frame.

---

## 5. General principles

- **Frame budgeting**: at 60 Hz the frame is 16.6 ms; anything that can exceed ~1–2 ms
  goes to a worker. Use per-system timing (Bevy diagnostics / `tracing` +
  `tracy`: <https://github.com/wolfpld/tracy>, via `bevy/trace_tracy`) to find spikes.
- **Do nothing when idle**: Bevy `WinitSettings::desktop_app()` /
  `UpdateMode::reactive` and `reactive_low_power`; wake via `RequestRedraw` or
  `EventLoopProxy` when a worker delivers results:
  <https://bevyengine.org/examples/window/low-power/>, <https://docs.rs/bevy_winit>.
  egui's `ctx.request_repaint_after()` for cursor blink and animations; anything that
  requests continuous repaint (spinners, animated images, terminal cursor) should be the
  only thing keeping the loop awake, and only while visible.
- **Background work with priorities and cancellation**: separate pools/queues for
  latency-sensitive (highlight visible lines, completion filtering) vs bulk (indexing,
  search, git status). Every job carries a generation/cancel token; results carry the
  version they were computed for.
- **Snapshots, not locks**: share immutable data via `Arc` (rope snapshots, parsed
  trees, highlight caches). `im`/`rpds` persistent collections
  (<https://docs.rs/im>, <https://docs.rs/rpds>) or `arc-swap`
  (<https://docs.rs/arc-swap>) for state the UI reads every frame while workers replace it.
- **Avoid cloning whole documents**: per keystroke, the only O(n) operations allowed
  are ones that are genuinely proportional to the edit. Audit `to_string()`,
  `String::clone`, `text.lines().collect()`, full-text `serde_json` serialisation.
- **Measure typing latency**: keypress-to-photon. Typometer
  (<https://pavelfatin.com/typometer/>) and Pavel Fatin's "Typing with pleasure"
  (<https://pavelfatin.com/typing-with-pleasure/>) measure editors (IntelliJ's zero-latency
  typing mode came out of this). Internally, log the time from input event to the frame
  that presents the change; track p95, not mean.

---

## Lessons for bEd (ranked checklist)

1. **Nothing on the main schedule that scales with file or project size.** LSP JSON
   decode, tree-sitter parse, highlight queries over the whole file, git status, search,
   directory walks, image decode: all on workers, results delivered via channels, UI
   woken with `RequestRedraw`. Verify with Tracy that no main-thread system exceeds ~2 ms
   while typing in a 5k-line Kotlin file.
2. **Version-tag every LSP request and drop stale responses before decoding them**
   (`RawValue` the `result`, check version/cancelled, then deserialize). Send
   `$/cancelRequest` for superseded hover/completion/semantic-token/inlay requests; treat
   `RequestCancelled`/`ContentModified` as silent.
3. **Viewport-only LSP requests**: inlay hints by visible range (+margin), semantic
   tokens `range` for first paint then `full/delta`, pull diagnostics only for open
   documents with `previousResultId`; debounce these 100–200 ms after edits and scrolls.
4. **Incremental sync** (`TextDocumentSyncKind.Incremental`), coalesced per frame;
   negotiate `utf-8` position encoding if kotlin-lsp offers it, else cache UTF-16 widths
   per line.
5. **Client-side completion filtering** with `nucleo-matcher` while `isIncomplete` is
   false; resolve lazily for the selected item only; virtualize the list.
6. **Rope with cheap snapshots** (ropey or crop) if documents are `String`s today; hand
   `Arc` snapshots to tree-sitter, search, LSP and save threads instead of cloning.
7. **Tree-sitter: `tree.edit` + incremental reparse off-thread with a timeout,
   `changed_ranges` to invalidate, `QueryCursor` byte range (and containing range)
   limited to visible lines**, per-line highlight cache, lazy injections, size/long-line
   cutoffs.
8. **Batch `didChangeWatchedFiles`** (100–300 ms window, filtered by registered globs and
   ignore rules) so a Gradle build or checkout doesn't trigger repeated kotlin-lsp
   re-indexing; avoid touching Gradle files spuriously.
9. **Git: one debounced `git --no-optional-locks status --porcelain=v2 -z` at a time,
   coalesced reruns**, detect and suggest `core.untrackedCache`/`core.fsmonitor`; consider
   `gix` for cheap reads (HEAD blob for gutter diffs, branch) to avoid process spawns on
   Windows.
10. **File watcher hygiene**: notify + debouncer without a full-tree file-id cache on
    huge roots; ignore `build/`, `.gradle/`, `.git/`; overflow means lazy subtree rescan.
11. **Search and tree**: `ignore::WalkBuilder::build_parallel` + `grep-searcher`,
    streaming results, cancel on new query, search dirty buffers from snapshots; lazy
    tree expansion with cached `read_dir`; `ScrollArea::show_rows` everywhere a list can be
    long.
12. **Idle = zero CPU**: reactive winit mode; audit every `request_repaint()` (cursor
    blink, spinners, animated viewers, terminal) so only visible, animating things keep
    frames coming.
13. **Instrument**: per-LSP-method latency, keypress-to-present latency (p95), frame time
    histogram, a debug overlay. Optimise against numbers, not feel.
