#!/usr/bin/env python3
"""Measure bEd on a real project: startup, opening a file, a frame's cost
while idle, typing, scrolling, project search, and CPU used while left
alone. Each scenario reports the main schedule's time per frame (`First` to
`Last`, the UI pass included) and the UI pass alone, from the app's own
frame log (`bedtime.frames`).

    python tools/perf.py [--project DIR] [--file REL] [--out FILE] [--label NAME] [scenario ...]

Results are appended, as one JSON object per run, to --out
(target/automation/perf.jsonl by default), and printed as a table.
Build first: cargo build --features automation.
"""
import argparse
import ctypes
import json
import statistics
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bed import Bed, OUTPUT, DOCUMENT_START, DOCUMENT_END  # noqa: E402

PROJECT = Path(r"F:\Documents\omorfia-copy")
FILE = "feature/chat/impl/src/commonMain/kotlin/com/roudikk/omorfia/one/feature/chat/impl/chat/ChatViewModel.kt"
# No kotlin-lsp in the editor scenarios: its indexing is another process's
# CPU, and its answers arrive at random times. The `lsp` scenario has it.
NO_LSP = '{"kotlin-lsp": (enabled: Some(false)), "kotlin-language-server": (enabled: Some(false))}'


def cpu_seconds(process):
    """User + kernel CPU time of a process (Windows)."""
    if sys.platform != "win32":
        import resource  # noqa: F401  (not needed on the machine this runs on)
        return 0.0
    creation, exit_, kernel, user = (ctypes.c_ulonglong() for _ in range(4))
    ctypes.windll.kernel32.GetProcessTimes(
        int(process._handle), ctypes.byref(creation), ctypes.byref(exit_),
        ctypes.byref(kernel), ctypes.byref(user))
    return (kernel.value + user.value) / 1e7


def spread(values):
    if not values:
        return {}
    values = sorted(values)
    pick = lambda q: values[min(len(values) - 1, int(q * len(values)))]
    return {
        "n": len(values),
        "median": round(statistics.median(values), 2),
        "p95": round(pick(0.95), 2),
        "max": round(values[-1], 2),
        "mean": round(statistics.fmean(values), 2),
    }


def frames(bed, **params):
    return bed.call("bedtime.frames", params or None)


def summarize(log):
    """`bedtime.frames`' frames ([started_ms, update_us, ui_us]) to ms
    spreads, and its scopes to ms per frame, largest first."""
    frames_ = log["frames"]
    n = max(1, len(frames_))
    scopes = sorted(((name, us / 1000 / n) for name, (us, _count) in log.get("scopes", {}).items()),
                    key=lambda item: -item[1])
    # Frames a second over the run: from frame starts (meaningful when
    # uncapped, BEDTIME_UNCAPPED=1; else the display's rate caps it).
    span = (frames_[-1][0] - frames_[0][0]) / 1000 if len(frames_) > 1 else 0
    intervals = [b[0] - a[0] for a, b in zip(frames_, frames_[1:])]
    return {
        "fps": round((len(frames_) - 1) / span, 1) if span else None,
        "interval_ms": spread(intervals),
        "update_ms": spread([f[1] / 1000 for f in frames_]),
        "ui_ms": spread([f[2] / 1000 for f in frames_]),
        "scopes_ms_per_frame": {name: round(ms, 3) for name, ms in scopes[:30]},
    }


