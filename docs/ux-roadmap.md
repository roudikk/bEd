# bEd UX roadmap: what IntelliJ, Zed and VS Code have that bEd should

Researched from IntelliJ IDEA 2026.2 ("What's New", "What's fixed"), Zed's
release notes up to 1.30 (Nov 2026) and its features and docs, VS Code
1.145–1.148, and the long-standing features each is known for. Worked through
in order, committed item by item. (S) means it gets a setting with a sensible
default; `[x]` is done.

## Asked for directly

These came from you during the work; they're done when ticked.

- [x] **Alt+Enter** shows the fixes for the problem at the caret (or on its
  line), and the server's other actions: imports, quick fixes, refactorings.
- [x] **Select Opened File** at the tree's top right (with Collapse All).
- [x] **Run a package's tests** from the tree's menu, across its classes;
  Test Results lists each class's file.
- [x] **Omorfia's Kotlin colours** as Android Studio shows them: property
  reads, named arguments, top-level calls, `it`, annotations. Shipped themes
  now update in the config folder unless you've changed them.
- [x] **Implementations in the gutter** (IntelliJ's "Is implemented by" and
  "Overrides" icons) on interfaces, abstract and open members, Kotlin and
  Rust; click to list them and jump.
- [x] **Usages in test files** shown on green, as IntelliJ does, wherever
  results are listed (usages, Find in Files).
- [x] **No scroll jumping** going to definitions and usages.
- [x] **Sticky scroll steady while typing** (no flicker on and off).
- [x] **The caret's word highlighted** everywhere in the file when the caret
  is on it (IntelliJ), not only on selection.
- [x] **Minimap** (S, on) (VS Code): the whole file in a strip at the right, click
  and drag to move through it.
- [x] **Omorfia: function declarations and interfaces coloured** as Android
  Studio shows them (declarations not white; interfaces green).
- [x] **Ctrl+R after Ctrl+F** opens Replace in the find bar at once.
- [x] **Ctrl+Shift+R after Ctrl+Shift+F** shows Replace in the same search
  panel; that panel opens at the right, not over the editor.
- [x] **Run with Coverage** (Kotlin via Kover; Rust via llvm-cov where
  installed): a Test Coverage panel and coloured gutter, as IntelliJ's.
- [x] **Markdown preview scrolls with the editor**, both ways.
- [x] **Optimize Imports** (Ctrl+Alt+O): unused imports go, the rest
  sorted as IntelliJ does, never folded into `*` (Kotlin, Java; others by
  their server).
- [x] **Minimap follows folds**: folded code shows folded, and scrolling
  the minimap doesn't unfold anything.
- [x] **Right margin guide** drawn in the editor at the max line width:
  `.editorconfig`'s `max_line_length`, detekt's `maxLineLength`, else the setting.
- [x] **Settings: one page per section**: the sidebar opens its section
  alone at the right (no long scrolling list), and each page looks good.
