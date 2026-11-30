"""Claude Code, against a fake claude (tests/automation/fakes/claude_cli.py,
run through a .cmd or shell wrapper named by the Program setting): the panel
starts it and shows its models; a message streams Claude's reply in, its
tool asks first (Allow, Always Allow, Deny) showing the command, Allow runs
it and the result and the rest of the reply follow; the usage reported
shows in the status bar; Remote Control turns on and gives a link.

What bEd sent is checked in the fake's log: the permission's answer, with
the input, and the remote_control request."""
import json
import struct
import zlib
import os
import stat
import sys
import tempfile
import time
from pathlib import Path
from bed import DOCUMENT_END, Bed

ROOT = Path(__file__).resolve().parent
FAKE = ROOT / "fakes" / "claude_cli.py"


def until(bed, check, what, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(5)
    bed.screenshot("claude-failed")
    raise AssertionError(f"never: {what}: {[w.get('label') for w in bed.widgets()]}")


def wrapper(folder, log):
    """A program that runs the fake with this Python."""
    if sys.platform == "win32":
        path = Path(folder) / "claude.cmd"
        path.write_text(
            f'@echo off\r\nset CLAUDE_FAKE_LOG={log}\r\n"{sys.executable}" -u "{FAKE}" %*\r\n',
            encoding="utf-8",
        )
    else:
        path = Path(folder) / "claude"
        path.write_text(f'#!/bin/sh\nCLAUDE_FAKE_LOG="{log}" exec "{sys.executable}" -u "{FAKE}" "$@"\n')
        path.chmod(path.stat().st_mode | stat.S_IEXEC)
    return path


def png(width, height):
    """A small picture to attach: an orange square."""
    raw = b"".join(b"\x00" + bytes([200, 80, 40, 255]) * width for _ in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def message_box(bed):
    return [w for w in bed.widgets() if "Text" in (w["role"] or "") and "Input" in (w["role"] or "")][-1]


def sent(log):
    if not log.exists():
        return []
    return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]


def labels(bed):
    return [w.get("label") or "" for w in bed.widgets()]


def report(bed):
    return bed.call("world.get_resources", {"resource": "bedtime_claude::ClaudeReport"})["value"]


def said(bed, text):
    return any(text in item for item in report(bed)["items"])


def write(bed, text):
    """Type in the message box (the panel's text input) and send."""
    box = [w for w in bed.widgets() if "Text" in (w["role"] or "") and "Input" in (w["role"] or "")][-1]
    bed.click(box)
    bed.type(text)
    bed.key("Enter")


with tempfile.TemporaryDirectory() as folder:
    log = Path(folder) / "sent.jsonl"
    program = wrapper(folder, log)
    project = Path(folder) / "project"
    project.mkdir()
    (project / "README.md").write_text("# hi\n", encoding="utf-8")
    (project / "shot.png").write_bytes(png(8, 8))
    settings = {"claude.path": json.dumps(str(program))}
    with Bed(project, settings=settings, name="claude") as bed:
        bed.invoke("claude.panel")
        until(bed, lambda: bed.exists("Ask permissions"), "the mode picker shows")
        until(bed, lambda: bed.exists("Effort: Default") or any("Effort" in l for l in labels(bed)), "the models came")
        assert bed.exists("Remote Control"), labels(bed)

        # Wide (the panel dragged wider): the pickers in a row right under
        # the text, the box in the bottom half, not filling the panel.
        tab = bed.find("Close Claude Code")["rect"]
        edge = tab[2] + 12
        bed.drag((edge, 400), (edge + 480, 400))
        bed.settle(5)
        box = message_box(bed)["rect"]
        add = bed.find("@ Add Context")["rect"]
        assert add[1] - box[3] < 40, ("the pickers under the text", box, add)
        window = bed.find("Close Claude Code")["rect"]
        assert box[1] > 300, ("the box in the bottom half", box)
        bed.screenshot("claude-wide")
        bed.drag((edge + 480, 400), (edge, 400))
        bed.settle(5)

        write(bed, "What's the git status?")
        until(bed, lambda: report(bed)["permissions"] == ["Bash"], "Claude asks before running Bash")
        assert said(bed, "you: What's the git status?"), report(bed)
        assert said(bed, "claude: Let me look."), report(bed)
        assert said(bed, "tool: Bash git status"), report(bed)
        assert bed.exists("Always Allow") and bed.exists("Deny"), labels(bed)
        bed.screenshot("claude-permission")

        bed.click("Allow")
        until(bed, lambda: said(bed, "claude: All clean."), "the reply after the tool")
        assert said(bed, "working tree clean"), "the tool's result: " + str(report(bed))
        assert not report(bed)["permissions"] and not report(bed)["busy"], report(bed)
        answers = [m for m in sent(log) if m.get("type") == "control_response"]
        assert answers, sent(log)
        answer = answers[-1]["response"]
        assert answer["request_id"] == "perm1", answer
        assert answer["response"]["behavior"] == "allow", answer
        assert answer["response"]["updatedInput"]["command"].startswith("git status;"), answer
        assert "updatedPermissions" not in answer["response"], "Allow isn't Always Allow"

        # The usage it reported, in the status bar.
        until(bed, lambda: any(l.startswith("Claude 34%") for l in labels(bed)), "usage in the status bar")
        # Kept in this test's own config directory, never the real one.
        assert (Path(bed.config) / "claude-usage.json").exists()
        assert not (Path(os.environ.get("LOCALAPPDATA", folder)) / "bed" / "claude-usage.json").exists()
        bed.screenshot("claude-reply")
        # Nothing wider than the panel: the message box's right edge in it.
        panel = bed.find("Claude Code")["rect"]
        box = [w for w in bed.widgets() if "Text" in (w["role"] or "") and "Input" in (w["role"] or "")][-1]["rect"]
        files = bed.find("Close Claude Code")["rect"]
        assert box[2] <= files[2] + 40, (box, files)

        # Remote Control: on, with a link.
        bed.click("Remote Control")
        until(bed, lambda: any(m.get("request", {}).get("subtype") == "remote_control" for m in sent(log)),
              "remote_control is asked for")
        request = [m for m in sent(log) if m.get("request", {}).get("subtype") == "remote_control"][-1]
        assert request["request"]["enabled"] is True, request
        until(bed, lambda: report(bed)["remote_url"] == "https://claude.ai/code/session_fake", "the session's link")
        bed.click("Remote Control")
        until(bed, lambda: bed.exists("Open on claude.ai") and bed.exists("Copy Link"), "its menu offers the link")
        bed.screenshot("claude-remote")
        bed.key("Escape")

        # Deny, on the next message: Claude's told, and says it didn't run.
        write(bed, "Again please, and tell me which branch it's on too")
        until(bed, lambda: report(bed)["permissions"] == ["Bash"], "asked again")
        bed.click("Deny")
        until(bed, lambda: said(bed, "claude: Not run."), "Claude says it didn't run")
        bed.screenshot("claude-denied")
        denied = [m for m in sent(log) if m.get("type") == "control_response"][-1]["response"]["response"]
        assert denied["behavior"] == "deny", denied

        # `/` lists the commands (not Claude Code's plumbing); Enter runs
        # one that takes nothing after it.
        box = [w for w in bed.widgets() if "Text" in (w["role"] or "") and "Input" in (w["role"] or "")][-1]
        bed.click(box)
        bed.type("/co")
        until(bed, lambda: bed.exists("/compact") and bed.exists("/context"), "the commands starting /co")
        assert not bed.exists("/clear") and not bed.exists("/__remote-workflow"), labels(bed)
        bed.screenshot("claude-commands")
        bed.type("nt")
        until(bed, lambda: not bed.exists("/compact"), "only /context left")
        bed.key("Enter")
        until(bed, lambda: said(bed, "claude: ## Context Usage"), "/context's answer")

        # /clear: the conversation starts afresh.
        bed.type("/clear")
        until(bed, lambda: bed.exists("/clear"), "/clear offered")
        bed.key("Enter")
        until(bed, lambda: report(bed)["items"] == ["note: Conversation cleared"], "cleared")

        # A file and an image dropped on the panel: chips in the box, sent
        # as @path (Claude Code reads it) and as an image block.
        add = bed.find("@ Add Context")["rect"]
        bed.drop_files([project / "README.md", project / "shot.png"], ((add[0] + add[2]) / 2, add[1] - 60))
        until(bed, lambda: "@README.md" in (message_box(bed).get("value") or ""), "the file mentioned in the box")
        bed.screenshot("claude-attachments")
        bed.click(message_box(bed))
        bed.key(DOCUMENT_END)
        bed.type("what are these")
        bed.key("Enter")
        until(bed, lambda: said(bed, "claude: Got the image and the file."), "Claude got them")
        assert "thinking: " in report(bed)["items"], "the empty thinking came"
        bed.screenshot("claude-empty-thinking")
        message = [m for m in sent(log) if m.get("type") == "user"][-1]["message"]["content"]
        assert any(part.get("type") == "image" and part["source"]["media_type"] == "image/png" for part in message), message
        text = " ".join(part.get("text", "") for part in message if part.get("type") == "text")
        assert "@README.md" in text and "[Image 1]" in text, text

        # The / list shows several commands at once, not a sliver.
        bed.click(message_box(bed))
        bed.type("/c")
        until(bed, lambda: bed.exists("/clear") and bed.exists("/compact") and bed.exists("/context"),
              "the /c commands, all in view")
        bed.screenshot("claude-commands-all")
        bed.key("Escape")
        bed.key("Backspace")
        bed.key("Backspace")

        # Alt+Enter and Shift+Enter are new lines; only Enter sends.
        before = len(report(bed)["items"])
        bed.click(message_box(bed))
        bed.key("Primary+A")
        bed.key("Backspace")
        bed.type("one")
        bed.key("Alt+Enter")
        bed.type("two")
        bed.key("Shift+Enter")
        bed.type("three")
        bed.settle(3)
        assert (message_box(bed).get("value") or "") == "one\ntwo\nthree", message_box(bed).get("value")
        assert len(report(bed)["items"]) == before, "nothing was sent"
        bed.key("Primary+A")
        bed.key("Backspace")

        # Stop while Claude writes: "Interrupted", not an error.
        write(bed, "keep going")
        until(bed, lambda: said(bed, "claude: Working on it") and report(bed)["busy"], "Claude writing")
        bed.click("stop")
        until(bed, lambda: said(bed, "note: Interrupted") and not report(bed)["busy"], "interrupted")
        assert not any("stopped" in item or "error_during" in item for item in report(bed)["items"]), report(bed)["items"]

        # Sessions: a second one, asking something, while the first is shown.
        bed.click("plus")
        until(bed, lambda: len(report(bed)["sessions"]) == 2 and report(bed)["active"] == 1, "a second session")
        write(bed, "Second session here")
        until(bed, lambda: report(bed)["permissions"] == ["Bash"], "the second session asks")
        bed.click("history")
        until(bed, lambda: report(bed)["listing"], "the sessions list")
        bed.screenshot("claude-sessions")
        bed.click("@README.md @Image 1 what are these")
        until(bed, lambda: report(bed)["active"] == 0 and not report(bed)["listing"], "back in the first")
        assert report(bed)["sessions"][1] == "Second session here: NeedsYou", report(bed)["sessions"]

        # Settings: the account, and the usage reported.
        bed.key("Primary+Comma")
        until(bed, lambda: bed.exists("Claude Code "), "settings open, with a Claude Code section")
        bed.click("Claude Code ")
        until(bed, lambda: bed.exists("In the status bar", visible=False), "the usage row")
        bed.screenshot("claude-settings")
print("claude: ok")
