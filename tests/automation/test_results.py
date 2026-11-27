"""Test Results, as IntelliJ's test runner: tests run from the gutter show in
a tree, the selected one's message and trace beside it.

- A failed test is selectable like any other; selecting it shows its message
  first, Expected/Actual with "<Click to see difference>" (which opens a
  comparison), then its trace, whose frames into the project are links that
  open the file at their line.
- A single click shows the test in its file but keeps the focus in the tree
  (the panel's area stays focused, the editor's doesn't take it, nothing
  flashes); a double-click goes there.
- The Run tab's Rerun updates the results as the gutter does.

Rust: a small Cargo package made here. Kotlin/JVM: a small Gradle build made
here, when BED_GRADLE_WRAPPER names a build whose Gradle wrapper
(gradlew, gradle/wrapper) to copy (and its Gradle cache has the Kotlin JVM
plugin, BED_KOTLIN_VERSION, default 2.4.10, and kotlin-test-junit).

Screenshots of each step go to target/automation/test-results-*.png."""
import os
import shutil
import sys
import tempfile
import time
from pathlib import Path
from bed import Bed

SETTINGS = {"editor.autosave": False}

LIB = """pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        assert_eq!(add(1, 2), 3);
    }

    #[test]
    fn breaks() {
        assert_eq!(add(1, 2), 4);
    }
}
"""


def text(widget):
    return widget.get("label") or widget.get("value") or ""


def until(bed, check, what, seconds=240, shot="test-results-failed"):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    bed.screenshot(shot)
    labels = [text(w) for w in bed.widgets() if text(w)]
    raise AssertionError(f"never: {what}; labels: {labels[:80]}")


# How a Test Results row (egui's SelectableLabel) shows to AccessKit.
ROW_ROLES = ("SelectableLabel", "Button", "ToggleButton", "ListBoxOption", "TreeItem")


def selected(widget):
    return bool(widget.get("selected")) or widget.get("toggled") == "True"


def run_mark(bed, label):
    """Click a gutter mark, and Run in its menu if it opens one (Run/Debug)."""
    bed.click(bed.find(label))
    bed.wait(5)
    items = bed.find_all(label)
    if len(items) > 1:
        bed.click(items[-1])


def row(bed, name):
    """A Test Results row (a test's or a file's)."""
    # Selectable: it says whether it's selected (a breadcrumb's doesn't).
    found = [w for w in bed.find_all(name) if w["role"] in ROW_ROLES and w.get("toggled") is not None]
    assert found, f"no row {name}: {[(w['role'], text(w)) for w in bed.find_all(name)]}"
    return found[0]


def show_results(bed):
    """Bring the Test Results tab to the front."""
    tabs = bed.find_all("Test Results")
    bed.click(tabs[0])
    bed.wait(5)


def summary(bed):
    return [text(w) for w in bed.widgets() if text(w).startswith("Tests ")]


def editor_focused(bed):
    return any(w["role"] == "TextInput" and w.get("focused") for w in bed.widgets())


def caret_line(bed):
    for w in bed.widgets():
        label = text(w)
        if label.startswith("Ln "):
            return int(label.split(",")[0][3:])
    return None


def scrolled_to(bed, label, pane):
    """Widget `label`, scrolling the pane with `pane` (a widget's text) in
    it down to it."""
    at = bed.find(contains=pane)
    for _ in range(30):
        if bed.exists(label):
            return bed.find(label)
        bed.scroll(-120, at=at)
    return bed.find(label)


def rerun_from_run_tab(bed, tab):
    """The Run tab `tab` to the front, then its header's Rerun."""
    bed.click(bed.find_all(tab)[0])
    bed.wait(5)
    # The header's Rerun tile (named by its icon), left of Stop.
    bed.click(bed.find("Rerun") if bed.exists("Rerun") else bed.find("rotate-ccw", role="Button"))


