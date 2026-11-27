"""A stand-in for GitHub's Copilot language server, for tests: it speaks
LSP over stdio as the real one does, and answers with canned text.

- `initialize`, `checkStatus` (signed in as "octocat", unless started with
  `--signed-out`), `signIn` (a device code, and a command that finishes it).
- `textDocument/inlineCompletion`: when the caret's line, as typed so far,
  starts one of CANNED's lines, the rest of that line (from the line's
  start to the caret, as Copilot's ranges go). Each alternative in
  ALTERNATIVES too, when invoked (cycling).
- `conversation/create` and `/turn`: a reply with a code block, streamed
  as `$/progress` reports.

With FAKE_COPILOT_SIGNED_OUT set it starts signed out, and with
FAKE_COPILOT_SIGN_IN_DELAY (seconds) the device flow takes that long to
finish, as when you're entering the code.

Every message it receives is appended to the file named by
FAKE_COPILOT_LOG (one JSON object per line), so a test can see what bEd
told it. Standard library only.
"""
import json
import os
import sys
import threading

CANNED = [
    'print("hello, world")',
    "let total = a + b;",
    "def add(a, b):\n    return a + b",
]

ALTERNATIVES = {
    'print("hello, world")': ['print("hello, bEd")'],
}

LOG = os.environ.get("FAKE_COPILOT_LOG")
SIGNED_IN = "--signed-out" not in sys.argv and not os.environ.get("FAKE_COPILOT_SIGNED_OUT")
SIGN_IN_DELAY = float(os.environ.get("FAKE_COPILOT_SIGN_IN_DELAY") or 0)
WRITING = threading.Lock()

documents = {}


def log(message):
    if LOG:
        with open(LOG, "a", encoding="utf-8") as file:
            file.write(json.dumps(message) + "\n")


def read():
    """One framed message from stdin, or None at the end."""
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.decode("ascii").strip()
        if not line:
            if length is not None:
                break
            continue
        key, _, value = line.partition(":")
        if key.strip().lower() == "content-length":
            length = int(value.strip())
    return json.loads(sys.stdin.buffer.read(length).decode("utf-8"))


def send(message):
    body = json.dumps(message).encode("utf-8")
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def respond(message, result):
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})


def utf16_column(line, column):
    """The UTF-16 column `column` as a Python index into `line`."""
    units = 0
    for index, char in enumerate(line):
        if units >= column:
            return index
        units += 2 if ord(char) > 0xFFFF else 1
    return len(line)


def completions(params, invoked):
    text = documents.get(params["textDocument"]["uri"], "")
    position = params["position"]
    lines = text.split("\n")
    if position["line"] >= len(lines):
        return {"items": []}
    line = lines[position["line"]]
    typed = line[: utf16_column(line, position["character"])]
    indent = typed[: len(typed) - len(typed.lstrip())]
    word = typed.strip()
    items = []
    if word:
        for canned in CANNED:
            if canned.startswith(word) and canned != word:
                choices = [canned] + (ALTERNATIVES.get(canned, []) if invoked else [])
                for number, choice in enumerate(choices):
                    items.append({
                        "insertText": indent + choice,
                        "range": {
                            "start": {"line": position["line"], "character": 0},
                            "end": position,
                        },
                        "command": {
                            "title": "Accept",
                            "command": "github.copilot.didAcceptCompletionItem",
                            "arguments": [f"fake-{number}"],
                        },
                    })
                break
    return {"items": items}


def chat(message):
    params = message["params"]
    token = params["workDoneToken"]
    reply = "Here's one way:\n\n```python\nprint(\"from chat\")\n```\n"
    send({"jsonrpc": "2.0", "method": "$/progress",
          "params": {"token": token, "value": {"kind": "begin", "conversationId": "conversation-1"}}})
    for piece in (reply[:10], reply[10:]):
        send({"jsonrpc": "2.0", "method": "$/progress",
              "params": {"token": token, "value": {"kind": "report", "reply": piece}}})
    send({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": token, "value": {"kind": "end"}}})
    respond(message, {"conversationId": "conversation-1", "turnId": "turn-1"})


def main():
    global SIGNED_IN
    while True:
        message = read()
        if message is None:
            return
        log(message)
        method = message.get("method")
        params = message.get("params") or {}
        if "id" not in message or method is None:
            # A notification (or an answer to something we asked).
            if method == "textDocument/didOpen":
                document = params["textDocument"]
                documents[document["uri"]] = document["text"]
            elif method == "textDocument/didChange":
                documents[params["textDocument"]["uri"]] = params["contentChanges"][-1]["text"]
            elif method == "exit":
                return
            continue
        if method == "initialize":
            respond(message, {
                "capabilities": {"textDocumentSync": 1, "inlineCompletionProvider": {}},
                "serverInfo": {"name": "fake-copilot", "version": "0"},
            })
            send({"jsonrpc": "2.0", "method": "didChangeStatus", "params": {"kind": "Normal", "message": ""}})
        elif method == "checkStatus":
            respond(message, {"status": "OK", "user": "octocat"} if SIGNED_IN else {"status": "NotSignedIn"})
        elif method == "signIn":
            respond(message, {
                "userCode": "FAKE-1234",
                "verificationUri": "https://github.com/login/device",
                "command": {"command": "github.copilot.finishDeviceFlow", "arguments": [], "title": "Sign in"},
            })
        elif method == "signOut":
            SIGNED_IN = False
            respond(message, {"status": "NotSignedIn"})
        elif method == "workspace/executeCommand":
            if params.get("command") == "github.copilot.finishDeviceFlow":
                SIGNED_IN = True
                finish = lambda message=message: respond(message, {"status": "OK", "user": "octocat"})
                if SIGN_IN_DELAY:
                    threading.Timer(SIGN_IN_DELAY, finish).start()
                else:
                    finish()
            else:
                respond(message, None)
        elif method == "textDocument/inlineCompletion":
            invoked = params.get("context", {}).get("triggerKind") == 1
            respond(message, completions(params, invoked))
        elif method in ("conversation/create", "conversation/turn"):
            chat(message)
        elif method == "shutdown":
            respond(message, None)
        else:
            send({"jsonrpc": "2.0", "id": message["id"],
                  "error": {"code": -32601, "message": f"Unhandled method {method}"}})


if __name__ == "__main__":
    main()