def until(bed, check, seconds=60, step=5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return True
        bed.wait(step)
    return False


def editor_rect(bed):
    inputs = [w for w in bed.widgets() if w["role"] == "TextInput"]
    return max(inputs, key=lambda w: (w["rect"][2] - w["rect"][0]) * (w["rect"][3] - w["rect"][1]))["rect"]


def open_file(bed, path):
    """Drop `path` on the editor area; returns seconds until it shows."""
    tree = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
    before = {w["id"] for w in bed.widgets() if w["role"] == "TextInput"}
    start = time.monotonic()
    bed.drop_files([str(path)], at=(tree[2] + 300, (tree[1] + tree[3]) / 2))
    until(bed, lambda: any(w["role"] == "TextInput" and w["id"] not in before for w in bed.widgets()), 60, 1)
    return time.monotonic() - start


def launch(project, lsp=False, settings=None):
    values = {"editor.autosave": False, "startup.tips": False, "startup.whats_new": False}
    if not lsp:
        values["language_servers"] = NO_LSP
    values.update(settings or {})
    start = time.monotonic()
    bed = Bed(project, settings=values, build_first=False, timeout=120, name="perf")
    ready = time.monotonic() - start
    listed = until(bed, lambda: bed.exists("feature"), 60, 1)
    return bed, ready, time.monotonic() - start if listed else None


def measure_frames(bed, steps, chunk=20):
    """Run input steps a chunk at a time with accessibility off; returns
    the frame log over them."""
    frames(bed, accessibility=False, scopes=True)
    bed.wait(3)
    frames(bed)
    for i in range(0, len(steps), chunk):
        bed.call("bedtime.input", {"steps": steps[i:i + chunk]})
        bed.settle(frames=0, timeout=120)
    log = frames(bed, accessibility=True, scopes=False)
    bed.wait(3)
    return log


def run(args):
    project = Path(args.project)
    path = project / args.file
    results = {"label": args.label, "time": time.strftime("%Y-%m-%d %H:%M:%S"), "file": args.file}
    wanted = set(args.scenarios) or {"startup", "open", "idle", "typing", "lines", "zoom", "scroll", "tree", "search", "git", "cpu"}

    bed, ready, listed = launch(project)
    try:
        results["startup"] = {"window_ready_s": round(ready, 2), "tree_listed_s": listed and round(listed, 2)}
        frames(bed, scopes=True)
        took = open_file(bed, path)
        results["open"] = {"file_shown_s": round(took, 3), **summarize(frames(bed, scopes=False))}
        bed.wait(30)
        rect = editor_rect(bed)
        cx, cy = (rect[0] + rect[2]) / 2, (rect[1] + rect[3]) / 2

        if "idle" in wanted:
            # The cost of a frame with nothing new: the app updates every frame
            # while a script drives it.
            results["idle"] = summarize(measure_frames(bed, [{"wait": 1}] * 240))

        if "typing" in wanted:
            bed.input({"move": {"x": cx, "y": cy}}, {"press": "Left"}, {"release": "Left"})
            bed.key("End")
            bed.key("Enter")
            text = "val answer = listOf(1, 2, 3).map { it * 2 }.filter { it > 2 } "
            steps = [{"text": c} for c in (text * 3)[:150]]
            results["typing"] = summarize(measure_frames(bed, steps, chunk=10))
            bed.key("Primary+Z")
            for _ in range(10):
                bed.key("Primary+Z")

        if "lines" in wanted:
            # Typing code a line at a time, as you would (no sideways scroll).
            bed.input({"move": {"x": cx, "y": cy}}, {"press": "Left"}, {"release": "Left"})
            bed.key("End")
            steps = []
            for _ in range(5):
                steps += [{"key_down": "Enter"}, {"key_up": "Enter"}]
                steps += [{"text": c} for c in "val total = items.sumOf { it.price }"]
            results["lines"] = summarize(measure_frames(bed, steps, chunk=10))
            for _ in range(12):
                bed.key("Primary+Z")

        if "zoom" in wanted:
            # Every glyph new at each size: the font atlas grows and is
            # uploaded again.
            steps = []
            for key in ["Equal"] * 4 + ["Minus"] * 4:
                steps += [{"key_down": "ControlLeft"}, {"key_down": key}, {"key_up": key}, {"key_up": "ControlLeft"}]
                steps += [{"wait": 1}] * 4
            results["zoom"] = summarize(measure_frames(bed, steps, chunk=8))
            bed.key("Primary+0")

        if "scroll" in wanted:
            bed.key(DOCUMENT_START)
            steps = [{"move": {"x": cx, "y": cy}}] + [{"scroll": {"x": 0, "y": -50}}] * 200
            steps += [{"scroll": {"x": 0, "y": 50}}] * 100
            results["scroll"] = summarize(measure_frames(bed, steps))

        if "tree" in wanted:
            # Scrolling the file tree, then hovering rows.
            tree = next(w for w in bed.widgets() if w.get("label") == "feature")["rect"]
            tx, ty = (tree[0] + tree[2]) / 2, tree[3] + 100
            bed.click((tree[0] + 10, (tree[1] + tree[3]) / 2))  # expand "feature"
            bed.wait(5)
            steps = [{"move": {"x": tx, "y": ty}}] + [{"scroll": {"x": 0, "y": -30}}] * 60
            steps += [{"move": {"x": tx, "y": ty + i * 3}} for i in range(60)]
            results["tree"] = summarize(measure_frames(bed, steps))

        if "search" in wanted:
            bed.invoke("search.find_in_files")
            bed.wait(5)
            frames(bed, accessibility=False)
            bed.wait(2)
            frames(bed)
            start = time.monotonic()
            bed.type("remember")
            bed.call("bedtime.frames", {"accessibility": True, "keep": True})
            # The status line (" in N files") as it changes: when the first
            # results showed, and when the last did (unchanged for 1.5 s).
            first = last_change = None
            last_text = None
            while time.monotonic() - (last_change or start) < 1.5 and time.monotonic() - start < 60:
                text = next((w.get("value") for w in bed.widgets()
                             if w["role"] == "Label" and " in " in (w.get("value") or "")), None)
                now = time.monotonic() - start
                if text != last_text:
                    last_text, last_change = text, time.monotonic()
                    if first is None and text and not text.startswith("0 "):
                        first = now
                    settled = now
            found = last_text is not None
            took = settled if found else None
            log = frames(bed)
            results["search"] = {"first_results_s": first and round(first, 2), "results_s": took and round(took, 2), **summarize(log)}
            bed.key("Escape")

        if "git" in wanted:
            # The Git panel over a working tree with changes: 60 sources
            # edited, 300 new files (put back afterwards).
            import subprocess
            sources = sorted(project.glob("feature/**/src/commonMain/**/*.kt"))[:60]
            originals = {f: f.read_bytes() for f in sources}
            extra = project / "bed-perf-untracked"
            try:
                for f in sources:
                    f.write_bytes(originals[f] + b"\n// bed perf\n")
                extra.mkdir(exist_ok=True)
                for i in range(300):
                    (extra / f"File{i}.kt").write_text(f"package perf\n\nval x{i} = {i}\n")
                frames(bed, accessibility=True)
                start = time.monotonic()
                bed.invoke("git.show")
                listed = until(bed, lambda: bed.exists(contains=sources[0].name, visible=False), 60, 2)
                results["git"] = {"changes_listed_s": round(time.monotonic() - start, 2) if listed else None}
                bed.wait(30)
                rect = next((w["rect"] for w in bed.widgets() if (w.get("label") or "") == sources[0].name), None)
                steps = [{"wait": 1}] * 120
                if rect:
                    steps += [{"move": {"x": (rect[0] + rect[2]) / 2, "y": rect[3] + 40}}]
                    steps += [{"scroll": {"x": 0, "y": -40}}] * 60
                results["git"].update(summarize(measure_frames(bed, steps)))
            finally:
                for f, data in originals.items():
                    f.write_bytes(data)
                for f in extra.glob("*"):
                    f.unlink()
                if extra.exists():
                    extra.rmdir()

        if "cpu" in wanted:
            # Left alone, paced as for a person: CPU seconds over 10 s.
            bed.call("bedtime.pace")
            time.sleep(2)
            before = cpu_seconds(bed.process)
            time.sleep(10)
            results["cpu"] = {"idle_cpu_pct": round((cpu_seconds(bed.process) - before) / 10 * 100, 2)}
            bed.process.kill()
    finally:
        bed.close()
    return results


def print_table(results):
    print(f"\n== {results['label']} ({results['time']})")
    for name, value in results.items():
        if not isinstance(value, dict):
            continue
        flat = []
        for key, inner in value.items():
            if key in ("scopes_ms_per_frame", "interval_ms"):
                continue
            if isinstance(inner, dict):
                if inner:
                    flat.append(f"{key} med {inner['median']} p95 {inner['p95']} max {inner['max']} (n={inner['n']})")
            else:
                flat.append(f"{key} {inner}")
        print(f"  {name:8} " + " | ".join(flat))
        scopes = value.get("scopes_ms_per_frame")
        if scopes:
            print("           " + ", ".join(f"{k} {v}" for k, v in list(scopes.items())[:8]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--project", default=str(PROJECT))
    parser.add_argument("--file", default=FILE)
    parser.add_argument("--out", default=str(OUTPUT / "perf.jsonl"))
    parser.add_argument("--label", default="run")
    parser.add_argument("scenarios", nargs="*")
    args = parser.parse_args()
    results = run(args)
    print_table(results)
    with open(args.out, "a") as out:
        out.write(json.dumps(results) + "\n")
