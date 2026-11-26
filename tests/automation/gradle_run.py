"""Run a Gradle build's app: a Kotlin Multiplatform build lists its run
targets in the titlebar's dropdown (after Gradle is asked, in the
background); choosing the desktop app runs `:desktopApp:run` in a terminal
panel named for it; Stop ends it, app and all.

Needs a real build: set BED_GRADLE_PROJECT to one with a `:desktopApp`
(Compose Desktop) project. Its files aren't changed (Gradle builds it, as
running it does); bEd's init script lives in bEd's cache."""
import os
import subprocess
import sys
import time
from pathlib import Path
from bed import Bed

PROJECT = os.environ.get("BED_GRADLE_PROJECT")
if not PROJECT:
    print("skipped: set BED_GRADLE_PROJECT to a Kotlin Multiplatform build")
    sys.exit(0)
DESKTOP = os.environ.get("BED_GRADLE_DESKTOP", "desktopApp")


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(30)
    raise AssertionError(f"never: {what}")


def screen(bed):
    return "\n".join(w.get("value") or "" for w in bed.widgets() if w["role"] == "TextInput")


def labels(bed):
    return [w.get("label") or "" for w in bed.widgets()]


def java_processes():
    """Java processes by id, with their command lines."""
    if sys.platform == "win32":
        out = subprocess.run(
            ["powershell", "-NoProfile", "-Command",
             "Get-CimInstance Win32_Process -Filter \"Name like 'java%'\" | "
             "ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"],
            capture_output=True, text=True).stdout
    else:
        out = subprocess.run(["ps", "-eo", "pid,args"], capture_output=True, text=True).stdout
    found = {}
    for line in out.splitlines():
        pid, _, command = line.strip().partition(" ")
        if pid.isdigit() and "java" in command:
            found[int(pid)] = command
    return found


BEFORE = java_processes()


def app_processes():
    """The desktop app's JVM: a Java process started since the script began
    that isn't Gradle's own (its daemon, wrapper or Kotlin daemon)."""
    gradle = ("GradleDaemon", "GradleWrapperMain", "KotlinCompileDaemon", "GradleWorkerMain",
              "gradle-launcher", "hot-reload-devtools")
    return [pid for pid, command in java_processes().items()
            if pid not in BEFORE and not any(name in command for name in gradle)]


with Bed(PROJECT, timeout=120) as bed:
    # Gradle lists the targets: the dropdown shows one once it's done.
    def combo():
        return next((w for w in bed.widgets() if w["role"] == "ComboBox"
                     and "·" in (w.get("value") or "")), None)
    until(bed, combo, "the run targets are listed", seconds=15 * 60)
    bed.screenshot("gradle-titlebar")
    bed.click(combo())
    bed.settle(5)
    listed = [w["label"] for w in bed.widgets()
              if " · " in (w.get("label") or "") and w["role"] != "ComboBox"]
    print("listed:", *listed, sep="\n  ")
    bed.screenshot("gradle-targets")
    target = f"{DESKTOP} · Desktop"
    assert target in listed, f"{target} isn't listed"
    if sys.platform != "darwin":
        ios = next((w for w in bed.widgets() if (w.get("label") or "").endswith("· iOS")), None)
        assert ios is None or ios.get("disabled"), "iOS needs macOS"

    # The item in the open list, not the dropdown showing it.
    bed.click(next(w for w in bed.widgets() if w.get("label") == target and w["role"] != "ComboBox"))
    until(bed, lambda: bed.exists(f"Run {target}"), "the run's terminal opens", seconds=30)
    until(bed, lambda: f":{DESKTOP}:run" in screen(bed) or "EXECUTING" in screen(bed),
          "Gradle runs the task", seconds=10 * 60)
    until(bed, lambda: app_processes(), "the desktop app starts", seconds=15 * 60)
    print("app processes:", len(app_processes()))
    bed.wait(120)
    bed.screenshot("gradle-running")
    assert bed.exists("Stop"), "Stop shows while it runs"

    bed.click("Stop")
    until(bed, lambda: not app_processes(), "Stop ends the app", seconds=60)
    until(bed, lambda: bed.exists("play"), "the Run button is back", seconds=30)
    bed.screenshot("gradle-stopped")
    print("tail of the terminal:\n" + "\n".join(screen(bed).splitlines()[-8:]))
