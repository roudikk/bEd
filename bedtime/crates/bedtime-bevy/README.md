# bedtime-bevy: the Bevy Editor

A visual editor for Bevy games, in a bEd panel. It runs the workspace's game
and edits its world while it runs.

## How it works

- **The agent** (`agent/agent.rs`) is a Bevy plugin compiled into the game.
  bEd builds the game with `--config patch.crates-io.bevy.path=…` pointing at
  a generated copy of the `bevy` crate (`project::facade`, under
  `<target>/bed-editor/bevy-<version>/`). That copy is Bevy's own facade (its
  features, `pub use bevy_internal::*`), except that `DefaultPlugins` also
  adds the agent. The project is untouched; `Cargo.lock`, which the patch
  rewrites, is put back after each build.
- **The session** (`session.rs`) runs `cargo build --message-format json`
  (compiler messages go to the console, with their locations), then the game,
  with `BED_EDITOR_PORT` set. The agent connects back over TCP. Messages are
  length-prefixed: kind 0 is JSON either way; kind 1, from the agent, is a
  frame (view, size, camera matrices, RGBA rows).
- **Views**: the agent renders the Scene view with its own camera (moved by
  bEd, `camera.rs`) and the Game view by pointing the game's window cameras
  at an image. Each view is read back from the GPU every frame and streamed.
  The game's window stays hidden, and bEd forwards the Game view's mouse and
  keys to it as window input.
- **The world**: the agent sends the hierarchy (on change) and the selected
  entity's components, walked through reflection into typed JSON nodes, with
  asset handles expanded into their assets. bEd draws them as editors
  (`inspector.rs`); each change goes back as a reflect path and a value, and
  is kept for undo. Gizmos (`gizmo.rs`) are drawn and dragged in bEd, so the
  handles never wait on the game.
- **Pause** parks the game's `Update` and fixed-step schedules and stops
  virtual time; transforms still propagate and both views still render.
  **Step** runs them for one frame.
- **Saving to code** (`changes.rs`, `source.rs`): every edit made in the
  running game is listed in **Changes**, with its first and latest value.
  **Write to code** finds where the code writes that value down and rewrites
  it: a field in a struct literal or a `Default` impl (`Spinner { speed: 0.6 }`),
  an argument of `Vec3::new`/`Color::srgb`, an enum variant, or an entity's
  `Transform::…` beside its `Name::new("…")`. A value the game computes isn't
  written down anywhere; the console says so and links to the type instead.
  **Revert** puts the game back. `</>` opens a component's type in bEd.
- **Scenes** are `bevy_world_serialization` `.scn.ron` files, with handles
  saved as asset paths. Assets made at run time can't be saved this way and
  are left out (the console says which).

## Testing

`cargo test -p bedtime-bevy` runs the unit tests. `tests/live.rs` drives a
real game (`tests/game`) through every request the panel makes: building it
with the agent, the hierarchy, edits to fields, enums, colours and materials,
adding and removing components, spawning, reparenting, picking, pausing and
stepping, resources, saving a placed model as a scene and loading it back,
and both views' frames. It builds Bevy, so it's ignored by default:

```sh
cargo test -p bedtime-bevy --test live -- --ignored --nocapture
```
