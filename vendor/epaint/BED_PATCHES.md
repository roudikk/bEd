# Bed's epaint patches

This is the epaint **0.36.2** crate, copied from the crates.io package
(SHA-256 `a0ec0308dc23130fc1a7d4623a8534c2ed069c6dc84e258ee4f3de99615aa1a3`).
Upstream: https://github.com/emilk/egui, `crates/epaint`. Licensed MIT OR
Apache-2.0; both licenses are included (copied from the vendored egui, the
same project). Public signatures are kept; the changes only add.

## Galleys kept two frames

`GalleyCache::flush_cache` kept only the galleys used in the frame just
drawn. Now it keeps those used in that frame or the one before, so a galley
skipped for a frame (a popup's, a row drawn every other frame) isn't laid
out again.

## A taller atlas, from the start and at most

The font atlas was 32 texels tall at first and doubled as glyphs came,
re-uploading the whole atlas each time, and it could grow only as tall as
it was wide (2048): at 80% full, `Fonts::begin_pass` threw it away and every
glyph was rasterised again (the zoom hitch). Now it is 2048 wide, 512 tall at
first, and may grow to `TextOptions::max_texture_side` (at most 8192), which
the vendored bevy_egui sets from the GPU's limits.

## Atlas generation

`Fonts::atlas_generation()` and `FontsView::atlas_generation()` number each
atlas, uniquely in the process. Galleys hold UVs into one atlas; a view
that keeps galleys between frames (bEd's editor lines and terminal rows)
compares the generation instead of laying out a probe glyph each frame.
