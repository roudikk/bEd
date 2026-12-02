# bEd (Ben's EDitor)

bEd is a next-gen IDE built with [Bevy](https://bevy.org/). it brings code editing, terminals, git, and viewers for nearly any file together in a customizable workbench.

**prerelease:** bEd runs on macOS (Apple silicon), Windows 10/11 and Linux. expect rough edges and breaking changes to settings and saved workspaces.

![screenshot of bed](src/bed/assets/screenshot_01.png)

## features

- **code editing:** tree-sitter syntax highlighting for 30+ languages, multiple carets, folding, a structure outline with breadcrumbs, find and replace, auto-closing pairs, comment toggling, soft wrap, undo/redo, and VS Code-style keybindings ootb.
- **language intelligence:** LSP completions, diagnostics, hover docs, go to definition, references, rename, code actions, and formatting. language servers are managed in the **Language Servers** panel.
- **kotlin and compose multiplatform:** JetBrains' [kotlin-lsp](https://github.com/Kotlin/kotlin-lsp) for Kotlin Multiplatform projects (go to definition across modules and into library sources, find usages in an IntelliJ-style popup with each usage's module and source set: <kbd>Shift</kbd>+<kbd>F12</kbd> or <kbd>Alt</kbd>+<kbd>F7</kbd>; on a declaration, go to definition shows its usages), and a **Compose Preview** panel that opens beside a file with `@Preview` functions (multipreview annotations included) and renders each as a still frame; **Interactive** makes one live, to click, drag and scroll inside, and **Play** runs its animations. previews run on the module's JVM (desktop) target, so a multiplatform module needs `jvm()` among its targets. a build that uses detekt has it lint Kotlin files as they're opened and saved, with the build's own detekt version, config, baseline and rule plugins, as IntelliJ's detekt plugin does.
- **bevy editor:** open a Bevy project and the **Bevy Editor** opens with it, a visual editor in the spirit of Unity's and Unreal's. **Play** (<kbd>F5</kbd>) builds the game with bEd's agent compiled in (bEd patches `bevy` for the build only, so the project needs no changes) and runs it inside the editor: a **Scene** view with a free editor camera (right-drag to look and WASD to fly, middle-drag to pan, Alt+drag to orbit), move/rotate/scale gizmos with snapping and click-to-select, and a **Game** view that plays the game itself, keyboard and mouse included. beside them: the live **hierarchy** (search, drag to reparent, rename, duplicate, hide, delete), an **inspector** for every reflected component, resource and asset (vectors, rotations as angles, colours, enums, materials through their handles; add and remove components), **pause** and **step one frame** (<kbd>F6</kbd>/<kbd>F7</kbd>), time scale, undo and redo for every edit, a **console** of the build and the game's log (click a compiler error to open it), the project's **assets** (drag a model, image or sound into the scene), and saving the selection or the whole world as a `.scn.ron` scene and loading scenes back. works with Bevy 0.20.
- **command palette:** every action in one searchable list (<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> or <kbd>F1</kbd>).
- **project search:** search and replace across the workspace, plus a panel that collects TODO/FIXME/HACK comments.
- **git:** browse changes and diffs, stage or unstage individual changes, commit and amend, switch branches, fetch, pull, push, and resolve conflicts.
- **terminals:** high performance shell sessions with command navigation, completion notifications, and clickable file paths and links.
- **previews and data:** live Markdown previews, JSON/TOML trees, editable CSV/TSV tables, an SQLite browser and editor, and a hex viewer for any binary file.
- **media viewers:** images (including SVG and animated formats), audio with waveform, spectrum and spectrogram views, video, glTF/GLB/STL models, and fonts.
- **more panels:** an HTTP client, a web browser, workspace notes, and a file explorer.
- **the workbench:** tabs and split panels, saved layout slots, recent workspaces, multiple windows, and persisted workspace state.
- **make it yours:** 20 bundled color themes plus a theme editor, configurable fonts and keybindings, global and workspace settings, and shader effects.

![screenshot of bed](src/bed/assets/screenshot_02.png)

![screenshot of bed](src/bed/assets/screenshot_03.png)

## installation

### prerequisites

