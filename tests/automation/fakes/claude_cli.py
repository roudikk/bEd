"""A fake `claude` for tests/automation/claude.py: it speaks Claude Code's
stream-json over stdin and stdout as `claude -p --input-format stream-json
--output-format stream-json --permission-prompt-tool stdio` does, scripted:

- `initialize` is answered with two models, an account and Remote Control
  available; `remote_control` with a session URL.
- Each message gets: a streamed "Let me look." and a Bash tool use
  (`git status`), whose permission is asked (`can_use_tool`); allowed, the
  tool's result and a streamed "All clean." follow (denied, "Not run."),
  then a rate limit report (34% of the 5 hours, 12% of the week) and the
  result.

What it receives is logged, one JSON object a line, to the file named by
CLAUDE_FAKE_LOG, if set."""
import json
import os
import sys
import uuid

LOG = os.environ.get("CLAUDE_FAKE_LOG")
SESSION = str(uuid.uuid4())
# Long, as real ones are: its row must stay inside the panel.
COMMAND = "git status; git diff --stat; Get-ChildItem -Force .bed | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize"


def log(message):
    if LOG:
        with open(LOG, "a", encoding="utf-8") as file:
            file.write(json.dumps(message) + "\n")


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def event(event):
    send({"type": "stream_event", "event": event, "parent_tool_use_id": None, "session_id": SESSION})


