"""Kotlin and Compose, on a real Kotlin Multiplatform project (set
BED_KMP_PROJECT; skipped without one): a commonMain file's @Preview
functions, multipreviews included, render beside the code in the editor
itself (Code, Split and Design at its top right, as IntelliJ's); Find References shows the usages popup, across modules; Go to
Definition reaches another module's commonMain, and a library's source.

Needs a JDK (JAVA_HOME, or IntelliJ's or Android Studio's) and kotlin-lsp
(on the PATH, or BED_KOTLIN_LSP: its launcher)."""
import os
import time
from pathlib import Path
from bed import Bed

PROJECT = os.environ.get("BED_KMP_PROJECT", r"C:\Users\Administrator\Documents\GitHub\Omorfia-One")
FILE = Path(PROJECT) / "feature/profile/impl/src/commonMain/kotlin/com/roudikk/omorfia/one/feature/profile/impl/ProfileContent.kt"
SERVER = os.environ.get("BED_KOTLIN_LSP", r"F:\Tools\kotlin-lsp\bin\intellij-server.exe")
if not FILE.exists():
    print("skipped: no Kotlin Multiplatform project to preview")
    raise SystemExit(0)


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    shown = [w.get("label") or w.get("value") for w in bed.widgets()]
    bed.screenshot("compose-preview-failed")
    raise AssertionError(f"never: {what}; showing {[s for s in shown if s][:60]}")


def editor(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput")


def caret_to(bed, text):
    """The caret onto the first `text` in the focused editor, by finding it
    (Find leaves the match selected, the caret at its end)."""
    # Into the editor's text, so it has the keys (not the preview beside it).
    x0, y0, x1, y1 = editor(bed)["rect"]
    bed.input({"move": {"x": x0 + 120, "y": y0 + 60}}, {"press": "Left"}, {"release": "Left"})
    bed.wait(5)
    bed.key("Primary+Home")
    bed.key("Primary+F")
    bed.type(text)
    bed.key("Enter")
    bed.key("Escape")
    bed.wait(5)


# Forward slashes: the settings file's strings take them as they are.
server = SERVER.replace("\\", "/")
# Setting values are RON, as the settings file has them.
settings = {"language_servers": f'{{"kotlin-lsp": (program: Some("{server}"))}}'} if Path(SERVER).exists() else {}
# Nothing typed may reach the project's files.
settings["editor.autosave"] = False
with Bed(PROJECT, settings=settings, timeout=60) as bed:
    until(bed, lambda: bed.exists("feature"), "the project is listed")
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
    bed.drop_files([str(FILE)], at=(x1 + 300, (y0 + y1) / 2))
    until(bed, lambda: any(w["role"] == "TextInput" for w in bed.widgets()), "ProfileContent.kt opens")

    # Previews: found from source (MFPreviewScreen is two frames), shown
    # beside the code by themselves, built with Gradle, rendered.
    until(bed, lambda: bed.exists("Split"), "the editor offers Code, Split and Design", 120)
    until(bed, lambda: bed.exists("ProfileContentPreview · Phone"), "the previews are listed", 120)
    # Multipreview frames too (frames out of view aren't drawn: count them).
    def frames():
        counts = [t for t in ((w.get("label") or w.get("value") or "") for w in bed.widgets()) if t.endswith(" previews")]
        return counts and int(counts[0].split()[0]) >= 2
    until(bed, frames, "multipreview frames are listed")
    until(bed, lambda: not bed.exists("Building…") and not bed.exists("Rendering…"), "the previews render", 900)
    assert not bed.exists("The previews couldn't be shown"), [w.get("label") for w in bed.widgets() if w.get("label")]
    bed.wait(120)
    bed.screenshot("compose-preview")

    # Find References on MFAvatar's use: the popup lists the usages, with
    # their modules.
    caret_to(bed, "MFAvatar")
    # Asked again until kotlin-lsp has the project (a request while it's still
    # importing answers that it's loading); only the latest answer shows.
    deadline = time.monotonic() + 900
    while not bed.exists(contains="Usages of MFAvatar"):
        if time.monotonic() > deadline:
            until(bed, lambda: False, "the usages popup shows", 0)
        bed.invoke("code.find_references")
        for _ in range(30):
            if bed.exists(contains="Usages of MFAvatar"):
                break
            bed.wait(10)
    assert bed.exists(contains="· commonMain", visible=False), "usages say their module and source set"
    bed.wait(30)  # past its fade-in
    bed.screenshot("find-usages")
    bed.key("Escape")

    # Go to Definition: another module's commonMain.
    bed.invoke("code.go_to_definition")
    until(bed, lambda: bed.exists(contains="MFAvatar.kt"), "the definition opens in platform/design", 60)
    bed.screenshot("go-to-definition")
    assert not bed.status()["errors"], bed.status()["errors"]
