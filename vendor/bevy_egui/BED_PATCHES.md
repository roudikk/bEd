# bEd patches to bevy_egui 0.43.1

Upstream: https://github.com/vladbat00/bevy_egui (published crate 0.43.1).
The original license is kept beside this file.

## Partial texture updates copy rows

`update_egui_textures_system`'s partial updates (the font atlas growing as new
glyphs are drawn) wrote each texel with `Image::set_color_at`, converting it
through `bevy_color::Color`. Now each row's bytes are copied, in the
`Rgba8UnormSrgb` layout that `color_image_as_bevy_image` makes. tools/perf.py
`zoom` (2026-11-29): 0.15 → 0.10 ms a frame in the system.

## The GPU's largest texture side

`update_ui_screen_rect` sets `RawInput::max_texture_side` from the
`RenderDevice`'s `max_texture_dimension_2d` (it was left unset, so egui
assumed 2048). The vendored epaint lets the font atlas grow that tall (at
most 8192), so it fills up, and is made anew, far less often.

## Texture update timing

`take_texture_update_stats()` returns the time spent in
`update_egui_textures_system` and the texels written since the last call.
bedtime-automation reports them in `bedtime.frames`' scopes.

Remove this fork when upstream writes partial updates without per-texel
conversion. The whole atlas is still prepared and uploaded again on any
change, because the `Image` asset is modified; a sub-rect upload would need
its own render-world path.
