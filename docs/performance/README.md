# Performance

Research, measurements and what was done, in November 2026.

- [benchmarks.md](benchmarks.md): **start here.** How bEd is measured
  (`tools/perf.py`), each fix with its before and after numbers, and the
  totals.
- [architecture.md](architecture.md): where a frame goes now, the structural
  habits behind the hot spots, bEd's egui use audited, the crate structure,
  and what to do next.

Research (with links to sources):

- [bevy.md](bevy.md): Bevy 0.20 for a desktop app. Idle, render pipeline,
  text, threading, ECS, shaders, profiling.
- [ui-toolkit.md](ui-toolkit.md): egui's performance model, bevy_egui, the
  alternatives (GPUI, Floem, Xilem, Iced, Slint, Makepad, Freya, bevy_ui),
  and a checklist.
- [text-rendering.md](text-rendering.md): modern text rendering and the Rust
  stack, with options for bEd ranked.
- [modern-editors.md](modern-editors.md): how Zed, Lapce, Helix, Warp,
  Sublime, Alacritty, Ghostty, WezTerm, Rio, Neovide, VS Code and Fleet
  render, cache and stay idle.
- [gpu-cpu-bottlenecks.md](gpu-cpu-bottlenecks.md): GPU and CPU bottlenecks
  in an IDE, input-to-photon latency, and Windows profiling tools.
- [lsp-and-ide-architecture.md](lsp-and-ide-architecture.md): fast LSP
  clients and IDE architecture (salsa, ropes, tree-sitter, git and search at
  scale).
- [file-rendering.md](file-rendering.md): markdown, images, SVG, PDF, video,
  3D, tables, hex, fonts, Compose previews and terminals.

Measure with:

```sh
cargo build --features automation
python tools/perf.py --label NAME [startup open idle typing lines zoom scroll tree search git cpu]
```

For per-system times, build with `--features automation,profile` and set
`BED_PROFILE_REPORT=1`. The slowest systems are printed to the app's log
every 5 s.
