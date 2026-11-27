"""The debugger, as IntelliJ's: a click by a line's number sets a breakpoint
(kept with the workspace, moved with its line as the text is edited, its
condition set from a right-click); a run mark's menu has Debug; the
program stops there with its line in blue, its variables in the Debug
window and at the ends of lines; F8 steps, a watch reads a path, F9 runs
on to the end. Ctrl+F8 toggles a breakpoint at the caret.

Rust: a sample made here, built with Cargo, run under lldb (lldb-dap, or
bEd's adapter in lldb's Python where lldb-dap won't start). Needs LLVM.

Kotlin: a Gradle sample made here, run with its JVM waiting for bEd over
JDWP. Needs a Gradle build to borrow the wrapper from (BED_GRADLE_PROJECT,
as gradle_run.py), and its Kotlin version cached (BED_KOTLIN_VERSION, else
its version catalog's); skipped without one."""
import os
import re
import shutil
import sys
import tempfile
import time
from pathlib import Path
from bed import Bed

RUST_MAIN = """struct Point {
    x: i32,
    y: i32,
}

fn total(numbers: &[i32]) -> i32 {
    let mut sum = 0;
    for n in numbers {
        sum += n;
    }
    sum
}

fn main() {
    let name = String::from("bEd");
    let numbers = vec![1, 2, 3, 4];
    let point = Point { x: 3, y: 4 };
    let sum = total(&numbers);
    println!("{name}: {sum} at {} {}", point.x, point.y);
    let doubled = sum * 2;
    println!("doubled {doubled}");
}
"""

KOTLIN_MAIN = """package sample

data class Point(val x: Int, val y: Int)

fun total(numbers: List<Int>): Int {
    var sum = 0
    for (n in numbers) {
        sum += n
    }
    return sum
}

fun main() {
    val name = "bEd"
    val numbers = listOf(1, 2, 3, 4)
    val point = Point(3, 4)
    val sum = total(numbers)
    println("$name: $sum at $point")
    val doubled = sum * 2
    println("doubled $doubled")
}
"""


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    bed.screenshot(f"debugger-never-{what.replace(' ', '-')}")
    raise AssertionError(f"never: {what}")


def texts(bed):
    return [w.get("label") or w.get("value") or "" for w in bed.widgets()]


def has(bed, text):
    return any(text in t for t in texts(bed))


def row(bed, name):
    return min(bed.find_all(name), key=lambda w: w["rect"][0])


def open_file(bed, folders, name, shows):
    """Open `name` from the Files tree, expanding `folders` (which the tree
    may show joined: `src/main/kotlin`)."""
    folders = list(folders)
    while folders:
        joined = ["/".join(folders[:count]) for count in range(len(folders), 0, -1)]
        until(bed, lambda: any(bed.exists(label) for label in joined), f"{folders[0]} is listed")
        label = next(label for label in joined if bed.exists(label))
        bed.click(row(bed, label))
        folders = folders[label.count("/") + 1:]
    until(bed, lambda: bed.exists(name), f"{name} is listed")
    x0, y0, x1, y1 = row(bed, name)["rect"]
    at = {"move": {"x": (x0 + x1) / 2, "y": (y0 + y1) / 2}}
    bed.input(at, {"press": "Left"}, {"release": "Left"}, {"press": "Left"}, {"release": "Left"})
    until(bed, lambda: has(bed, shows), f"{name} opens")
    bed.wait(20)


def debug_main(bed):
    bed.click(bed.find("Run 'main'"))
    until(bed, lambda: bed.exists("Debug 'main'"), "the run mark's menu opens", 10)
    bed.click(bed.find("Debug 'main'"))