def rust(folder):
    (folder / "src").mkdir()
    (folder / "Cargo.toml").write_text('[package]\nname = "results_sample"\nversion = "0.1.0"\nedition = "2021"\n')
    lib = folder / "src" / "lib.rs"
    lib.write_text(LIB)
    with Bed(str(folder), timeout=60, settings=SETTINGS) as bed:
        until(bed, lambda: bed.exists("src"), "the files listed", 60)
        bed.drop_files([str(lib)], at=(700, 300))
        until(bed, lambda: bed.exists("Run 'tests'"), "the gutter's marks", 60)
        run_mark(bed, "Run 'tests'")
        until(bed, lambda: "Tests failed: 1, passed: 1 of 2 tests" in summary(bed), "the first run's results")
        show_results(bed)
        # The failed test is selectable, and selecting it keeps the focus here.
        bed.click(row(bed, "tests::breaks"))
        frames = [bed.screenshot(f"test-results-rust-click-{i}") for i in range(4)]
        assert selected(row(bed, "tests::breaks")), f"the failed test wasn't selected: {row(bed, 'tests::breaks')}"
        assert not editor_focused(bed), "a single click moved the focus to the editor"
        # What it said: the message first, Expected/Actual, the panic's place a link.
        until(bed, lambda: bed.exists(contains="assertion `left == right` failed"), "the failure's message", 120)
        assert bed.exists("Expected :4") and bed.exists("Actual   :3"), "no Expected/Actual"
        bed.screenshot("test-results-rust-failure")
        bed.click("<Click to see difference>")
        until(bed, lambda: bed.exists("Comparison Failure"), "the comparison", 10)
        bed.screenshot("test-results-rust-difference")
        bed.key("Escape")
        until(bed, lambda: not bed.exists("Comparison Failure"), "Escape closing the comparison", 10)
        link = bed.find(r"src\lib.rs:16:9" if sys.platform == "win32" else "src/lib.rs:16:9")
        bed.screenshot("test-results-rust-link")
        bed.click(link)
        until(bed, lambda: editor_focused(bed) and caret_line(bed) == 16, "the link opening lib.rs at line 16", 10)
        # A passed test selects too; Enter (or a double-click) goes to it, focused.
        show_results(bed)
        bed.click(row(bed, "tests::adds"))
        assert selected(row(bed, "tests::adds"))
        assert not editor_focused(bed)
        bed.key("Enter")
        until(bed, lambda: editor_focused(bed) and caret_line(bed) == 10, "Enter going to adds", 10)
        # Up and Down move through the tree, keeping the focus there.
        show_results(bed)
        bed.click(row(bed, "tests::adds"))
        bed.key("Up")
        assert selected(row(bed, "tests::breaks")), "Up didn't select the test above"
        assert not editor_focused(bed)
        until(bed, lambda: caret_line(bed) == 15, "Up showing breaks in its file", 10)
        # Fixed on disk, rerun from the Run tab: the results update.
        lib.write_text(LIB.replace("add(1, 2), 4)", "add(1, 2), 3)"))
        bed.wait(30)
        rerun_from_run_tab(bed, "Test tests")
        until(bed, lambda: "Tests passed: 2 of 2 tests" in summary(bed), "the Run tab's rerun's results")
        # And back to failing, rerun again from the Run tab.
        lib.write_text(LIB)
        bed.wait(30)
        rerun_from_run_tab(bed, "Test tests")
        until(bed, lambda: "Tests failed: 1, passed: 1 of 2 tests" in summary(bed), "the second rerun's results")
        show_results(bed)
        bed.screenshot("test-results-rust-rerun")
    print("rust: ok")


GRADLE_BUILD = """plugins {
    kotlin("jvm") version "%s"
}

repositories {
    mavenCentral()
}

dependencies {
    testImplementation(kotlin("test-junit"))
}

tasks.test {
    useJUnit()
}
"""

CALC = """package com.example

object Calc {
    fun add(a: Int, b: Int): Int = a + b

    fun ratio(a: Int, b: Int): Int {
        return a / b
    }
}
"""