def stream_text(message_id, text, then_tool=None):
    event({"type": "message_start", "message": {"id": message_id}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    for word in text.split(" "):
        event({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": word + " "}})
    event({"type": "content_block_stop", "index": 0})
    content = [{"type": "text", "text": text}]
    if then_tool:
        tool_id, name, tool_input = then_tool
        event({"type": "content_block_start", "index": 1,
               "content_block": {"type": "tool_use", "id": tool_id, "name": name, "input": {}}})
        event({"type": "content_block_delta", "index": 1,
               "delta": {"type": "input_json_delta", "partial_json": json.dumps(tool_input)}})
        event({"type": "content_block_stop", "index": 1})
        content.append({"type": "tool_use", "id": tool_id, "name": name, "input": tool_input})
    send({"type": "assistant", "message": {"id": message_id, "role": "assistant", "content": content},
          "parent_tool_use_id": None, "session_id": SESSION})
    event({"type": "message_stop"})


def think(message_id, text):
    event({"type": "message_start", "message": {"id": message_id}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}})
    event({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": text}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_stop"})


def read_file(message_id, tool_id, path):
    """A Read that needs no permission, with its result."""
    event({"type": "message_start", "message": {"id": message_id}})
    event({"type": "content_block_start", "index": 0,
           "content_block": {"type": "tool_use", "id": tool_id, "name": "Read", "input": {}}})
    event({"type": "content_block_delta", "index": 0,
           "delta": {"type": "input_json_delta", "partial_json": json.dumps({"file_path": path})}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_stop"})
    send({"type": "user", "parent_tool_use_id": None, "session_id": SESSION, "message": {
        "role": "user", "content": [{"type": "tool_result", "tool_use_id": tool_id, "content": "# hi"}]}})


def control_response(request_id, response):
    send({"type": "control_response",
          "response": {"subtype": "success", "request_id": request_id, "response": response}})


def said(message):
    """The text of a user message."""
    content = message.get("message", {}).get("content")
    if isinstance(content, str):
        return content.strip()
    return "".join(part.get("text", "") for part in content or [] if part.get("type") == "text").strip()


def main():
    turn = 0
    waiting = None  # the tool use waiting for its permission
    for line in sys.stdin:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        log(message)
        kind = message.get("type")
        if kind == "control_request":
            request = message["request"]
            subtype = request.get("subtype")
            if subtype == "initialize":
                control_response(message["request_id"], {
                    "models": [
                        {"value": "default", "displayName": "Default (recommended)", "description": "Opus",
                         "supportedEffortLevels": ["low", "medium", "high"]},
                        {"value": "haiku", "displayName": "Haiku", "description": "Fastest",
                         "supportedEffortLevels": []},
                    ],
                    "account": {"email": "someone@example.com", "subscriptionType": "max", "organization": ""},
                    "current_permission_mode": "default",
                    "commands": [
                        {"name": "clear", "description": "Clear the conversation", "argumentHint": ""},
                        {"name": "compact", "description": "Compact the conversation", "argumentHint": "[instructions]"},
                        {"name": "context", "description": "Show the context's use", "argumentHint": ""},
                        {"name": "__remote-workflow", "description": "plumbing", "argumentHint": ""},
                    ],
                    "remote_control_available": True,
                })
                send({"type": "system", "subtype": "init", "session_id": SESSION,
                      "permissionMode": "default", "model": "claude-opus"})
            elif subtype == "interrupt":
                # As Claude Code ends an interrupted turn: an error result.
                control_response(message["request_id"], {})
                if waiting:
                    waiting = None
                    send({"type": "result", "subtype": "error_during_execution", "is_error": True,
                          "session_id": SESSION})
            elif subtype == "remote_control":
                control_response(message["request_id"], {
                    "session_url": "https://claude.ai/code/session_fake" if request.get("enabled") else None,
                    "bridge_session_id": "session_fake",
                })
            else:
                control_response(message["request_id"], {})
        elif kind == "control_response" and waiting:
            answer = message["response"]["response"]
            tool_id = waiting
            waiting = None
            if answer.get("behavior") == "allow":
                send({"type": "user", "parent_tool_use_id": None, "session_id": SESSION, "message": {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": tool_id,
                                 "content": "On branch master\nnothing to commit, working tree clean"}]}})
                think(f"m{turn}t", "Clean tree; the README is all there is. Show the entry point.")
                read_file(f"m{turn}r", f"toolu_{turn}r", "README.md")
                stream_text(f"m{turn}b", "All clean. The entry point would be:\n\n```rust\n"
                            "fn main() {\n    println!(\"hello\"); // greet\n}\n```")
            else:
                send({"type": "user", "parent_tool_use_id": None, "session_id": SESSION, "message": {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": tool_id, "is_error": True,
                                 "content": "The user denied this."}]}})
                stream_text(f"m{turn}b", "Not run.")
            send({"type": "rate_limit_event", "session_id": SESSION, "rate_limit_info": {
                "status": "allowed", "rateLimitType": "five_hour", "utilization": 0.34, "resetsAt": 4102444800,
                "unifiedWindows": {"seven_day": {"utilization": 0.12, "resetsAt": 4102444800}}}})
            send({"type": "result", "subtype": "success", "is_error": False, "result": "done",
                  "session_id": SESSION, "total_cost_usd": 0.01})
        elif kind == "user" and any(part.get("type") == "image" for part in message["message"]["content"]
                                    if isinstance(message["message"]["content"], list)):
            # Thinking whose text Claude Code leaves out, as it does for some.
            think(str(uuid.uuid4()), "")
            stream_text(str(uuid.uuid4()), "Got the image and the file.")
            send({"type": "result", "subtype": "success", "is_error": False, "session_id": SESSION})
        elif kind == "user" and said(message) == "keep going":
            # A turn that goes on until it's interrupted.
            stream_text(str(uuid.uuid4()), "Working on it")
            waiting = "slow"
        elif kind == "user" and said(message) == "/clear":
            send({"type": "conversation_reset", "new_conversation_id": str(uuid.uuid4()), "trigger": "clear"})
            send({"type": "result", "subtype": "success", "is_error": False, "session_id": SESSION})
        elif kind == "user" and said(message) == "/context":
            send({"type": "assistant", "parent_tool_use_id": None, "session_id": SESSION, "message": {
                "id": str(uuid.uuid4()), "role": "assistant", "model": "<synthetic>",
                "content": [{"type": "text", "text": "## Context Usage\n\n**Tokens:** 31.4k / 200k (16%)"}]}})
            send({"type": "result", "subtype": "success", "is_error": False, "session_id": SESSION})
        elif kind == "user":
            turn += 1
            tool_id = f"toolu_{turn}"
            think(f"m{turn}0", "They want the status: run git status.")
            stream_text(f"m{turn}a", "Let me look.", (tool_id, "Bash", {"command": COMMAND}))
            waiting = tool_id
            send({"type": "control_request", "request_id": f"perm{turn}", "request": {
                "subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash",
                "input": {"command": COMMAND}, "tool_use_id": tool_id,
                "permission_suggestions": [{"type": "addRules", "behavior": "allow", "destination": "localSettings",
                                            "rules": [{"toolName": "Bash", "ruleContent": "git status:*"}]}]}})


if __name__ == "__main__":
    main()
