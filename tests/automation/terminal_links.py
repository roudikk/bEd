"""Terminal links and clearing, as IntelliJ's terminal and Windows Terminal
have them (PowerShell, on Windows).

Ctrl-clicking a path in the output opens it in an editor at its line and
column: a relative path (rustc's `src\\main.rs:12:5`), an absolute one, a
`file:///` URI with a location (Kotlin's `e: file:///C:/.../A.kt:4:3`),
rustc's `--> src/main.rs:20:9`, and a JVM stack frame
(`at com.foo.Bar.baz(Bar.kt:6)`, found in the project). Held Ctrl
underlines the link under the pointer.

Ctrl+L goes to the shell: PSReadLine clears the screen, keeping what's typed
on a prompt at the top, the old output still in the scrollback. Ctrl+K is
Clear Buffer: the scrollback goes too, and the prompt is drawn again."""
import re
import sys
import tempfile
import time
from pathlib import Path
from bed import Bed

if sys.platform != "win32":
    print("skipped: PowerShell's links and clearing are Windows'")
    sys.exit(0)


def until(bed, check, what, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    raise AssertionError(f"never: {what}")


def terminal(bed):
    return max((w for w in bed.widgets() if w["role"] == "TextInput"),
               key=lambda w: (w["rect"][2] - w["rect"][0]) * (w["rect"][3] - w["rect"][1]))


def screen(bed):
    return terminal(bed).get("value") or ""


GRID = []


def grid(bed):
    """The terminal's columns and rows, from its status (`99×25`), shown
    while it's focused (its area keeps its size as files open)."""
    if GRID:
        return GRID[0]
    for w in bed.widgets():
        found = re.fullmatch(r"(\d+)×(\d+)", (w.get("value") or w.get("label") or "").strip())
        if found:
            GRID.append((int(found[1]), int(found[2])))
            return GRID[0]
    raise AssertionError("the terminal's size isn't shown")


def cell_at(bed, row, col):
    """The middle of a cell of the terminal (its text is inset 14, 12)."""
    x0, y0, x1, y1 = terminal(bed)["rect"]
    cols, rows = grid(bed)
    width = (x1 - x0 - 28) / cols
    height = (y1 - y0 - 24) / rows
    return x0 + 14 + (col + 0.5) * width, y0 + 12 + (row + 0.5) * height


def row_of(bed, text):
    lines = screen(bed).split("\n")
    found = next((i for i, line in enumerate(lines) if line.lstrip().startswith(text)),
                 next((i for i, line in enumerate(lines) if text in line), None))
    assert found is not None, f"{text!r} isn't on the screen:\n{screen(bed)}"
    return found, lines


def ctrl_click(bed, text, offset=1):
    row, lines = row_of(bed, text)
    x, y = cell_at(bed, row, lines[row].index(text) + offset)
    bed.input({"key_down": "ControlLeft"}, {"move": {"x": x, "y": y}}, {"wait": 2},
              {"press": "Left"}, {"release": "Left"}, {"key_up": "ControlLeft"})


def settled(bed):
    """The terminal's screen once it stops changing (a resize reflows it)."""
    before = None
    for _ in range(50):
        now = (screen(bed), terminal(bed)["rect"])
        if now == before:
            return
        before = now
        bed.wait(5)


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder).resolve()
    (root / "src").mkdir()
    (root / "src" / "main.rs").write_text("".join(f"// main {i}\n" for i in range(1, 41)))
    package = root / "lib" / "src" / "com" / "foo"
    package.mkdir(parents=True)
    (package / "Bar.kt").write_text("".join(f"// bar {i}\n" for i in range(1, 21)))
    uri = root.as_posix()
    lines = [
        r"src\main.rs:12:5 relative",
        rf"{root}\src\main.rs:7 absolute",
        f"file:///{uri}/src/main.rs:3:2",
        "--> src/main.rs:20:9",
        f"e: file:///{uri}/lib/src/com/foo/Bar.kt:4:3 Unresolved reference 'x'.",
        "    at com.foo.Bar.baz(Bar.kt:6)",
    ]
    (root / "links.ps1").write_text("".join(f"Write-Output '{line}'\n" for line in lines))

    with Bed(str(root), settings={"editor.autosave": False}) as bed:
        # From the titlebar: in the largest area, so files open beside it.
        bed.click("terminal", role="Button")
        until(bed, lambda: screen(bed).startswith("PS "), "PowerShell's prompt")
        settled(bed)

        # Ctrl+L: PSReadLine's Clear Screen, what's typed kept, at the top.
        for i in range(30):
            bed.type(f"echo filler-{i}")
            bed.key("Enter")
        until(bed, lambda: "filler-29\n" in screen(bed), "the output")
        bed.type("abc")
        bed.wait(10)
        bed.screenshot("terminal-links-before-ctrl-l")
        bed.key("Ctrl+L")
        until(bed, lambda: screen(bed).startswith("PS ") and screen(bed).rstrip().endswith("> abc")
              and "filler" not in screen(bed), "Ctrl+L clears the screen, keeping the line")
        bed.screenshot("terminal-links-ctrl-l")
        bed.scroll(400, at=terminal(bed))
        until(bed, lambda: "filler-29" in screen(bed), "the output is still above")
        bed.scroll(-4000, at=terminal(bed))

        # Ctrl+K: Clear Buffer, the scrollback too; the prompt comes back.
        bed.key("Ctrl+K")
        until(bed, lambda: screen(bed).startswith("PS ") and screen(bed).rstrip().endswith("> abc"),
              "Ctrl+K redraws the prompt")
        bed.wait(30)
        bed.scroll(400, at=terminal(bed))
        bed.wait(10)
        assert "filler" not in screen(bed), screen(bed)
        bed.screenshot("terminal-links-ctrl-k")
        for _ in "abc":
            bed.key("Backspace")

        # Links.
        bed.type("& ./links.ps1")
        bed.key("Enter")
        until(bed, lambda: "at com.foo.Bar.baz" in screen(bed), "the links are printed")
        settled(bed)
        row, text = row_of(bed, "src\\main.rs:12:5")
        x, y = cell_at(bed, row, 3)
        bed.input({"key_down": "ControlLeft"}, {"move": {"x": x, "y": y}}, {"wait": 5})
        bed.screenshot("terminal-links-hover")
        bed.input({"key_up": "ControlLeft"})

        expected = [
            ("src\\main.rs:12:5", 1, "main.rs", "Ln 12, Col 5"),
            ("C:\\", 1, "main.rs", "Ln 7, Col 1"),
            ("file:///", 1, "main.rs", "Ln 3, Col 2"),
            ("--> src/main.rs:20:9", 5, "main.rs", "Ln 20, Col 9"),
            ("e: file:///", 5, "Bar.kt", "Ln 4, Col 3"),
            ("(Bar.kt:6)", 2, "Bar.kt", "Ln 6, Col 1"),
        ]
        for text, offset, name, caret in expected:
            ctrl_click(bed, text, offset)
            try:
                until(bed, lambda: bed.exists(name) and bed.exists(caret), f"{text} opens {name} at {caret}")
            except AssertionError:
                bed.screenshot("terminal-links-failed")
                raise
            bed.screenshot(f"terminal-links-{name}-{caret.replace(', ', '-').replace(' ', '')}")
            settled(bed)
        assert not bed.status()["errors"], bed.status()["errors"]
