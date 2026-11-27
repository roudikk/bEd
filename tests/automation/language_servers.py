"""Language servers: a Rust file in a Cargo project gets rust-analyzer. The
status bar shows the server and the file's errors; Go to Definition opens the
definition in another file, as does Ctrl+click on a use, while Ctrl+click on a
declaration lists its usages; hovering a name shows its documentation; typing
offers completions, and Enter accepts one (with its import); typing a call
shows its parameters. Needs rust-analyzer installed."""
import shutil
import tempfile
import time
from pathlib import Path
from bed import MODIFIERS, Bed

if not shutil.which("rust-analyzer") and not (Path.home() / ".cargo/bin/rust-analyzer").exists():
    print("skipped: rust-analyzer isn't installed")
    raise SystemExit(0)

MAIN = """mod other;

fn main() {
    other::helper();
    let count: u32 = "seven";
}
"""


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    raise AssertionError(f"never: {what}")


def editor(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput")


def settled(bed, seconds=2.0):
    """rust-analyzer is ready (the status bar's global status says so) and
    idle (no activity of its own), and stays so for `seconds`: it reports
    loading only once it has started."""
    deadline = time.monotonic() + 180
    since = None
    while time.monotonic() < deadline:
        idle = not any(
            (w.get("label") or "").startswith("rust-analyzer: ") for w in bed.widgets()
        )
        if bed.exists(contains="rust-analyzer: ready") and idle:
            since = since or time.monotonic()
            if time.monotonic() - since >= seconds:
                return
        else:
            since = None
        bed.wait(10)
    raise AssertionError("never: rust-analyzer settles")


def ctrl_click(bed, at):
    """Click at (x, y) with Ctrl (Cmd on a Mac) held."""
    x, y = at
    held = MODIFIERS["Primary"]
    bed.input({"key_down": held}, {"move": {"x": x, "y": y}}, {"wait": 2},
              {"press": "Left"}, {"release": "Left"}, {"key_up": held})


def row(bed, name):
    return min(bed.find_all(name), key=lambda widget: widget["rect"][0])


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
    (root / "src").mkdir()
    (root / "src" / "main.rs").write_text(MAIN)
    (root / "src" / "other.rs").write_text("pub fn helper() {}\n\npub fn takes(count: u32, name: &str) {}\n")

    # Saving would have rust-analyzer build the project.
    with Bed(folder, settings={"editor.autosave": False}) as bed:
        until(bed, lambda: bed.exists("src"), "the root is listed")
        bed.click(row(bed, "src"))
        until(bed, lambda: bed.exists("main.rs"), "src opens")
        x0, y0, x1, y1 = row(bed, "main.rs")["rect"]
        at = {"move": {"x": (x0 + x1) / 2, "y": (y0 + y1) / 2}}
        bed.input(at, {"press": "Left"}, {"release": "Left"}, {"press": "Left"}, {"release": "Left"})

        until(bed, lambda: bed.exists(contains="rust-analyzer"), "the server shows in the status bar")
        until(bed, lambda: bed.exists(contains="1 error"), "the type error is reported")
        bed.screenshot("language-servers")

        # The caret onto `helper` (line 4, after `    other::`), then F12.
        for _ in range(3):
            bed.key("ArrowDown")
        for _ in range(12):
            bed.key("ArrowRight")
        settled(bed)
        bed.key("F12")
        until(bed, lambda: bed.exists("other.rs") and len(bed.find_all("other.rs", role="Button")) == 2,
              "the definition opens", seconds=30)
        bed.screenshot("language-servers-definition")

        # Back to main.rs. Hovering `helper` (line 4, column 13) shows it.
        bed.click(max(bed.find_all("main.rs"), key=lambda widget: widget["rect"][0]))
        until(bed, lambda: editor(bed)["focused"], "main.rs is focused")
        x0, y0, x1, y1 = editor(bed)["rect"]
        cell, line = 9.6, 20.5
        bed.move(x0 + 8 + 14 * cell, y0 + 6 + 3.5 * line)
        until(bed, lambda: bed.exists(contains="pub fn helper"), "the hover shows", seconds=20)
        bed.screenshot("language-servers-hover")

        # A new line typing `other::hel`: the menu offers `helper`; Enter takes it.
        bed.click((x1 - 20, y0 + 6 + 3.5 * line))
        bed.key("Enter")
        # Typed as a person would: the word after `::` asks for completions.
        bed.type("other::")
        bed.type("hel")
        until(bed, lambda: bed.exists("helper()"), "completions are offered", seconds=20)
        bed.screenshot("language-servers-completion")
        bed.key("Enter")
        until(bed, lambda: (editor(bed).get("value") or "").count("other::helper()") == 2,
              "the completion is inserted")

        # Ctrl+click on a use of `helper` (line 4) goes to its definition.
        x0, y0, x1, y1 = editor(bed)["rect"]
        ctrl_click(bed, (x0 + 8 + 14 * cell, y0 + 6 + 3.5 * line))
        until(bed, lambda: (editor(bed).get("value") or "").startswith("pub fn helper"),
              "Ctrl+click on a use opens the definition", seconds=30)
        # Ctrl+click on the declaration lists where it's used: twice now.
        x0, y0, x1, y1 = editor(bed)["rect"]
        ctrl_click(bed, (x0 + 8 + 9.5 * cell, y0 + 6 + 0.5 * line))
        until(bed, lambda: bed.exists(contains="2 usages"), "Ctrl+click on a declaration lists its usages",
              seconds=30)
        bed.screenshot("language-servers-usages")
        bed.key("Escape")

        # Back in main.rs: a call's parameters show as it's typed.
        bed.click(max(bed.find_all("main.rs"), key=lambda widget: widget["rect"][0]))
        until(bed, lambda: editor(bed)["focused"], "main.rs is focused again")
        x0, y0, x1, y1 = editor(bed)["rect"]
        bed.click((x1 - 20, y0 + 6 + 3.5 * line))
        bed.key("Enter")
        bed.type("other::takes")
        bed.type("(")
        until(bed, lambda: bed.exists(contains="takes(count: u32"), "the parameters show after (", seconds=20)
        bed.screenshot("language-servers-parameters")
        bed.type("1, ")
        assert bed.exists(contains="takes(count: u32"), "they stay as the arguments are typed"
        bed.key("Escape")
        until(bed, lambda: not bed.exists(contains="takes(count: u32"), "Escape closes them")

        # A name from elsewhere comes with its import.
        bed.key("End")
        bed.key("Enter")
        bed.type("HashMa")
        until(bed, lambda: bed.exists("HashMap"), "HashMap is offered", seconds=20)
        bed.key("Enter")
        until(bed, lambda: "use std::collections::HashMap;" in (editor(bed).get("value") or ""),
              "accepting it imports it", seconds=20)
        bed.screenshot("language-servers-import")
        assert not bed.status()["errors"], bed.status()["errors"]
