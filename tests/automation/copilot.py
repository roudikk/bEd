"""GitHub Copilot, against a fake server (tests/automation/fakes/
copilot_server.py, pointed at by the Server path setting): a suggestion shows
as ghost text after a pause in typing, Tab inserts it, Esc dismisses one,
Ctrl+Right takes a word, typing what it starts with keeps it, Alt+] shows an
alternative, and Copilot Chat answers with code that Insert at Caret puts in
the editor.

First, without a server anywhere (as on a computer without it), the status
bar says Copilot's not installed and its menu offers Install, whose command
is checked but not run."""
import json
import os
import tempfile
import time
from pathlib import Path
from bed import Bed

ROOT = Path(__file__).resolve().parent
FAKE = ROOT / "fakes" / "copilot_server.py"
INSTALL_FOLDER = Path(os.environ.get("LOCALAPPDATA", "")) / "bed" / "servers" / "copilot"


def until(bed, check, what, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(5)
    raise AssertionError(f"never: {what}")


def report(bed):
    """bedtime-copilot's report: its state and the suggestion showing."""
    found = bed.call("world.get_resources", {"resource": "bedtime_copilot::CopilotReport"})
    return found["value"]


def editor_text(bed):
    inputs = [w for w in bed.widgets() if w["role"] == "TextInput"]
    editor = max(inputs, key=lambda w: (w["rect"][2] - w["rect"][0]) * (w["rect"][3] - w["rect"][1]))
    return editor.get("value") or ""


def row(bed, name):
    return min(bed.find_all(name), key=lambda widget: widget["rect"][0])


def open_file(bed, name):
    until(bed, lambda: bed.exists(name), f"{name} is listed")
    x0, y0, x1, y1 = row(bed, name)["rect"]
    at = {"move": {"x": (x0 + x1) / 2, "y": (y0 + y1) / 2}}
    bed.input(at, {"press": "Left"}, {"release": "Left"}, {"press": "Left"}, {"release": "Left"})


def logged(log, method, command=None):
    if not log.exists():
        return False
    for line in log.read_text(encoding="utf-8").splitlines():
        message = json.loads(line)
        if message.get("method") == method and (
            command is None or (message.get("params") or {}).get("command") == command
        ):
            return True
    return False


# --- Not installed: the status says so, and Install's command is right. ---
with tempfile.TemporaryDirectory() as folder:
    with Bed(folder, settings={"editor.autosave": False}) as bed:
        until(bed, lambda: report(bed)["state"] not in ("", "Starting"), "Copilot looks for its server")
        state = report(bed)["state"]
        if state != "Not installed":
            print(f"(the Copilot server is installed here: {state}; the not-installed check is skipped)")
        else:
            until(bed, lambda: bed.exists(contains="Not installed"), "the status bar says Not installed")
            expected = ("cmd.exe /c npm install --prefix " if os.name == "nt" else "npm install --prefix ") + \
                f"{INSTALL_FOLDER} @github/copilot-language-server"
            assert report(bed)["install_command"] == expected, report(bed)["install_command"]
            # Its menu offers Install (not pressed: that downloads).
            bed.click(bed.find(contains="Not installed"))
            until(bed, lambda: bed.exists("Install Copilot…"), "the menu offers Install")
            bed.screenshot("copilot-not-installed")
            bed.key("Escape")
        assert not bed.status()["errors"], bed.status()["errors"]

# --- Signing in: the device code shows, with Copy and Open GitHub. ---
with tempfile.TemporaryDirectory() as folder:
    os.environ["FAKE_COPILOT_SIGNED_OUT"] = "1"
    os.environ["FAKE_COPILOT_SIGN_IN_DELAY"] = "3"
    os.environ.pop("FAKE_COPILOT_LOG", None)
    settings = {"editor.autosave": False, "copilot.server_path": json.dumps(str(FAKE))}
    with Bed(folder, settings=settings, name="copilot-sign-in") as bed:
        until(bed, lambda: report(bed)["state"] == "Not signed in", "Copilot starts, signed out")
        until(bed, lambda: bed.exists(contains="Sign in"), "the status bar says Sign in")
        bed.click(bed.find(contains="Not signed in"))
        until(bed, lambda: bed.exists("Sign In to GitHub…"), "the menu offers signing in")
        bed.click(bed.find("Sign In to GitHub…"))
        until(bed, lambda: bed.exists("FAKE-1234"), "the device code shows")
        assert bed.exists("Copy") and bed.exists("Open GitHub")
        bed.screenshot("copilot-sign-in")
        bed.click(bed.find("Copy"))
        until(bed, lambda: bed.exists("Copied"), "Copy copies the code")
        # Entered on github.com (the fake takes 3 seconds): signed in.
        until(bed, lambda: report(bed)["state"] == "Ready", "signed in", seconds=20)
        assert report(bed)["user"] == "octocat"
        until(bed, lambda: not bed.exists("FAKE-1234"), "the code goes away")
        assert not bed.status()["errors"], bed.status()["errors"]
    del os.environ["FAKE_COPILOT_SIGNED_OUT"]
    del os.environ["FAKE_COPILOT_SIGN_IN_DELAY"]

# --- With the fake server. ---
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root / "main.py").write_text("\n")
    log = root / "server.log"
    os.environ["FAKE_COPILOT_LOG"] = str(log)
    settings = {"editor.autosave": False, "copilot.server_path": json.dumps(str(FAKE))}
    with Bed(folder, settings=settings) as bed:
        until(bed, lambda: report(bed)["state"] == "Ready", "Copilot starts and is signed in")
        assert report(bed)["user"] == "octocat"
        open_file(bed, "main.py")
        until(bed, lambda: logged(log, "textDocument/didOpen"), "the file is opened on the server")
        bed.wait(5)

        # A pause after typing: the rest of the line shows, grey.
        bed.type("print")
        until(bed, lambda: report(bed)["suggestion"] == '("hello, world")', "a suggestion shows")
        bed.wait(5)
        bed.screenshot("copilot-ghost-text")
        assert editor_text(bed).startswith("print\n") or editor_text(bed).strip() == "print"
        assert logged(log, "textDocument/didShowCompletion")
        # Tab takes it all, and the server hears it was accepted.
        bed.key("Tab")
        until(bed, lambda: 'print("hello, world")' in editor_text(bed), "Tab inserts it")
        until(bed, lambda: logged(log, "workspace/executeCommand", "github.copilot.didAcceptCompletionItem"),
              "the item's command runs")
        bed.screenshot("copilot-accepted")

        # Esc dismisses one, leaving the text as typed.
        bed.key("End")
        bed.key("Enter")
        bed.type("let")
        until(bed, lambda: report(bed)["suggestion"] == " total = a + b;", "another suggestion shows")
        bed.key("Escape")
        until(bed, lambda: report(bed)["suggestion"] is None, "Esc dismisses it")
        bed.wait(20)
        assert report(bed)["suggestion"] is None, "not asked again where it was dismissed"
        assert "let total" not in editor_text(bed)
        bed.screenshot("copilot-dismissed")

        # Typing on asks again; Ctrl+Right takes a word, Tab the rest.
        bed.type(" ")
        until(bed, lambda: report(bed)["suggestion"] == "total = a + b;", "a suggestion after the space")
        bed.key("Primary+ArrowRight")
        until(bed, lambda: "let total\n" in editor_text(bed) or editor_text(bed).rstrip().endswith("let total"),
              "Ctrl+Right takes a word")
        bed.wait(5)
        bed.screenshot("copilot-word")
        bed.key("Tab")
        until(bed, lambda: "let total = a + b;" in editor_text(bed), "Tab takes the rest")

        # Typing what it starts with keeps it showing; a multi-line one.
        bed.key("End")
        bed.key("Enter")
        bed.type("def")
        until(bed, lambda: report(bed)["suggestion"] == " add(a, b):\n    return a + b", "a two-line suggestion")
        bed.wait(5)
        bed.screenshot("copilot-multiline")
        bed.type(" ad")
        bed.wait(20)
        assert report(bed)["suggestion"] is not None, "typed through, it's still there"
        bed.screenshot("copilot-typed-through")
        bed.key("Tab")
        until(bed, lambda: "def add(a, b):\n    return a + b" in editor_text(bed), "the two lines go in")

        # Alt+] shows the next alternative.
        bed.key("Primary+End")
        bed.key("Enter")
        bed.type("print")
        until(bed, lambda: report(bed)["suggestion"] == '("hello, world")', "a suggestion to cycle")
        bed.key("Alt+]")
        until(bed, lambda: report(bed)["suggestion"] == '("hello, bEd")', "Alt+] shows an alternative")
        bed.screenshot("copilot-alternative")
        bed.key("Escape")
        assert not bed.status()["errors"], bed.status()["errors"]

        # Copilot Chat: ask, and insert the code it answers with.
        bed.invoke("copilot.chat")
        until(bed, lambda: bed.exists(contains="Ask Copilot"), "the chat panel opens")
        bed.click(bed.find(role="MultilineTextInput"))
        bed.type("Print something")
        bed.key("Enter")
        until(bed, lambda: bed.exists("Insert at Caret"), "Copilot answers with code")
        bed.screenshot("copilot-chat")
        assert logged(log, "conversation/create")
        bed.click(bed.find("Insert at Caret"))
        until(bed, lambda: 'print("from chat")' in editor_text(bed), "the code goes in at the caret")
        assert not bed.status()["errors"], bed.status()["errors"]