- [x] **Rendered doc comments** (S, on) (IntelliJ's Reader Mode): KDoc/Javadoc/Rust
  docs drawn as formatted text instead of `/** * */`, with a gutter toggle.
- [x] **Doc comments stay rendered while typing**, and a click doesn't
  switch them to source (only the gutter's pencil does).
- [x] **A file starting with a doc comment opens rendered.**
- [x] **lib.rs no longer folds whole**: documented imports and `pub use`
  re-exports aren't folded away as imports.
- [x] **Markdown preview blocks no longer overlap** when one is hovered.
- [x] **Sticky headers name the declaration**, not the doc comment or
  attributes above it.
- [x] **UI font apart from the editor font**: both chosen in Settings, the
  interface no longer in the monospace font.
- [x] **Long doc comments render from their top** (not centred in a screenful
  of blank lines).
- [x] **Rust struct fields in the property colour Kotlin's have** (off-white,
  not red).
- [x] **Rendered doc comments are selectable text**: drag (or double/triple
  click) to select, Ctrl+C copies; they take only their rendering's height,
  without line numbers (Android Studio's), the caret staying put.
- [x] **Settings' Keyboard Shortcuts page keeps the sidebar**: its list
  covered the sections, and long shortcut lists pushed rows' names aside.
- [x] **Area tabs redesigned**: roomier tabs, a clear hover, and an active tab
  that stands out (not just whiter text).
- [x] **Tab titles centred in their pills**: the label sat low and further
  from the pill's left edge than the × from its right.
- [x] **Test results' stack traces selectable and copyable**: drag across
  them, Ctrl+C; a Copy button takes the whole failure.
- [x] **Terminal text goes grey while a dropdown is open**: the editor
  keeps its colours; nothing should change colour behind a menu.
- [x] **Ctrl+click a constructor to see where it's constructed** (IntelliJ),
  in any language whose server can say; in Kotlin also on a class's
  primary constructor parentheses.
- [x] **Diff header's buttons cover the file name** (narrow diff panels): the
  name is cut short in the room the buttons leave, or above them when narrow.
- [x] **Rust's closing-brace hints on every `}`** (`fn …`, `mod tests`): they're
  left out, and a line whose text is on several lines gets no chips (chips
  are found by their line's text).
- [x] **Double-click an inlay hint to insert it** (a type written out).
- [x] **Opening a file, its imports twitch**: shown open, then folded.
- [x] **Opening a file, its text jumps sideways**: drawn a few points left,
  then where it belongs.
- [x] **A change's Discard… seemed to do nothing**: its question showed at
  the diff's top, out of sight down a long file; now it pops up at the
  button (Enter discards, Escape keeps).
- [x] **Run with Coverage on a folder ran a `.claude` task**: Gradle said
  "Task '.claude' not found in root project". A folder in a hidden folder (a
  `.claude/worktrees` copy) or in another build isn't taken for this build's.
- [x] **Compact folders in the Git panel's tree**: `src/commonMain/kotlin`
  and `com.roudikk.omorfia.one` as one row each, as the file tree does.
- [x] **Tab headers as even pills**: the chips sat at uneven offsets with an
  underline narrower than the chip; now pills inset evenly (same gap above,
  below, between and from the edge), no underline, the open tab filled with
  the accent in the focused area.
- [x] **Status bar redesigned**: sections set apart, items vertically centred,
  the left and right groups tidy.
- [x] **Rerun the last run with Ctrl+T** (rebindable in the keymap): the
  last run target, test or task, again.
- [x] **Run button in the toolbar for Rust projects** too (cargo run / the
  binaries), as Gradle projects have.
- [x] **Shared run targets in `.bed/run.toml`**: a name and a command (and
  working folder, env), listed with the detected targets and run from the
  toolbar; checked into git so the team sees them (IntelliJ's run
  configurations, Zed's tasks.json).
- [x] **Settings redesigned** as Zed's: a sidebar of sections with search,
  each setting a row with its title, description and control at the right.
- [x] **Run with Coverage** in a test's gutter menu (as the tree's menu has
  it), and the gutter menu's items highlighted under the pointer.
- [x] **Rendered doc comments don't flicker** to their source and back when
  detekt (or another tool) rewrites the file.
- [x] **Optimize Imports without wildcard imports** (`import a.b.*`), with a
  setting for it (S, off).
- [x] **Alt+Enter offers detekt's fixes** for the finding at the caret
  (its auto-correct, kept to the finding's lines), and for the whole file;
  also without a language server.
- [x] **Scrolling in a Run panel's output**: its scrollbar can be dragged
  (it was only drawn; a press there started a selection).
- [x] **Running a Rust test** in a package without a library (a binary's
  tests) fails: "no library targets found in package".
- [ ] **The window flickers** a shade lighter and back when clicking around.
  With screen effects on, the burn-in brightens what changed for ~6 frames
  (measured); with them off, bEd's frames don't change (measured), and nor
  do its frames as Windows composites them (tools/wgc-probe, 40 clicks:
  alpha always opaque, no frame lighter). Likely the display's variable
  refresh rate: bEd goes from no frames (idle) to 240 a second on a click,
  and VRR panels (OLED especially) flicker in brightness on such jumps.
  To check: turn off Variable refresh rate (Settings, Display, Graphics)
  or FreeSync for bed.exe, and click around.
- [x] **A file's colours come sooner**: each language's queries compiled
  once, warmed as the workspace opens. (Waiting for them before drawing a
  file was tried and taken out: plain text first, then colours.)
- [x] **The breadcrumbs strip tidied**: centred, clear of the rounded
  corners, even gaps.
- [x] **The Debug panel's text** away from the panel's edges.
- [x] **Checkboxes apart from their labels** (Mute breakpoints, say).
- [x] **The usages popup under what was Ctrl+clicked**, and no hover popup
  on a Ctrl+click.
- [x] **Tab titles a little further from the tab bar's rounded edge.**
- [x] **Clicking a fold's … expands it**, with a hand cursor over it.
- [x] **No empty Terminal tab** when a project opens: a terminal restored
  behind another tab started its shell only once shown (it needs a size),
  so it was a tab named "Terminal" and, clicked, an empty pane until pwsh
  started. Now it starts with the shown one, at its size.
- [x] **A file reloaded from disk keeps its folds** (found while testing):
  its text replaced whole, each fold is found again where its first and
  last lines are (moved with them); one whose header is gone opens.
- [x] **WGSL and WESL**: highlighting, folds and outline (tree-sitter-wesl,
  bundled), and wgsl-analyzer as their language server (completion,
  diagnostics) where it's installed.

## Editor

1. [x] **Git change markers in the gutter** (S, on): added / modified / deleted
   bars against HEAD (IntelliJ, Zed, VS Code); clicking one shows the old
   text with Revert, Stage and Show Diff; Next/Previous Change (Ctrl+Alt+↓/↑).
2. [x] **Inline blame** (S, on): the caret line's author, age and summary,
   faint after the text (Zed, GitLens); the commit on hover.
3. [x] **Annotate with Git Blame**: the whole file's blame in the gutter
   (IntelliJ), click → that commit.
4. [x] **Sticky scroll** (S, on): enclosing class / function headers pinned
   at the top, clickable (IntelliJ, VS Code, Zed).
5. [x] **Inlay hints** from the language server (S, on): parameter names,
   inferred types, as faint chips after their lines (the text never moves);
   kept per line's text so typing doesn't blink them. Still to do: applying
   a hint's text edit on double-click.
6. [x] **Code lens** (S, off): usage and implementation counts after their
   declarations (run/debug stay in the gutter).
7. [x] **Render whitespace** (S, selection): dots and arrows, everywhere /
   selection / trailing / off.
8. [x] **Rainbow brackets** (S, off).
9. [x] **Clickable links**: URLs and file paths in code open on Ctrl+click,
   underlined on hover.
10. [x] **Wrapped-line marks** (S, on): a glyph in the gutter on continued
    lines when soft-wrapping (VS Code 1.145).
11. [x] **Text actions**: Sort Lines, Reverse, Shuffle, Unique, Upper / Lower /
    Title / Toggle case (Ctrl+Shift+U), camelCase / snake_case / kebab-case,
    Transpose, Duplicate selection, Join Lines exists.
12. [x] **Column (box) selection**: Shift+Alt+drag, and Ctrl+Shift+Alt+arrows
    (VS Code's; Alt+Shift+Up/Down copy lines).
13. [x] **Surround with** brackets/quotes when typing one over a selection
    (S, on).
14. [x] **Smart Home** (S, on): Home goes to the first non-blank, again to
    column 0.
15. [x] **Hard wrap / rewrap** (Ctrl+Shift+Q style "Fill Paragraph") for
    comments and Markdown at the right margin.
16. [x] **Right margin guide** (S, 100 / off) and visual guides.
17. [x] **Toggle read-only** for a file (lock icon in the status bar).
18. [x] **Editor zoom per tab** with Ctrl+wheel (S: Ctrl+wheel zooms, on).
19. [x] **Highlight the current word's other usages** in the scrollbar, and
    selection matches (exists for occurrences: add scrollbar marks).
20. [x] **Postfix completion** for Kotlin/Rust/Java basics (`.if`, `.not`,
    `.let`, `.val`, `.for`, `.return`, `.println`).
21. [x] **Live templates / snippets** (defaults done): user snippets per language with tab
    stops, a settings editor, and `sout`/`main`/`fn`… defaults. Yours in
    `snippets.toml` (bEd's data folder) and `.bed/snippets.toml` (the project's,
    checked in); Edit Snippets / Edit Project Snippets open them.
22. [x] **EditorConfig** support: indent, line ending, final newline,
    trailing whitespace from `.editorconfig`.
23. [x] **Line endings and encoding** switchers in the status bar (LF/CRLF,
    UTF-8…) and Convert.
24. [x] **Diff with clipboard / compare two files / compare with branch**:
    Compare with Clipboard; the tree's Select for Compare then Compare with '…';
    Compare with Branch… (a branch picker); Close Comparison ends any of them.
    Compare with Clipboard done (inline, in the file's line endings); two
    files and a branch still to do.

## Navigation

25. [x] **Go to Line:Column** (Ctrl+G).
26. [x] **Recent Files** (Ctrl+E, done) with a preview of where you were, and
    **Recent Locations** (Ctrl+Shift+E): code snippets of recent places.
27. [x] **Ctrl+Tab switcher**: open tabs and tool windows, hold to cycle.
28. [x] **Bookmarks**: F11 toggle, Ctrl+F11 mnemonic (0–9, A–Z) with
    Ctrl+number to jump, a Bookmarks list/picker (Zed 1.29, IntelliJ), gutter
    marks, kept per project.
29. [x] **File Structure popup** (Ctrl+F12): the file's outline, type to
    filter, Enter to go.
30. [x] **Outline panel** (Zed): a dockable symbol tree that follows the caret.
31. [x] **Type / Call hierarchy** from the language server (Ctrl+H,
    Ctrl+Alt+H) as trees.
32. [x] **Go to Implementation(s)** (Ctrl+Alt+B, done) and **Go to Type
    Definition**; **Go to Super** (Ctrl+U).
33. [x] **Quick Definition** (Ctrl+Shift+I): the definition's code in a popup.
34. [x] **Search Everywhere scope memory** (IntelliJ 2026.2): the chosen tab
    and scope remembered.

## Search

35. [x] **Find in Files results as an editable multibuffer** (Zed): every
    match with context in one editor, edit in place. Edit in Editor, by the
    results' count; saving writes each excerpt back to its file.
36. [x] **Search scopes**: limit to a directory, file mask (`*.kt`), open
    files, or changed files.
37. [x] **Search history** in the find fields (↑/↓).
38. [x] **Find usages results panel** with grouping by module / file and
    preview (exists as a popup: add Open in Panel).

## File tree

39. [x] **Select Opened File** (Alt+F1 / a target button) and **Always Select
    Opened File** (S, off).
40. [x] **Collapse All**, **Expand to the selection**.
41. [x] **Speed search**: type in the tree to filter/highlight matches.
42. [x] **File nesting** (S, on): `Foo.kt` + `FooTest.kt`? no: generated or
    companion files (`.d.ts` under `.ts`, `.map`, `Cargo.lock` under
    `Cargo.toml`, `build.gradle.kts` siblings) nested under their source, as
    IntelliJ and VS Code do.
43. [x] **Drag and drop to move** files and folders (with confirmation), and
    copy with Ctrl held.
44. [x] **New from template**: Kotlin class/interface/object, Rust module,
    Markdown, with the package filled in.
45. [x] **Copy Path/Reference** submenu: absolute, relative, file name,
    `path:line`.
46. [x] **Compact middle packages** exists: add **Flatten packages** and
    **Show members** (classes' structure in the tree) options. Both settings,
    off by default; a member row goes to its place.
47. [x] **Open README by default** when a folder opens (S, off) (Zed 1.27).
48. [x] **Scratch files**: New Scratch File (Ctrl+Alt+Shift+Insert) by language, kept
    in bEd's data folder; Scratches… reopens them.
48b. [x] **Scratches folder in the tree** (the tree has one root today): a
    Scratches root under the project's once there are scratches, opening to them.

## Git

49. [x] **Instant staging**: Stage All and selections update the panel at once,
    one git call, no full status first. (The current click is slow.)
50. [x] **Branch mode** (Zed 1.29): every file changed since a base branch,
    with its diff. The Branch Changes panel (View menu): pick the base; a file
    opens with its changes since the branch left it inline.
51. [x] **Git log graph** with branches, refs column, search and filters
    (IntelliJ Log, Zed's Git Graph). History's filters: search messages,
    author, all branches.
52. [x] **Stash / shelve**: stash list, apply, pop, drop, stash selected files.
53. [x] **Amend commit** checkbox and **commit message history**.
54. [x] **Commit checks**: reformat, optimize imports, run detekt, before
    commit (S per check). In the commit button's menu (and settings): Reformat
    code (rustfmt / ktlint, imports too) and Run detekt.
55. [x] **Resolve conflicts**: three-way merge view, Accept Yours/Theirs,
    **Resolve All Simple Conflicts** (IntelliJ 2026.2). In the editor each
    conflict's sides are tinted with Accept Current / Incoming / Both chips;
    Resolve Simple Conflicts in the editor and in the Git panel (all files).
56. [x] **Automatic fetch** (S, every 5 min) (Zed 1.28) with behind/ahead in the
    status bar.
57. [x] **Configurable Git date format** (S: relative / absolute) (Zed 1.29).
58. [x] **Drag files from the Git panel** into the terminal or an editor
    (Zed 1.28).
59. [x] **File History** (Show History for a file, done; for a selection) and
    **Compare with Branch**. Show History for Selection
    (`git log -L`) and Compare with Branch done.
60. [x] **Cherry-pick, revert, reset** from the log.
61. [x] **Branch switcher popup** from the status bar's branch: filter, checkout
    (Enter), New Branch, Rename, Delete (and Force Delete). Compare with a
    branch is item 59's.

## Markdown

62. [x] **Preview beside the editor** (S, Split) with Code / Split / Preview,
    following edits and scroll.
63. [x] **Edit rendered Markdown** (VS Code 1.145): click into the preview to
    edit text, source updated.
64. [x] **Footnotes** (IntelliJ 2026.2), **task list checkboxes** that toggle,
    tables, admonitions.
65. [x] **Mermaid diagrams** rendered in the preview: flowcharts and sequence
    diagrams (other kinds show their source).
66. [x] **Paste image** into Markdown: saved next to the file, link inserted.
67. [x] **Table formatting** on Tab, and Markdown toolbar actions (bold,
    italic, link, code).
68. [x] **Outline of headings** for Markdown in the Structure view.

## Terminal

69. [x] **Split terminals** and **rename tabs** (the tab's menu, or the
    actions).
70. [x] **Command blocks** (Warp-like): each command and its output as a
    block, copy output, rerun (right-click its bar).
71. [x] **Search in the terminal** (Ctrl+F).

## Run, test, debug

72. [x] **Run configurations editor**: arguments, env, working directory, in
   `.bed/run.toml` (Run menu → Edit Run Targets writes an example and opens it).
73. [x] **Logpoints** (IntelliJ 2026.2): breakpoints that log instead of stop:
    a Log message in the breakpoint's popup (`{expression}`s filled in), an
    amber diamond in the gutter; lldb's logMessage, and the JVM's own.
74. [x] **Inline values** while debugging: variables' values after the lines.
75. [x] **Test coverage** gutter (Rust via llvm-cov, JVM via Kover) (later).

## Workspace and UI

76. [x] **Zen mode / Distraction free** (Ctrl+K Z) and **Presentation mode**.
77. [x] **Hide the title bar** setting (Zed 1.30): Appearance > Title bar, and
    Toggle Title Bar in the command palette; off, the panels take the whole window.
78. [x] **Local History**: every save kept (bounded), browse with diffs,
    revert, label versions; also for deleted files. Show Local History and
    Recently Deleted Files… (File menu).
79. [x] **Tabs**: Pin Tab (kept at the front, a pin for its ×, left by Close
    Others/All), preview (italic) tab that's replaced, Close Unmodified Tabs,
    tab limit (S, off).
79b. [x] **Tabs in multiple rows** (S): Tabs in multiple rows (tabs.rows, off)
    wraps tabs that don't fit across an area into more rows.
80. [x] **Keymap viewer/editor** in settings, with conflicts shown: their
    count, "Also bound to" under each, and an Only conflicts filter.
81. [x] **Notifications history** panel.
82. [x] **Problems panel**: all diagnostics of the project, grouped by file,
    filters by severity.
83. [x] **TODO panel** exists, with tag filters: add custom patterns (S).
84. [x] **Power save mode** (no background analysis) toggle.
85. [x] **Tip of the day / What's new** page after updates (S, on).
85b. [x] **Copilot chat mentions inline**: files, folders and images added
    (@, a drop, a paste) are chips where they're written: a file's icon and
    name, an image's icon and "Image N" (its picture on hover). The message
    sends a file as its path and an image in place, where it's mentioned.
85c. [x] **Settings in a narrow panel**: the page starts under the search and
    the sections' menu (its title overlapped the menu), and a row too narrow
    for its name beside its control puts the control under it (its start
    was cut off), the control's parts wrapping if need be.
85d. [x] **Paths shown without `\\?\`**: Windows' verbatim prefix shows on
    paths in menus (recent workspaces) and elsewhere.
85e. [x] **Enter after a getter's line** (`get() = …`) indents to the
    property's level, not the getter's.
85f. [x] **Completing `init`** puts the caret on the block's first line.
85g. [x] **Escape dismisses AI inline suggestions.**
85h. [x] **Qualified names highlighted to their end**
    (`NavigationKey.Presentation.Screen`, not called).
85i. [x] **Cmd/Ctrl-click a reference in a rendered doc comment** goes to
    it, as in its source.
85j. [x] **Compact folders don't flicker as they open** (`src/main` grey,
    then `src/main/kotlin` blue).
85k. [x] **A scrollbar's track shows under the pointer**, so it's clear
    it's there.
85l. [x] **Spinners at 30 frames a second, on time**: they asked every 80 ms
    and the wake timer's wait ended on Windows' 15.6 ms tick (93 ms, ~11 fps
    shown); now 33 ms, woken precisely (~35 ms).
85m. [ ] **No dimming flicker** across the panels while typing in Copilot
    chat. Not in bEd's rendered frames (with the dots backdrop at 0.95
    opacity, every frame of a keystroke the same), so it's after them:
    presenting, or Windows (each keystroke also moves the IME's caret area,
    `set_ime_cursor_area`). Likely the window flicker: the display's
    variable refresh rate following bEd from idle to 240 frames a second
    on each keystroke (see that item for the check).
85n. [x] **Ctrl+C copies a terminal's selection** (as Windows Terminal):
    with text selected it copies and clears the selection; with none it's
    still an interrupt. The Run window too.
85o. [x] **Copilot runs commands in Agent mode** (`run_in_terminal`): it
    asks with the command shown, runs it in the workspace folder and gets
    the output and exit code; a command that keeps running opens in a
    terminal panel.
85p. [x] **Claude Code** (`bedtime-claude`), as its desktop app: a panel on
    the installed `claude` (stream-json, as the Agent SDK runs it) with
    streamed replies, tool rows, Allow / Always Allow / Deny before tools,
    plans and questions answered; permission mode, model and effort; past
    conversations continued; Remote Control from the header (and a setting
    for every conversation); usage (5-hour and weekly) in Settings and the
    status bar; the account, with Log In.
85q. [x] **Claude Code: @ to pick a file, pasted images** in the box, as
    chips like Copilot Chat's; sent as `@path` and image blocks.
85u. [x] **Alt+Enter and Shift+Enter are new lines** in Claude Code's and
    Copilot Chat's boxes; only Enter sends.
85v. [x] **Inlay hints after a folded line's ` …`**, not over it.
85w. [x] **Android Logcat** as Android Studio's: device, Logcat's filter
    query (package:mine, tag:, level:, -), coloured levels and tags, apps
    named, Pause, Clear, copy and filter from a line.
85y. [x] **Copilot replies in 3–5 s**, not 11–18: the server walked the
    whole workspace for nested AGENTS.md/CLAUDE.md every turn; bEd gives
    it the instruction locations without them.
85x. [x] **Running every test in a source set's root** (KMP commonTest):
    no `--tests *`, which Java's launcher expanded to the folder's files.
85s. [x] **Claude Code sessions as its app has them**: several open at
    once (each its own `claude`), listed with Working / Needs you / unread,
    closed with ×, the folder's earlier ones continued.
85t. [x] **Claude Code slash commands**, with completion: `/` lists its
    commands and skills; `/clear` empties the conversation.
85r. [x] **Claude Code checked in a real conversation**: used against
    claude 2.1.287 (replies, tools, Bypass permissions); `rate_limit_event`,
    `/context` and `/clear` checked on the wire.

## Performance

Measured with `tools/perf.py` on omorfia-copy (debug build). Each fix's
numbers are in its commit and in `docs/performance/benchmarks.md`. The
research behind them is in `docs/performance/`.

86. [x] **Idle is idle**: a focused editor drew back to back (a whole core)
    because the repaint delay was written into the window's update mode
    each frame; a timer wakes it instead. 100% → 0–3% of a core.
87. [x] **Measuring built in**: `bedtime.frames` (each frame's update and UI
    pass), timing scopes in the UI pass, and `tools/perf.py` with startup,
    open, idle, typing, lines, zoom, scroll, tree, search, git and cpu
    scenarios.
88. [x] **Editor, every frame**: a file without tests was searched for them
    (0.73 ms); the whole text was copied for import folding; whitespace
    was looked for in every row (0.79 ms).
89. [x] **Editor, every edit**: doc comments measured again only where they
    changed (0.58 ms); the minimap and the gutter's runnables follow typing
    10 and 3 times a second rather than every keystroke.
90. [x] **Minimap** painted once into meshes, not run by run every frame
    (0.66 → 0.18 ms).
91. [x] **Menus**: a closed menu bar no longer resolves every item every
    frame (0.29 → 0.004 ms).
92. [x] **Rounded panel clipping**: shapes clear of the corners skip the
    exact test (0.73 → 0.06 ms).
93. [x] **Font atlas updates** copy rows instead of converting each texel
    (bevy_egui vendored).
94. [x] **Opening a file** measures the doc comments below the view over the
    next frames: worst frame 33–40 → 19–20 ms.
95. [x] **Document facts** computed once per revision off the UI thread:
    doc blocks, brackets and conflicts on the analysis worker (moved
    through the edits since while the next comes), runnables and
    implementables on a task thread. (Imports already came from the
    analysis.)
96. [x] **Visible lines kept by content**, so a keystroke lays out only the
    row it changed: typing line by line, rows laid out 0.21 → 0.035 ms a
    frame.
97. [x] **Vendored epaint**: galleys kept two frames, a taller starting atlas
    (up to the GPU's limit), an atlas generation.
97b. [x] **Retained glyphs in the terminal**: a row's glyphs are one mesh,
    made when the row changes (each quad cropped to its cells on the CPU),
    so the terminal is a few draws, not one per cell (each cell was its own
    text shape, clipped to itself, which egui can't merge). Pixel for pixel
    the same (tested, and compared on a full coloured terminal); frames
    1.42/1.78 -> 1.29/1.66 ms still, 1.47/1.86 -> 1.40/1.79 ms typing, before
    the draws saved. The editor already draws a row as one text shape.
98. [x] **Doc comments don't rewrap while the view scrolls sideways**: they
    wrap at the view's width and scroll with the code (they rewrapped at
    its right edge each frame: ~1.3 ms, and the editor jumped as their
    heights changed).
99. [ ] **Present mode / frame latency** A/B (`desired_maximum_frame_latency
    = 1`) with a latency measurement. `BEDTIME_PRESENT` and
    `BEDTIME_FRAME_LATENCY` set them; the measurement on Windows is still to
    do (through automation it's swamped by the ~17 ms round trip).
