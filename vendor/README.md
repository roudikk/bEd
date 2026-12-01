# Dependency patches

| Fork | Version | Active changes |
| --- | --- | --- |
| `bevy_render` | 0.20.1 | Window screenshot readback without a swapchain drawable; unsupported composite alpha modes fall back to `Auto` |
| `bevy_egui` | 0.43.1 | Partial texture updates copy rows instead of converting each texel; texture update timing for tools/perf.py; egui told the GPU's largest texture side |
| `egui` | 0.36.2 | See its patch record for the active presentation/input fixes |
| `epaint` | 0.36.2 | Galleys kept two frames, a taller font atlas (up to the GPU's limit), an atlas generation |
| `arboard` | 3.6.1 | Lexical file paths, Linux URI lists and macOS PNG paste |
| `rio-vt` | 0.5.28 | Bounded graphics/protocol buffers, accounting and reset fixes |