- macOS with Apple silicon, Windows 10 or 11, or Linux (X11 or Wayland)
- a current stable [Rust toolchain](https://www.rust-lang.org/tools/install) (on Windows, the MSVC toolchain)
- Python 3 for packaging
- on Linux, the development packages for audio, windowing, GTK/WebKitGTK and GStreamer. on Debian/Ubuntu (22.04 or newer):

  ```sh
  sudo apt install build-essential pkg-config libasound2-dev libudev-dev       libx11-dev libxkbcommon-dev libwayland-dev libxdo-dev       libgtk-3-dev libwebkit2gtk-4.1-dev       libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev       gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav
  ```

for Kotlin, install [kotlin-lsp](https://github.com/Kotlin/kotlin-lsp) (`brew install JetBrains/utils/kotlin-lsp`, or unpack the standalone archive into `~/kotlin-lsp` or a `Tools\kotlin-lsp` folder at a drive's root, where it's found by itself, or put its `bin/intellij-server` on `PATH` or in the **Language Servers** panel). Kotlin servers and Compose previews find a JDK through `JAVA_HOME`, else the one IntelliJ IDEA or Android Studio bundles, and the Android SDK through `ANDROID_HOME` or Android Studio's default place.

language servers are separate tools installed on your os. install the ones you need and make their executables available on `PATH`, or set their paths in the **Language Servers** panel. git features use the installed `git` executable.

platform notes:

- **Windows:** terminals use ConPTY and start PowerShell (`pwsh`, else Windows PowerShell, else `cmd`), with prompt marks and `+open`-style commands. the web panel uses the WebView2 runtime that Windows ships with. video plays through Media Foundation. settings live in `%APPDATA%\bed`.
- **Linux:** video plays through GStreamer (install the plugins for the formats you need). the web panel uses WebKitGTK and needs X11 or XWayland: on a Wayland session, start bEd with `WAYLAND_DISPLAY` unset to use it. settings live in `$XDG_CONFIG_HOME/bed` (`~/.config/bed`).

### build and install the macOS app

clone the repository and run the packaging script. it builds `bEd.app` and a ZIP in `target/dist`, `--install` also copies the app into `/Applications`:

```sh
git clone https://github.com/b3nten/bEd.git
cd bEd
bash tools/package-macos.sh --install
open /Applications/bEd.app
```

### build and install on Windows

from PowerShell, the packaging script builds `target\dist\bEd` and a ZIP. `-Installer` also makes `target\dist\bEd-<version>-windows-x86_64-setup.exe`: double-click it to install bEd for your user (no administrator needed) with a Start menu entry, an optional desktop shortcut, **Open with bEd** on files and folders in File Explorer, and an uninstaller in Settings > Apps. it needs [Inno Setup 6](https://jrsoftware.org/isinfo.php) once:

```powershell
winget install JRSoftware.InnoSetup
git clone https://github.com/b3nten/bEd.git
cd bEd
powershell -ExecutionPolicy Bypass -File tools/package-windows.ps1 -Installer
```

without an installer, `-Install` copies the folder to `%LOCALAPPDATA%\Programs\bEd` and adds a Start menu shortcut.

### build and install on Linux

the packaging script builds `target/dist/bed` and a tarball laid out as a prefix (`bin/`, `share/`). `--appimage` also makes `target/dist/bEd-<version>-x86_64.AppImage`, one file you can keep anywhere and open (`chmod +x` it first), with [appimagetool](https://github.com/AppImage/appimagetool/releases) on `PATH`. `--install` copies the prefix into `~/.local`, with a desktop entry:

```sh
git clone https://github.com/b3nten/bEd.git
cd bEd
bash tools/package-linux.sh --appimage --install
```

the AppImage uses the system's GTK/WebKitGTK, GStreamer and graphics drivers (it doesn't bundle them), as the build does.

### run from source

from the repository root:

```sh
# launch with the default workspace
cargo run --locked --release -p bed

# open a project folder
cargo run --locked --release -p bed -- /path/to/project

# open a file (its folder becomes the workspace)
cargo run --locked --release -p bed -- /path/to/project/src/main.rs
```

## development

bEd is the reference app for **bedtime**, a set of crates for building desktop apps with Bevy and egui. they live in [`bedtime/crates`](bedtime/crates):

- **`bedtime-ui`:** themes, fonts, widgets, and layouts of tabbed panels.
- **`bedtime-workbench`:** an app's services (actions and keys, menus, settings, the status bar, background work), with documents and workspaces as opt-in parts. `AppPlugins::new("Name")` is an app from its name.
- **plugins:** each feature above is its own crate (`bedtime-code`, `bedtime-git`, `bedtime-terminal`, `bedtime-image`, ...) that an app adds as a Bevy plugin.
- **`bedtime`:** the one dependency: every crate above re-exported behind a Cargo feature. [`src/hello`](src/hello/main.rs) is a whole app on it in about a hundred lines.

bEd itself is two small things, in the one `bed` package. its library, [`bed`](bed/lib.rs), is bEd as plugins: it depends on `bedtime` alone, composes its plugins as `BedPlugins` and adds what's bEd's own (its titlebar, themes, look, and the glue between plugins). the app is the few lines of [`src/bed/main.rs`](src/bed/main.rs). another app can add `BedPlugins` and build on it.

useful cargo features for the `bed` package:

- `automation`: lets scripts drive the running app over the Bevy Remote Protocol. [`tools/bed.py`](tools/bed.py) uses it to click, type, and take screenshots.
- `profile`: times every system for the **Schedules** panel's timeline.

```sh
cargo test --workspace
cargo run -p bed --features automation
```

## license

bEd is licensed under [GPL-3.0-only](LICENSE). see [NOTICE](NOTICE) for third-party attribution; packaged apps include dependency and asset notices.
