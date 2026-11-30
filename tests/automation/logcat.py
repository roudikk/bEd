"""Logcat, against a fake adb (tests/automation/fakes/adb.py, named by
BEDTIME_ADB): the panel finds the emulator and streams its log, each line
with its app (from `ps`); the filter takes Logcat's query (level:, tag:,
package:, - to leave out, words); Pause stops new lines showing and
Resume shows them; Clear empties it."""
import os
import stat
import sys
import tempfile
import time
from pathlib import Path
from bed import Bed

ROOT = Path(__file__).resolve().parent
FAKE = ROOT / "fakes" / "adb.py"


def until(bed, check, what, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(5)
    bed.screenshot("logcat-failed")
    raise AssertionError(f"never: {what}: {report(bed)}")


def report(bed):
    return bed.call("world.get_resources", {"resource": "bedtime_gradle::logcat::LogcatReport"})["value"]


def lines(bed):
    return report(bed)["lines"]


def wrapper(folder):
    if sys.platform == "win32":
        path = Path(folder) / "adb.cmd"
        path.write_text(f'@echo off\r\n"{sys.executable}" -u "{FAKE}" %*\r\n', encoding="utf-8")
    else:
        path = Path(folder) / "adb"
        path.write_text(f'#!/bin/sh\nexec "{sys.executable}" -u "{FAKE}" "$@"\n')
        path.chmod(path.stat().st_mode | stat.S_IEXEC)
    return path


def filter_to(bed, query):
    box = [w for w in bed.widgets() if "TextInput" in (w["role"] or "")][0]
    bed.click(box)
    bed.key("Primary+A")
    bed.key("Backspace")
    if query:
        bed.type(query)
    bed.settle(3)


with tempfile.TemporaryDirectory() as folder:
    os.environ["BEDTIME_ADB"] = str(wrapper(folder))
    project = Path(folder) / "project"
    project.mkdir()
    with Bed(project, name="logcat") as bed:
        bed.invoke("android.logcat")
        until(bed, lambda: report(bed)["device"] == "emulator-5554", "the emulator's log streaming")
        until(bed, lambda: any("FATAL EXCEPTION" in line for line in lines(bed)), "the crash shown")
        # Its app, once `ps` has said which process is which.
        until(bed, lambda: any(line.startswith("com.example.app") and "onCreate" in line for line in lines(bed)),
              "the app named")
        assert not any("beginning of main" in line for line in lines(bed)), "adb's own lines left out"
        bed.screenshot("logcat")
        # Wide (dragged wider): every column.
        # The gap between the side area and the editor's: where the
        # filter row ends, and a little past.
        edge = [w for w in bed.widgets() if "TextInput" in (w["role"] or "")][0]["rect"][2] + 9
        bed.drag((edge, 400), (edge + 600, 400))
        bed.settle(5)
        bed.screenshot("logcat-wide")

        filter_to(bed, "level:error")
        until(bed, lambda: report(bed)["shown"] == 3, "only the crash's three error lines")
        assert all(" E AndroidRuntime" in line for line in lines(bed)), lines(bed)

        filter_to(bed, "package:com.example -tag:Heartbeat")
        until(bed, lambda: lines(bed) and all(line.startswith("com.example.app") for line in lines(bed)), "the app's")
        assert not any("Heartbeat" in line for line in lines(bed)), lines(bed)

        filter_to(bed, "slow frame")
        until(bed, lambda: report(bed)["shown"] == 1, "words anywhere")
        bed.screenshot("logcat-filtered")

        # Pause: new lines aren't shown; Resume shows them.
        filter_to(bed, "tag:Heartbeat")
        until(bed, lambda: report(bed)["shown"] >= 1, "a heartbeat")
        bed.click("pause")
        until(bed, lambda: report(bed)["paused"], "paused")
        held = report(bed)["shown"]
        time.sleep(2.5)
        bed.wait(5)
        assert report(bed)["shown"] == held, "nothing new shown while paused"
        assert report(bed)["kept"] > 0
        bed.click("play")
        until(bed, lambda: report(bed)["shown"] > held, "the heartbeats while paused, shown")

        # Clear.
        bed.click("trash")
        until(bed, lambda: report(bed)["kept"] < 3, "cleared")
print("logcat: ok")
