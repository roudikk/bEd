"""Editing Kotlin as in IntelliJ, against kotlin-lsp on a real Kotlin
Multiplatform project (set BED_KMP_PROJECT; skipped without one). Nothing is
saved: the project is left as it was.

- Go to Definition on a declaration lists its usages.
- Typing a name lists completions, each overload a row with its parameters;
  they're filtered as the typing goes on; Enter inserts the first (kotlin-lsp
  inserts through a command bEd runs), Tab replaces, Escape closes.
"""
import os
import time
from pathlib import Path
from bed import Bed

PROJECT = os.environ.get("BED_KMP_PROJECT", r"C:\Users\Administrator\Documents\GitHub\Omorfia-One")
FILE = Path(PROJECT) / "feature/album/impl/src/commonMain/kotlin/com/roudikk/omorfia/one/feature/album/impl/album/AlbumContent.kt"
if not FILE.exists():
    print("skipped: no Kotlin Multiplatform project")
    raise SystemExit(0)


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    bed.screenshot("kotlin-editing-failed")
    raise AssertionError(f"never: {what}")


def text(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput").get("value") or ""


def rows(bed, word):
    """The completion list's rows starting with `word`."""
    return [w for w in bed.widgets() if w["role"] == "Button" and (w.get("label") or "").startswith(word)]


def find(bed, needle):
    """The caret just after `needle`."""
    bed.key("Primary+F")
    bed.type(needle)
    bed.key("Enter")
    bed.key("Escape")
    bed.wait(5)


before = FILE.read_bytes()
with Bed(PROJECT, timeout=60, settings={"editor.autosave": False}) as bed:
    until(bed, lambda: bed.exists("feature"), "the project is listed")
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
    bed.drop_files([str(FILE)], at=(x1 + 300, (y0 + y1) / 2))
    until(bed, lambda: any(w["role"] == "TextInput" for w in bed.widgets()), "AlbumContent.kt opens")
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w["role"] == "TextInput")["rect"]
    bed.input({"move": {"x": x0 + 120, "y": y0 + 60}}, {"press": "Left"}, {"release": "Left"})

    # On a declaration, Go to Definition (and Ctrl+click) lists its usages.
    find(bed, "fun ColumnScope.contentColumn")
    deadline = time.monotonic() + 600
    while not bed.exists(contains="2 usages"):
        assert time.monotonic() < deadline, "the usages of contentColumn never showed"
        bed.invoke("code.go_to_definition")
        bed.wait(300)
    bed.screenshot("kotlin-editing-usages")
    bed.key("Escape")

    # Completions as a name is typed.
    find(bed, "if (state.album != null) {")
    bed.key("End")
    bed.key("Enter")
    for letter in "remember":
        bed.type(letter)
        time.sleep(0.12)
    until(bed, lambda: len(rows(bed, "remember")) >= 2, "remember is offered", seconds=120)
    labels = [w["label"] for w in rows(bed, "remember")]
    assert labels.count("remember") >= 2, f"each overload is a row: {labels}"
    bed.screenshot("kotlin-editing-completion")
    bed.key("Enter")
    until(bed, lambda: "remember {  }" in text(bed), "Enter inserts remember's first overload", seconds=30)

    bed.key("End")
    bed.key("Enter")
    for letter in "rememberLazyL":
        bed.type(letter)
        time.sleep(0.12)
    until(bed, lambda: rows(bed, "rememberLazyListState"), "rememberLazyListState is offered", seconds=60)
    bed.key("Tab")
    until(bed, lambda: "rememberLazyListState()" in text(bed), "Tab inserts it", seconds=30)

    bed.key("End")
    bed.key("Enter")
    for letter in "mutableSt":
        bed.type(letter)
        time.sleep(0.12)
    until(bed, lambda: rows(bed, "mutableState"), "mutableState… is offered", seconds=60)
    bed.key("Escape")
    until(bed, lambda: not rows(bed, "mutableState"), "Escape closes the list")
    assert "mutableSt\n" in text(bed).replace("\r\n", "\n"), "nothing was inserted"
    print("ok: usages listed; completions offered, filtered, inserted with Enter and Tab, closed with Escape")

assert FILE.read_bytes() == before, "the project's file was changed"
