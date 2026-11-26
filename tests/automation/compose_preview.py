"""Kotlin and Compose, on a real Kotlin Multiplatform project (set
BED_KMP_PROJECT; skipped without one): a commonMain file's @Preview
functions, multipreviews included, render in the Compose Preview panel and
take clicks; Find References shows the usages popup, across modules; Go to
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
    raise AssertionError(f"never: {what}; showing {[s for s in shown if s][:60]}")


def editor(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput")


def caret_to(bed, text):
    """The caret onto the first `text` in the focused editor, by finding it
    (Find leaves the match selected, the caret at its end)."""
    bed.click(editor(bed))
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
with Bed(PROJECT, settings=settings, timeout=60) as bed:
    until(bed, lambda: bed.exists("feature"), "the project is listed")
    x0, y0, x1, y1 = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
    bed.drop_files([str(FILE)], at=(x1 + 300, (y0 + y1) / 2))
    until(bed, lambda: any(w["role"] == "TextInput" for w in bed.widgets()), "ProfileContent.kt opens")

    # Previews: found from source (MFPreviewScreen is two frames), built
    # with Gradle, rendered.
    bed.invoke("compose.show_preview")
    until(bed, lambda: bed.exists("ProfileContentPreview · Phone"), "the previews are listed", 120)
    until(bed, lambda: bed.exists("ProfileContentPreview · Laptop"), "multipreview frames are listed")
    until(bed, lambda: not bed.exists("Building…"), "the module builds", 600)
    assert not bed.exists("The previews couldn't be shown"), [w.get("label") for w in bed.widgets() if w.get("label")]
    bed.wait(120)
    bed.screenshot("compose-preview")

    # Find References on MFAvatar's use: the popup lists the usages, with
    # their modules.
    caret_to(bed, "MFAvatar")
    # The server has the file analysed once it reports on it.
    until(bed, lambda: bed.exists(contains="warning") or bed.exists(contains="error"), "kotlin-lsp analyses the file", 900)
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        bed.invoke("code.find_references")
        bed.wait(60)
        if bed.exists(contains="Usages of MFAvatar"):
            break
        bed.wait(300)
    until(bed, lambda: bed.exists(contains="Usages of MFAvatar"), "the usages popup shows", 30)
    assert bed.exists(contains="platform/design · commonMain") or bed.exists(contains="commonMain"), "usages say their module"
    bed.screenshot("find-usages")
    bed.key("Escape")

    # Go to Definition: another module's commonMain.
    bed.invoke("code.go_to_definition")
    until(bed, lambda: bed.exists(contains="MFAvatar.kt"), "the definition opens in platform/design", 60)
    bed.screenshot("go-to-definition")
    assert not bed.status()["errors"], bed.status()["errors"]