CALC_TEST = """package com.example

import kotlin.test.Test
import kotlin.test.assertEquals

class CalcTest {
    @Test
    fun adds() {
        assertEquals(3, Calc.add(1, 2))
    }

    @Test
    fun breaks() {
        assertEquals(4, Calc.add(1, 2))
    }

    @Test
    fun divides() {
        assertEquals(0, Calc.ratio(1, 0))
    }
}
"""


def gradle(folder, wrapper):
    shutil.copy(wrapper / "gradlew", folder)
    shutil.copy(wrapper / "gradlew.bat", folder)
    shutil.copytree(wrapper / "gradle" / "wrapper", folder / "gradle" / "wrapper")
    (folder / "settings.gradle.kts").write_text('rootProject.name = "results-sample"\n')
    (folder / "build.gradle.kts").write_text(GRADLE_BUILD % os.environ.get("BED_KOTLIN_VERSION", "2.4.10"))
    main = folder / "src" / "main" / "kotlin" / "com" / "example"
    test = folder / "src" / "test" / "kotlin" / "com" / "example"
    main.mkdir(parents=True)
    test.mkdir(parents=True)
    (main / "Calc.kt").write_text(CALC)
    source = test / "CalcTest.kt"
    source.write_text(CALC_TEST)
    with Bed(str(folder), timeout=60, settings=SETTINGS) as bed:
        until(bed, lambda: bed.exists("src"), "the files listed", 60)
        bed.drop_files([str(source)], at=(700, 300))
        until(bed, lambda: bed.exists("Run 'CalcTest'"), "the gutter's marks", 300)
        run_mark(bed, "Run 'CalcTest'")
        until(bed, lambda: "Tests failed: 2, passed: 1 of 3 tests" in summary(bed), "the first run's results", 600)
        show_results(bed)
        bed.click(row(bed, "breaks"))
        assert selected(row(bed, "breaks"))
        assert not editor_focused(bed)
        until(bed, lambda: bed.exists("Expected :4") and bed.exists("Actual   :3"), "Expected/Actual", 10)
        assert bed.exists("<Click to see difference>")
        bed.screenshot("test-results-gradle-failure")
        # The test's own frame is a link; JUnit's and the JDK's fold away
        # (IntelliJ's "<N internal lines>").
        assert not bed.exists("Assert.java:89")
        assert bed.exists(contains="internal lines>")
        bed.click(scrolled_to(bed, "CalcTest.kt:14", "Expected :4"))
        until(bed, lambda: editor_focused(bed) and caret_line(bed) == 14, "CalcTest.kt:14 opening", 10)
        # A frame in the main sources opens that file.
        show_results(bed)
        bed.click(row(bed, "divides"))
        until(bed, lambda: bed.exists("Calc.kt:7", visible=False), "the frame in Calc.kt", 10)
        bed.click(scrolled_to(bed, "Calc.kt:7", "ArithmeticException"))
        until(bed, lambda: editor_focused(bed) and caret_line(bed) == 7 and bed.exists("Calc.kt"), "Calc.kt:7 opening", 10)
        # Fixed on disk, rerun from the Run tab.
        source.write_text(CALC_TEST.replace("assertEquals(4,", "assertEquals(3,"))
        bed.wait(30)
        rerun_from_run_tab(bed, "Run Test CalcTest")
        until(bed, lambda: "Tests failed: 1, passed: 2 of 3 tests" in summary(bed), "the Run tab's rerun's results", 600)
        show_results(bed)
        bed.screenshot("test-results-gradle-rerun")
    print("gradle: ok")


with tempfile.TemporaryDirectory(prefix="bed-test-results-") as temporary:
    folder = Path(temporary) / "rust"
    folder.mkdir()
    if "--gradle-only" not in sys.argv:
        rust(folder)
    wrapper = os.environ.get("BED_GRADLE_WRAPPER")
    if wrapper:
        folder = Path(temporary) / "gradle"
        folder.mkdir()
        gradle(folder, Path(wrapper))
    else:
        print("gradle: skipped (set BED_GRADLE_WRAPPER to a build with a Gradle wrapper)")
print("ok")
