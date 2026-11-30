"""A fake `adb` for tests/automation/logcat.py (named by BEDTIME_ADB, run
through a .cmd or shell wrapper): one emulator online; its log is a few
scripted lines (an app's, the system's, a crash over several lines, a
chatty tag), then a heartbeat line a second while it runs (a minute at
most); `ps` names the processes."""
import sys
import time

args = sys.argv[1:]
if args[:1] == ["-s"]:
    args = args[2:]

LINES = [
    "--------- beginning of main",
    "11-30 10:00:00.001  1000  1010 I ActivityManager: Start proc 4321:com.example.app/u0a1",
    "11-30 10:00:00.120  4321  4321 D MainActivity: onCreate: hello",
    "11-30 10:00:00.130  4321  4321 W MainActivity: slow frame: 48 ms",
    "11-30 10:00:00.200  2000  2001 D chatty: uid=1000 expire 3 lines",
    "11-30 10:00:01.000  4321  4321 E AndroidRuntime: FATAL EXCEPTION: main",
    "11-30 10:00:01.000  4321  4321 E AndroidRuntime: Process: com.example.app, PID: 4321",
    "11-30 10:00:01.000  4321  4321 E AndroidRuntime: java.lang.IllegalStateException: boom",
    "11-30 10:00:01.500  1000  1010 V WindowManager: relayout",
]

if args[:1] == ["devices"]:
    print("List of devices attached")
    print("emulator-5554          device product:sdk model:Pixel_8 device:emu64 transport_id:1")
elif args[:1] == ["logcat"]:
    for line in LINES:
        print(line, flush=True)
    for beat in range(60):
        time.sleep(1)
        print(f"11-30 10:00:{2 + beat % 58:02}.000  4321  4400 I Heartbeat: beat {beat}", flush=True)
elif args[:2] == ["shell", "ps"]:
    print("  PID NAME")
    print(" 1000 system_server")
    print(" 2000 logd")
    print(" 4321 com.example.app")
