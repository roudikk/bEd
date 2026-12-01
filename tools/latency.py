#!/usr/bin/env python3
"""Measure typing latency end to end on Windows: from a key press sent to
Windows until the screen (as Windows composited it) shows the result. The
Windows counterpart of tools/latency.swift, for comparing how bEd presents
its frames.

    python tools/latency.py [--count N] [--interval S] [CONFIG ...]

Each CONFIG is a launch of bEd with presenting set by environment variables
(`bedtime-ui`'s `latency.rs`): `default`, or `PRESENT[:QUEUED]` with PRESENT
one of fifo, relaxed, mailbox, immediate, novsync and QUEUED how many frames
may queue (wgpu's default is 2). With none: default fifo:1 mailbox:1 novsync.

It takes over the screen and keyboard while it runs: bEd's window is
brought to the front and made topmost, and "x" and Backspace are pressed
for real (SendInput), alternately, at the end of a line of a scratch file.
A key is pressed only while bEd is in front: if another window comes to
the front, it stops. Run it from a terminal, away from the computer. A key's time is from just before it's sent to the
first capture (GDI BitBlt of the desktop) of the caret's row that differs
from the one before it. The display shows that frame at its next refresh,
which isn't counted.

Build first: cargo build --features automation.
"""
import argparse
import ctypes
import ctypes.wintypes as wt
import os
import statistics
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bed import Bed  # noqa: E402

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
user32.SetProcessDPIAware()

SCRATCH = "\n".join(
    ["package scratch", ""]
    + [f"fun line{i}(value: Int): Int = value * {i} + listOf(1, 2, 3).sum()" for i in range(40)]
) + "\n"


def window_of(pid):
    """The largest visible top-level window of process `pid`."""
    found = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def each(hwnd, _):
        owner = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            rect = wt.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rect))
            found.append(((rect.right - rect.left) * (rect.bottom - rect.top), hwnd))
        return True

    user32.EnumWindows(each, 0)
    return max(found)[1] if found else None


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD),
                ("time", wt.DWORD), ("dwExtraInfo", ctypes.c_size_t)]


class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("ki", KEYBDINPUT), ("pad", ctypes.c_byte * 32)]
    _anonymous_ = ("u",)
    _fields_ = [("type", wt.DWORD), ("u", _U)]


def press(vk):
    events = (INPUT * 2)()
    for event, flags in zip(events, (0, 2)):  # down, then KEYEVENTF_KEYUP
        event.type = 1
        event.ki = KEYBDINPUT(vk, user32.MapVirtualKeyW(vk, 0), flags, 0, 0)
    user32.SendInput(2, events, ctypes.sizeof(INPUT))


def bring_to_front(hwnd):
    """Make `hwnd` the foreground window: Windows lets a background process
    do that only while attached to the foreground window's input."""
    kernel32 = ctypes.windll.kernel32
    front = user32.GetWindowThreadProcessId(user32.GetForegroundWindow(), None)
    mine = kernel32.GetCurrentThreadId()
    user32.AttachThreadInput(mine, front, True)
    try:
        user32.BringWindowToTop(hwnd)
        user32.SetForegroundWindow(hwnd)
    finally:
        user32.AttachThreadInput(mine, front, False)


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG),
        ("biPlanes", wt.WORD), ("biBitCount", wt.WORD), ("biCompression", wt.DWORD),
        ("biSizeImage", wt.DWORD), ("biXPelsPerMeter", wt.LONG), ("biYPelsPerMeter", wt.LONG),
        ("biClrUsed", wt.DWORD), ("biClrImportant", wt.DWORD),
    ]


class Capture:
    """A screen rectangle, read with BitBlt from the desktop."""

    def __init__(self, left, top, width, height):
        self.left, self.top, self.width, self.height = left, top, width, height
        self.screen = user32.GetDC(None)
        self.memory = gdi32.CreateCompatibleDC(self.screen)
        self.bitmap = gdi32.CreateCompatibleBitmap(self.screen, width, height)
        gdi32.SelectObject(self.memory, self.bitmap)
        self.info = BITMAPINFOHEADER(ctypes.sizeof(BITMAPINFOHEADER), width, -height, 1, 32, 0, 0, 0, 0, 0, 0)
        self.buffer = ctypes.create_string_buffer(width * height * 4)

    def grab(self):
        gdi32.BitBlt(self.memory, 0, 0, self.width, self.height, self.screen, self.left, self.top, 0x00CC0020)
        gdi32.GetDIBits(self.memory, self.bitmap, 0, self.height, self.buffer, ctypes.byref(self.info), 0)
        return self.buffer.raw

    def close(self):
        gdi32.DeleteObject(self.bitmap)
        gdi32.DeleteDC(self.memory)
        user32.ReleaseDC(None, self.screen)


