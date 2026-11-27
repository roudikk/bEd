"""Code actions, rename, find references and formatting with rust-analyzer:
Find References lists uses in a References panel; F2 renames across files
(the open one stays unsaved, the other is written); formatting tidies the
file; Cmd+. offers code actions, and choosing one applies it. Needs
rust-analyzer installed."""
import shutil
import tempfile
import time
from pathlib import Path
from bed import Bed

if not shutil.which("rust-analyzer") and not (Path.home() / ".cargo/bin/rust-analyzer").exists():
    print("skipped: rust-analyzer isn't installed")
    raise SystemExit(0)

MAIN = """mod other;

fn main() {
    other::helper();
    let count:u32=7;
    println!("{}", count);
}
"""


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    bed.screenshot("code-actions-failed")
    raise AssertionError(f"never: {what}")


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


def row(bed, name):
    return min(bed.find_all(name), key=lambda widget: widget["rect"][0])


def tab(bed, name):
    return max(bed.find_all(name), key=lambda widget: widget["rect"][0])


def editor(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput" and w["rect"][0] > 200)


def text(bed):
    """The focused area's editor's text; none between frames that show one."""
    try:
        return editor(bed).get("value") or ""
    except StopIteration:
        return ""


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
    (root / "src").mkdir()
    (root / "src" / "main.rs").write_text(MAIN)
    (root / "src" / "other.rs").write_text("pub fn helper() {}\n")

    # Autosave off: the open file has to stay unsaved after the rename.
    with Bed(folder, settings={"editor.autosave": False}) as bed:
        until(bed, lambda: bed.exists("src"), "the root is listed")
        bed.click(row(bed, "src"))
        until(bed, lambda: bed.exists("main.rs"), "src opens")
        x0, y0, x1, y1 = row(bed, "main.rs")["rect"]
        at = {"move": {"x": (x0 + x1) / 2, "y": (y0 + y1) / 2}}
        bed.input(at, {"press": "Left"}, {"release": "Left"}, {"press": "Left"}, {"release": "Left"})
        # Ready and not loading.
        settled(bed)

        # The caret onto `helper` (line 4, column 13).
        for _ in range(3):
            bed.key("ArrowDown")
        for _ in range(12):
            bed.key("ArrowRight")
        # IntelliJ's Find Usages: its one other usage (the definition) is
        # gone to at once, rather than listed. Asked again while the server
        # still says it's loading.
        for _ in range(6):
            bed.key("Shift+F12")
            try:
                until(bed, lambda: text(bed).startswith("pub fn helper"), "the only other usage is shown", 10)
                break
            except AssertionError:
                continue
        until(bed, lambda: text(bed).startswith("pub fn helper"), "the only other usage is shown", 1)
        bed.screenshot("code-actions-references")

        # Back to main.rs; F2 renames `helper` to `assist` everywhere.
        bed.click(tab(bed, "main.rs"))
        until(bed, lambda: editor(bed)["focused"], "main.rs is focused")
        bed.key("F2")
        until(bed, lambda: any(w.get("value") == "helper" for w in bed.widgets()), "the rename box")
        bed.key("Primary+A")
        bed.type("assist")
        bed.screenshot("code-actions-rename")
        bed.key("Enter")
        until(bed, lambda: "other::assist();" in text(bed), "main.rs is renamed")
        # other.rs is open (Find Usages went there): renamed there, unsaved,
        # like main.rs.
        assert "helper" in (root / "src" / "main.rs").read_text(), "main.rs was saved"
        assert "helper" in (root / "src" / "other.rs").read_text(), "other.rs was saved"
        bed.click(tab(bed, "other.rs"))
        until(bed, lambda: text(bed).startswith("pub fn assist()"), "other.rs is renamed")
        bed.click(tab(bed, "main.rs"))
        until(bed, lambda: editor(bed)["focused"] and "other::assist();" in text(bed), "back in main.rs")

        # Formatting.
        bed.key("Primary+Shift+I")
        until(bed, lambda: "let count: u32 = 7;" in text(bed), "formatted")

        # Cmd+. offers code actions; Escape closes them.
        # On `assist` (line 4) again.
        bed.key("Primary+Home")
        for _ in range(3):
            bed.key("ArrowDown")
        for _ in range(12):
            bed.key("ArrowRight")
        before = {w.get("label") for w in bed.widgets()}
        bed.key("Primary+Period")
        until(bed, lambda: {w.get("label") for w in bed.widgets()} - before - {None},
              "code actions are offered")
        bed.wait(20)  # past its opening animation
        bed.screenshot("code-actions-menu")
        # Fold arrows can come and go as the file is reanalysed: not offers.
        offered = {label for label in {w.get("label") for w in bed.widgets()} - before - {None}
                   if not label.startswith(("Fold line", "Unfold line"))}
        bed.key("Escape")
        until(bed, lambda: not ({w.get("label") for w in bed.widgets()} & offered), "the menu closes")
        # Again, and Enter takes the first: rust-analyzer fills in its edit only
        # when it's chosen (resolving it).
        bed.key("Primary+Period")
        until(bed, lambda: bed.exists("Replace qualified path with use"), "code actions again")
        first = next(w for w in bed.widgets() if w.get("label") == "Replace qualified path with use")
        bed.click(first)
        until(bed, lambda: "use crate::other::assist;" in text(bed), "the code action is applied")
        assert not bed.status()["errors"], bed.status()["errors"]