def rust(folder):
    root = Path(folder) / "sample"
    (root / "src").mkdir(parents=True)
    (root / "Cargo.toml").write_text(
        '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n\n[workspace]\n')
    (root / "src" / "main.rs").write_text(RUST_MAIN)
    config = Path(folder) / "config"
    with Bed(root, settings={"editor.autosave": False}, name="debugger-rust", config=config) as bed:
        open_file(bed, ["src"], "main.rs", "fn total")
        # A breakpoint on `let sum = total(&numbers);`, line 18 ...
        bed.click(bed.find("Set a breakpoint at line 18"))
        until(bed, lambda: bed.exists("Breakpoint at line 18"), "the breakpoint is set")
        # ... moves down with its line when one is typed above it.
        x0, y0, x1, y1 = bed.find("Breakpoint at line 18")["rect"]
        editor = next(w for w in bed.widgets() if w["role"] == "TextInput" and "fn total" in (w.get("value") or ""))
        bed.click((editor["rect"][0] + 30, (y0 + y1) / 2 - (y1 - y0)))
        bed.key("End")
        bed.key("Enter")
        until(bed, lambda: bed.exists("Breakpoint at line 19"), "the breakpoint moves with its line")
        bed.key("Primary+Z")
        until(bed, lambda: bed.exists("Breakpoint at line 18"), "it moves back with the undo")
        # Ctrl+F8 at the caret (line 17) sets one, and again removes it.
        bed.key("Primary+F8")
        until(bed, lambda: bed.exists("Breakpoint at line 17"), "Ctrl+F8 sets a breakpoint", 10)
        bed.key("Primary+F8")
        until(bed, lambda: not bed.exists("Breakpoint at line 17"), "Ctrl+F8 removes it", 10)
        # A condition, from a right-click.
        bed.click(bed.find("Breakpoint at line 18"), button="Right")
        until(bed, lambda: has(bed, "Condition:"), "the breakpoint's settings open", 10)
        bed.type("numbers.len == 4")
        bed.key("Enter")
        bed.wait(5)
        bed.screenshot("debugger-rust-breakpoint")

        debug_main(bed)
        until(bed, lambda: has(bed, "Suspended"), "it stops at the breakpoint", 180)
        until(bed, lambda: has(bed, 'name = "bEd"'), "its variables show", 30)
        assert has(bed, "suspended at") and has(bed, "main.rs:18"), texts(bed)
        bed.screenshot("debugger-rust-suspended")
        # A watch, evaluated by lldb.
        bed.click(bed.find("Add a watch"))
        bed.type("numbers.len")
        bed.key("Enter")
        until(bed, lambda: has(bed, "numbers.len = 4"), "the watch's value shows", 30)
        # F8: over `total`, to the next line.
        bed.key("F8")
        until(bed, lambda: has(bed, "main.rs:19"), "a step over moves the line", 60)
        until(bed, lambda: has(bed, "sum = 10"), "sum is computed", 30)
        bed.screenshot("debugger-rust-stepped")
        # F9: on to the end.
        bed.key("F9")
        until(bed, lambda: has(bed, "Finished"), "the program finishes", 60)
        bed.click(bed.find("Console"))
        until(bed, lambda: has(bed, "doubled 20"), "its output is in the console", 10)
        bed.screenshot("debugger-rust-finished")

    # The breakpoint is kept with the workspace.
    with Bed(root, settings={"editor.autosave": False}, name="debugger-rust-again", config=config) as bed:
        if not has(bed, "fn total"):
            open_file(bed, ["src"], "main.rs", "fn total")
        editor = next(w for w in bed.widgets() if w["role"] == "TextInput" and "fn total" in (w.get("value") or ""))
        bed.click(editor)
        bed.key("Primary+End")
        until(bed, lambda: bed.exists("Breakpoint at line 18"), "the breakpoint is still there")
        assert bed.exists("Debug"), "the Debug window keeps its place"


def kotlin_version(project):
    if os.environ.get("BED_KOTLIN_VERSION"):
        return os.environ["BED_KOTLIN_VERSION"]
    catalog = Path(project) / "gradle" / "libs.versions.toml"
    found = re.search(r'^kotlin\s*=\s*"([^"]+)"', catalog.read_text(), re.M) if catalog.exists() else None
    return found.group(1) if found else None


