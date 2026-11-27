"""A Kotlin Multiplatform project as it's first opened, nothing configured
(set BED_KMP_PROJECT; skipped without one): kotlin-lsp is found where its
archive was unpacked, a file with previews opens them beside it, and Go to
Definition reaches another module."""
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
    shown = [w.get("label") or w.get("value") for w in bed.widgets()]
    bed.screenshot("kotlin-project-failed")
    raise AssertionError(f"never: {what}; showing {[s for s in shown if s][:60]}")


# Nothing typed may reach the project's files.
with Bed(PROJECT, timeout=60, settings={"editor.autosave": False}) as bed:
    until(bed, lambda: bed.exists("feature"), "the project is listed")
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
    bed.drop_files([str(FILE)], at=(x1 + 300, (y0 + y1) / 2))
    until(bed, lambda: any(w["role"] == "TextInput" for w in bed.widgets()), "AlbumContent.kt opens")
    # Previews open by themselves, beside the editor, which keeps the focus.
    until(bed, lambda: bed.exists(contains="AlbumContentPreview", visible=False), "previews open", 300)
    # The caret onto `AlbumPhoto(` in the preview function, then Go to Definition.
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w["role"] == "TextInput")["rect"]
    bed.input({"move": {"x": x0 + 120, "y": y0 + 60}}, {"press": "Left"}, {"release": "Left"})
    bed.wait(5)
    bed.key("Primary+End")
    bed.key("Primary+F")
    bed.type("val photo = AlbumPhoto")
    bed.key("Enter")
    bed.key("Escape")
    bed.wait(5)
    deadline = time.monotonic() + 300
    while not bed.exists(contains="AlbumPhoto.kt", visible=False):
        if time.monotonic() > deadline:
            bed.screenshot("kotlin-project-failed")
            raise AssertionError("Go to Definition never reached AlbumPhoto.kt")
        bed.invoke("code.go_to_definition")
        bed.wait(300)
    bed.screenshot("kotlin-project")
    # The build's detekt lints the open files (asking the build how takes a
    # Gradle run the first time).
    deadline = time.monotonic() + 600
    while "finding(s)" not in Path(bed.log_path).read_text(errors="replace"):
        if time.monotonic() > deadline:
            raise AssertionError("detekt never linted the open files")
        bed.wait(60)
    print("ok: kotlin-lsp found, previews opened, definition reached, detekt linted")
