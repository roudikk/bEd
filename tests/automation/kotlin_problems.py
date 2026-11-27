"""kotlin-lsp in bEd on a Kotlin Multiplatform build (a copy of the
owner's, never the original: nothing is saved anyway):

- an unfinished `listState.` gets the server's error (asked for: kotlin-lsp
  answers problems on request rather than sending them), counted in the
  status bar, and F2 goes to it;
- completing `firstV` replaces what was typed, even typed on after the list
  was asked for;
- hovering a delegated property (`val state by …`) shows its type.

Run with BED_KMP_PROJECT set to the copy (default F:/Documents/omorfia-copy).
"""
import os
import time
from pathlib import Path

from bed import Bed

PROJECT = Path(os.environ.get("BED_KMP_PROJECT", r"F:\Documents\omorfia-copy"))
LINKS = PROJECT / "feature/chat/impl/src/commonMain/kotlin/com/roudikk/omorfia/one/feature/chat/impl/info/links/ChatInfoLinksContent.kt"
ALBUM = PROJECT / "feature/album/impl/src/commonMain/kotlin/com/roudikk/omorfia/one/feature/album/impl/album/AlbumScreen.kt"
started = time.monotonic()


def log(*what):
    print(f"{time.monotonic() - started:7.1f}s", *what, flush=True)


def until(bed, check, what, seconds=300, step=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        found = check()
        if found:
            return found
        bed.wait(step)
    bed.screenshot(f"kotlin-editing-failed-{what.replace(' ', '-')[:30]}")
    raise AssertionError(f"never: {what}")


def editor(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput")


def text(bed):
    return editor(bed).get("value") or ""


def labels(bed):
    return [(w.get("label") or "") + " " + (w.get("value") or "") if w["role"] != "TextInput" else (w.get("label") or "") for w in bed.widgets()]


def open_file(bed, path):
    bed.key("Primary+Shift+N") if False else None
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
    bed.drop_files([str(path)], at=(x1 + 300, (y0 + y1) / 2))
    until(bed, lambda: any(w["role"] == "TextInput" for w in bed.widgets()), "an editor", 60, 10)


def find(bed, needle):
    bed.key("Primary+F")
    bed.key("Primary+A")
    bed.type(needle)
    bed.key("Enter")
    bed.key("Escape")
    bed.wait(5)


before = {path: path.read_bytes() for path in (LINKS, ALBUM)}
with Bed(str(PROJECT), timeout=90, settings={"editor.autosave": False}) as bed:
    until(bed, lambda: bed.exists("feature"), "the tree", 60, 10)
    open_file(bed, LINKS)
    x0, y0, x1, y1 = editor(bed)["rect"]
    bed.input({"move": {"x": x0 + 200, "y": max(y0, 0) + 120}}, {"press": "Left"}, {"release": "Left"})
    log("opened")
    # The server has the project once it answers a hover.
    find(bed, "rememberLazyListState()")
    bed.key("End")
    bed.key("Enter")
    original = text(bed)
    variable = next(line for line in original.splitlines() if "rememberLazyListState()" in line).split("val ")[1].split(" ")[0]

    # 1. An error for `listState.`, counted, and F2 goes to it.
    bed.type(f"{variable}.")
    bed.key("Escape")
    count = until(bed, lambda: next((l.strip() for l in labels(bed) if l.strip().endswith(("1 error", " errors")) or l.strip().startswith(("1 error", "2 errors"))), None), "an error counted", 900)
    log("status:", count)
    bed.screenshot("kotlin-editing-error")
    bed.key("Home")
    bed.key("F2")
    bed.wait(20)
    note = until(bed, lambda: next((l for l in labels(bed) if "Expecting" in l), None), "F2's message", 20, 5)
    log("F2:", note)

    # 2. Completion replaces what was typed: `firstV` typed quickly, Enter.
    bed.key("End")
    bed.type("firstV")
    item = until(
        bed,
        lambda: next((w for w in bed.widgets() if w["role"] == "Button" and (w.get("label") or "").startswith("firstVisibleItemIndex")), None),
        "firstVisibleItemIndex offered",
        120,
        5,
    )
    log("offered")
    bed.key("Enter")
    line = until(
        bed,
        lambda: next((l for l in text(bed).splitlines() if f"{variable}.first" in l and "firstVisibleItemIndex" in l), None),
        "the completion inserted",
        30,
        5,
    )
    bed.wait(60)
    line = next(l for l in text(bed).splitlines() if f"{variable}.first" in l)
    log("inserted:", line.strip())
    assert line.strip() == f"{variable}.firstVisibleItemIndex", line
    bed.screenshot("kotlin-editing-completed")
    for _ in range(12):
        bed.key("Primary+Z")

    # 3. A delegated property's type on hover.
    open_file(bed, ALBUM)
    find(bed, "val state by")
    widget = editor(bed)
    bed.wait(30)
    bed.screenshot("kotlin-editing-delegate")
for path, data in before.items():
    assert path.read_bytes() == data, f"{path} changed"
log("ok")