def kotlin(folder, project):
    version = kotlin_version(project)
    if not version:
        print("Kotlin skipped: set BED_KOTLIN_VERSION to a cached Kotlin Gradle plugin's version")
        return
    root = Path(folder) / "kotlin"
    (root / "gradle" / "wrapper").mkdir(parents=True)
    for name in ["gradlew", "gradlew.bat"]:
        shutil.copy(Path(project) / name, root / name)
    for name in ["gradle-wrapper.jar", "gradle-wrapper.properties"]:
        shutil.copy(Path(project) / "gradle" / "wrapper" / name, root / "gradle" / "wrapper" / name)
    (root / "settings.gradle.kts").write_text(
        "pluginManagement {\n    repositories {\n        gradlePluginPortal()\n        mavenCentral()\n    }\n}\n"
        "dependencyResolutionManagement {\n    repositories {\n        mavenCentral()\n    }\n}\n"
        'rootProject.name = "debug-kotlin"\n')
    (root / "build.gradle.kts").write_text(
        f'plugins {{\n    kotlin("jvm") version "{version}"\n    application\n}}\n\n'
        'application {\n    mainClass.set("sample.MainKt")\n}\n')
    source = root / "src" / "main" / "kotlin" / "sample"
    source.mkdir(parents=True)
    (source / "Main.kt").write_text(KOTLIN_MAIN)
    with Bed(root, settings={"editor.autosave": False}, name="debugger-kotlin", timeout=120) as bed:
        def listed():
            return any(w["role"] == "ComboBox" and "·" in (w.get("value") or "") for w in bed.widgets())
        until(bed, listed, "Gradle lists the run targets", 15 * 60)
        open_file(bed, ["src", "main", "kotlin", "sample"], "Main.kt", "fun total")
        bed.click(bed.find("Set a breakpoint at line 17"))
        until(bed, lambda: bed.exists("Breakpoint at line 17"), "the breakpoint is set")
        debug_main(bed)
        until(bed, lambda: has(bed, "Suspended"), "it stops at the breakpoint", 15 * 60)
        until(bed, lambda: has(bed, "main:17, MainKt (sample)"), "the frame shows", 30)
        until(bed, lambda: has(bed, 'name = "bEd"'), "a string shows in quotes", 30)
        assert has(bed, "numbers = size = 4"), texts(bed)
        assert has(bed, '"Point(x=3, y=4)"'), texts(bed)
        bed.screenshot("debugger-kotlin-suspended")
        # A watch: a path through a field.
        bed.click(bed.find("Add a watch"))
        bed.type("point.x")
        bed.key("Enter")
        until(bed, lambda: has(bed, "point.x = 3"), "the watch's value shows", 30)
        # The list's elements, expanded.
        bed.click(bed.find("Expand numbers"))
        until(bed, lambda: has(bed, "[3] = 4"), "the list's elements show", 30)
        bed.key("F8")
        until(bed, lambda: has(bed, "main:18, MainKt (sample)"), "a step over moves the line", 60)
        until(bed, lambda: has(bed, "sum = 10"), "sum is computed", 30)
        bed.screenshot("debugger-kotlin-stepped")
        bed.key("F9")
        until(bed, lambda: has(bed, "Finished"), "the program finishes", 120)
        bed.click(bed.find("Console"))
        until(bed, lambda: has(bed, "doubled 20"), "its output is in the console", 10)
        bed.screenshot("debugger-kotlin-finished")


with tempfile.TemporaryDirectory() as folder:
    rust(folder)
    project = os.environ.get("BED_GRADLE_PROJECT")
    if project:
        kotlin(folder, project)
    else:
        print("Kotlin skipped: set BED_GRADLE_PROJECT to a Gradle build to borrow its wrapper")
print("debugger: ok")