def measure(config, count, interval):
    names = ("BEDTIME_PRESENT", "BEDTIME_FRAME_LATENCY", "BEDTIME_SHOW_WINDOW")
    saved = {k: os.environ.pop(k, None) for k in names}
    # On screen (script-driven windows open off it otherwise).
    os.environ["BEDTIME_SHOW_WINDOW"] = "1"
    if config != "default":
        present, _, queued = config.partition(":")
        os.environ["BEDTIME_PRESENT"] = present
        if queued:
            os.environ["BEDTIME_FRAME_LATENCY"] = queued
    folder = Path(tempfile.mkdtemp(prefix="bed-latency-"))
    (folder / "Scratch.kt").write_text(SCRATCH)
    settings = {"editor.autosave": False, "startup.tips": False, "startup.whats_new": False}
    try:
        bed = Bed(folder, settings=settings, build_first=False, timeout=120, name="latency")
    finally:
        for k, v in saved.items():
            os.environ.pop(k, None)
            if v is not None:
                os.environ[k] = v
    flags = 0x0001 | 0x0002  # no size, no move
    hwnd = None
    try:
        deadline = time.monotonic() + 30
        while not bed.exists("Scratch.kt") and time.monotonic() < deadline:
            bed.wait(5)
        bed.click("Scratch.kt")
        bed.wait(30)
        inputs = [w for w in bed.widgets() if w["role"] == "TextInput"]
        x0, y0, x1, y1 = max(inputs, key=lambda w: (w["rect"][2] - w["rect"][0]) * (w["rect"][3] - w["rect"][1]))["rect"]
        cy = y0 + (y1 - y0) * 0.4
        bed.input({"move": {"x": (x0 + x1) / 2, "y": cy}}, {"press": "Left"}, {"release": "Left"})
        bed.key("End")
        # Paced as for a person from here: no frames but for input.
        bed.call("bedtime.pace")
        hwnd = window_of(bed.process.pid)
        user32.SetWindowPos(hwnd, -1, 0, 0, 0, 0, flags)  # topmost
        bring_to_front(hwnd)
        time.sleep(0.5)
        scale = user32.GetDpiForWindow(hwnd) / 96
        origin = wt.POINT(0, 0)
        user32.ClientToScreen(hwnd, ctypes.byref(origin))
        # The caret's row, the editor's width: nothing else changes there.
        capture = Capture(
            int(origin.x + x0 * scale), int(origin.y + (cy - 7) * scale),
            int((x1 - x0) * scale), max(2, int(14 * scale)),
        )
        times, missed = [], 0
        try:
            for i in range(count + 4):
                time.sleep(interval)
                # Something else came to the front: whoever did wants the
                # screen, so stop rather than take it back.
                if user32.GetForegroundWindow() != hwnd:
                    print("  another window came to the front: stopped", file=sys.stderr)
                    break
                before = capture.grab()
                start = time.perf_counter()
                press(0x58 if i % 2 == 0 else 0x08)  # X, Backspace
                while True:
                    now = time.perf_counter()
                    if capture.grab() != before:
                        break
                    if now - start > 1.0:
                        now = None
                        break
                if now is None:
                    missed += 1
                elif i >= 4:  # the first few warm up
                    times.append((now - start) * 1000)
        finally:
            capture.close()
        return times, missed
    finally:
        if hwnd:
            user32.SetWindowPos(hwnd, -2, 0, 0, 0, 0, flags)  # not topmost
        bed.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--count", type=int, default=60)
    parser.add_argument("--interval", type=float, default=0.25)
    parser.add_argument("configs", nargs="*")
    args = parser.parse_args()
    for config in args.configs or ["default", "fifo:1", "mailbox:1", "novsync"]:
        times, missed = measure(config, args.count, args.interval)
        times.sort()
        if not times:
            print(f"{config:12} no changes seen ({missed} missed)")
            continue
        pick = lambda q: times[min(len(times) - 1, int(q * len(times)))]
        print(f"{config:12} median {statistics.median(times):6.1f} ms  p10 {pick(0.1):6.1f}  "
              f"p90 {pick(0.9):6.1f}  max {times[-1]:6.1f}  (n={len(times)}, missed {missed})", flush=True)


if __name__ == "__main__":
    main()
