"""bEd's debug adapter for lldb: the part of the Debug Adapter Protocol bEd
speaks, served from inside lldb's own Python over a socket bEd listens on.

bEd uses it where lldb-dap can't run (LLVM 22's lldb-dap crashes on start
on Windows, passing a C FILE between two C runtimes). lldb itself runs it:

    lldb --no-lldbinit -b -o "script import bed_lldb_adapter; bed_lldb_adapter.serve(lldb.debugger, PORT)"

Requests: initialize, launch, setBreakpoints, setExceptionBreakpoints,
configurationDone, threads, stackTrace, scopes, variables, evaluate,
continue, next, stepIn, stepOut, pause, disconnect. Events: initialized,
output, stopped, continued, exited, terminated.

Rust's strings, string slices and vectors are shown as IntelliJ shows
them (lldb on Windows has no Rust support of its own): a string in quotes,
a vector by its size with its elements as members.
"""
import json
import os
import socket
import tempfile
import threading
import time

import lldb


def serve(debugger, port):
    Adapter(debugger, port).run()


class Adapter:
    def __init__(self, debugger, port):
        self.debugger = debugger
        self.socket = socket.create_connection(("127.0.0.1", port))
        self.lock = threading.Lock()
        self.seq = 0
        self.target = None
        self.process = None
        self.config = None
        self.launch_request = None
        self.breakpoints = {}
        self.references = {}
        self.next_reference = 1
        self.frames = {}
        self.done = False
        self.outputs = []

    # The wire.

    def send(self, message):
        with self.lock:
            self.seq += 1
            message["seq"] = self.seq
            body = json.dumps(message).encode("utf-8")
            self.socket.sendall(b"Content-Length: %d\r\n\r\n" % len(body) + body)

    def event(self, name, body=None):
        self.send({"type": "event", "event": name, "body": body or {}})

    def respond(self, request, body=None, error=None):
        message = {
            "type": "response",
            "request_seq": request["seq"],
            "command": request["command"],
            "success": error is None,
            "body": body or {},
        }
        if error is not None:
            message["message"] = error
            message["body"] = {"error": {"format": error}}
        self.send(message)

    def messages(self):
        buffer = b""
        while True:
            while b"\r\n\r\n" not in buffer:
                chunk = self.socket.recv(65536)
                if not chunk:
                    return
                buffer += chunk
            header, buffer = buffer.split(b"\r\n\r\n", 1)
            length = 0
            for line in header.split(b"\r\n"):
                name, _, value = line.partition(b":")
                if name.strip().lower() == b"content-length":
                    length = int(value.strip())
            while len(buffer) < length:
                chunk = self.socket.recv(65536)
                if not chunk:
                    return
                buffer += chunk
            body, buffer = buffer[:length], buffer[length:]
            yield json.loads(body.decode("utf-8"))

    def run(self):
        try:
            for request in self.messages():
                handler = getattr(self, "on_" + request.get("command", ""), None)
                if handler is None:
                    self.respond(request, error="unsupported: " + request.get("command", ""))
                    continue
                try:
                    handler(request, request.get("arguments") or {})
                except Exception as error:  # noqa: BLE001 — said to bEd, not raised
                    self.respond(request, error=str(error))
                if self.done:
                    break
        finally:
            self.done = True
            if self.process is not None and self.process.IsValid():
                state = self.process.GetState()
                if state not in (lldb.eStateExited, lldb.eStateDetached, lldb.eStateInvalid):
                    self.process.Kill()
            try:
                self.socket.close()
            except OSError:
                pass

    # Requests.

    def on_initialize(self, request, arguments):
        self.respond(request, {
            "supportsConfigurationDoneRequest": True,
            "supportsConditionalBreakpoints": True,
            "supportsEvaluateForHovers": True,
        })

    def on_launch(self, request, arguments):
        self.config = arguments
        program = arguments.get("program")
        error = lldb.SBError()
        self.target = self.debugger.CreateTarget(program, None, None, True, error)
        if not self.target or not self.target.IsValid():
            self.respond(request, error="lldb can't load %s: %s" % (program, error.GetCString()))
            return
        result = lldb.SBCommandReturnObject()
        for command in arguments.get("initCommands") or []:
            self.debugger.GetCommandInterpreter().HandleCommand(command, result)
        self.launch_request = request
        self.event("initialized")

    def on_setBreakpoints(self, request, arguments):
        path = arguments["source"]["path"]
        for breakpoint in self.breakpoints.pop(path, []):
            self.target.BreakpointDelete(breakpoint.GetID())
        made = []
        answers = []
        for wanted in arguments.get("breakpoints", []):
            breakpoint = self.target.BreakpointCreateByLocation(path, wanted["line"])
            if wanted.get("condition"):
                breakpoint.SetCondition(wanted["condition"])
            made.append(breakpoint)
            answers.append({
                "id": breakpoint.GetID(),
                "verified": breakpoint.GetNumLocations() > 0,
                "line": wanted["line"],
            })
        self.breakpoints[path] = made
        self.respond(request, {"breakpoints": answers})

    def on_setExceptionBreakpoints(self, request, arguments):
        self.respond(request, {"breakpoints": []})

    def on_configurationDone(self, request, arguments):
        self.respond(request)
        self.launch()

    def launch(self):
        request, config = self.launch_request, self.config
        info = lldb.SBLaunchInfo(config.get("args") or [])
        if config.get("cwd"):
            info.SetWorkingDirectory(config["cwd"])
        # The program's output, through files read as it's written.
        folder = tempfile.mkdtemp(prefix="bed-lldb-")
        out, err = os.path.join(folder, "stdout"), os.path.join(folder, "stderr")
        for path in (out, err):
            open(path, "wb").close()
        info.AddSuppressFileAction(0, True, False)
        info.AddOpenFileAction(1, out, False, True)
        info.AddOpenFileAction(2, err, False, True)
        environment = config.get("env")
        if environment:
            info.SetEnvironmentEntries(["%s=%s" % pair for pair in environment.items()], True)
        # The process's events come to a listener of the adapter's own, not
        # the debugger's, which lldb's own event thread reads too.
        listener = lldb.SBListener("bed")
        info.SetListener(listener)
        self.debugger.SetAsync(True)
        error = lldb.SBError()
        self.process = self.target.Launch(info, error)
        if not error.Success() or not self.process.IsValid():
            self.respond(request, error="The program couldn't be launched: %s" % error.GetCString())
            return
        self.respond(request)
        for path, category in ((out, "stdout"), (err, "stderr")):
            threading.Thread(target=self.follow, args=(path, category), daemon=True).start()
        threading.Thread(target=self.events, args=(listener,), daemon=True).start()

    def follow(self, path, category):
        with open(path, "rb") as file:
            while True:
                chunk = file.read(65536)
                if chunk:
                    self.event("output", {"category": category, "output": chunk.decode("utf-8", "replace")})
                    continue
                if self.done or self.exited():
                    rest = file.read()
                    if rest:
                        self.event("output", {"category": category, "output": rest.decode("utf-8", "replace")})
                    return
                time.sleep(0.05)

    def exited(self):
        return self.process is not None and self.process.GetState() in (lldb.eStateExited, lldb.eStateDetached)

    def events(self, listener):
        event = lldb.SBEvent()
        while not self.done:
            if not listener.WaitForEvent(1, event):
                continue
            if not lldb.SBProcess.EventIsProcessEvent(event):
                continue
            state = lldb.SBProcess.GetStateFromEvent(event)
            if state == lldb.eStateStopped:
                if lldb.SBProcess.GetRestartedFromEvent(event):
                    continue
                self.stopped()
            elif state == lldb.eStateRunning:
                self.references.clear()
                self.frames.clear()
                self.event("continued", {"allThreadsContinued": True})
            elif state in (lldb.eStateExited, lldb.eStateDetached):
                time.sleep(0.2)
                self.event("exited", {"exitCode": self.process.GetExitStatus()})
                self.event("terminated")
                return
            elif state == lldb.eStateCrashed:
                self.stopped("exception")

    def stopped(self, reason=None):
        thread = None
        for candidate in self.process:
            if candidate.GetStopReason() not in (lldb.eStopReasonNone, lldb.eStopReasonInvalid):
                thread = candidate
                break
        thread = thread or self.process.GetSelectedThread()
        if thread is not None and thread.IsValid():
            self.process.SetSelectedThread(thread)
        kind = thread.GetStopReason() if thread is not None else lldb.eStopReasonNone
        if reason is None:
            reason = {
                lldb.eStopReasonBreakpoint: "breakpoint",
                lldb.eStopReasonPlanComplete: "step",
                lldb.eStopReasonException: "exception",
                lldb.eStopReasonSignal: "pause",
            }.get(kind, "pause")
        self.event("stopped", {
            "reason": reason,
            "threadId": thread.GetThreadID() if thread is not None else 0,
            "allThreadsStopped": True,
        })

    def thread(self, arguments):
        wanted = arguments.get("threadId")
        for thread in self.process:
            if thread.GetThreadID() == wanted:
                return thread
        return self.process.GetSelectedThread()

    def on_threads(self, request, arguments):
        threads = []
        if self.process is not None:
            for thread in self.process:
                name = thread.GetName() or ("Thread #%d" % thread.GetIndexID())
                threads.append({"id": thread.GetThreadID(), "name": name})
        self.respond(request, {"threads": threads})

    def on_stackTrace(self, request, arguments):
        thread = self.thread(arguments)
        frames = []
        levels = arguments.get("levels") or 100
        for frame in thread:
            if len(frames) >= levels:
                break
            identity = (thread.GetIndexID() << 16) | frame.GetFrameID()
            self.frames[identity] = frame
            entry = frame.GetLineEntry()
            spec = entry.GetFileSpec()
            item = {
                "id": identity,
                "name": frame.GetDisplayFunctionName() or frame.GetFunctionName() or "??",
                "line": entry.GetLine() if entry.IsValid() else 0,
                "column": entry.GetColumn() if entry.IsValid() else 0,
            }
            if spec.IsValid() and spec.GetFilename():
                item["source"] = {"name": spec.GetFilename(), "path": spec.fullpath}
            frames.append(item)
        self.respond(request, {"stackFrames": frames, "totalFrames": len(frames)})

    def reference(self, values):
        number = self.next_reference
        self.next_reference += 1
        self.references[number] = values
        return number

    def on_scopes(self, request, arguments):
        frame = self.frames.get(arguments["frameId"])
        if frame is None:
            self.respond(request, error="That frame is gone")
            return
        values = frame.GetVariables(True, True, False, True)
        locals_ = [values.GetValueAtIndex(i) for i in range(values.GetSize())]
        self.respond(request, {"scopes": [{
            "name": "Locals",
            "presentationHint": "locals",
            "variablesReference": self.reference(locals_),
            "expensive": False,
        }]})

    def on_variables(self, request, arguments):
        values = self.references.get(arguments["variablesReference"], [])
        self.respond(request, {"variables": [self.variable(value) for value in values]})

    def variable(self, value, name=None):
        shown, members = render(value, self.process)
        return {
            "name": name or value.GetName() or "",
            "value": shown,
            "type": value.GetDisplayTypeName() or value.GetTypeName() or "",
            "variablesReference": self.reference(members) if members else 0,
        }

    def on_evaluate(self, request, arguments):
        frame = self.frames.get(arguments.get("frameId"))
        if frame is None and self.process is not None:
            frame = self.process.GetSelectedThread().GetSelectedFrame()
        if frame is None:
            self.respond(request, error="Not stopped")
            return
        expression = arguments["expression"]
        value = frame.GetValueForVariablePath(expression)
        if not value or not value.IsValid() or value.GetError().Fail():
            value = frame.EvaluateExpression(expression)
        if not value or not value.IsValid() or value.GetError().Fail():
            message = value.GetError().GetCString() if value else None
            self.respond(request, error=(message or "Cannot evaluate %s" % expression).strip())
            return
        answer = self.variable(value, expression)
        self.respond(request, {
            "result": answer["value"],
            "type": answer["type"],
            "variablesReference": answer["variablesReference"],
        })

    def on_continue(self, request, arguments):
        self.respond(request, {"allThreadsContinued": True})
        self.process.Continue()

    def on_next(self, request, arguments):
        self.respond(request)
        self.thread(arguments).StepOver()

    def on_stepIn(self, request, arguments):
        self.respond(request)
        self.thread(arguments).StepInto()

    def on_stepOut(self, request, arguments):
        self.respond(request)
        self.thread(arguments).StepOut()

    def on_pause(self, request, arguments):
        self.respond(request)
        self.process.Stop()

    def on_disconnect(self, request, arguments):
        if self.process is not None and self.process.IsValid() and not self.exited():
            self.process.Kill()
        self.respond(request)
        self.done = True


# Values.

ELEMENTS = 100


def path(value, *paths):
    """The first of `paths` (expression paths) that `value` has."""
    for candidate in paths:
        found = value.GetValueForExpressionPath(candidate)
        if found and found.IsValid() and not found.GetError().Fail():
            return found
    return None


def read_text(process, address, length):
    if not address or length <= 0:
        return ""
    error = lldb.SBError()
    data = process.ReadMemory(address, min(length, 4096), error)
    if not error.Success():
        return None
    return data.decode("utf-8", "replace")


def quoted(text):
    shown = text if len(text) <= 200 else text[:200] + "…"
    return '"' + shown.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


# Rust's primitive types as a PDB names them.
PDB_NAMES = {
    "i8": "signed char", "u8": "unsigned char", "i16": "short", "u16": "unsigned short",
    "i32": "int", "u32": "unsigned int", "i64": "__int64", "u64": "unsigned __int64",
    "isize": "__int64", "usize": "unsigned __int64", "f32": "float", "f64": "double",
    "bool": "bool", "char": "char32_t",
}


def element_type(value):
    """A `Vec<T>`'s `T`: its template argument, else read from its name."""
    kind = value.GetType()
    element = kind.GetTemplateArgumentType(0)
    if element and element.IsValid() and element.GetByteSize() > 0:
        return element
    name = kind.GetName()
    inner = name[name.find("<") + 1:name.rfind(">")]
    depth, cut = 0, len(inner)
    for at, c in enumerate(inner):
        if c == "<":
            depth += 1
        elif c == ">":
            depth -= 1
        elif c == "," and depth == 0:
            cut = at
            break
    inner = inner[:cut].strip()
    target = value.GetTarget()
    for candidate in (inner, PDB_NAMES.get(inner)):
        if candidate:
            found = target.FindFirstType(candidate)
            if found and found.IsValid() and found.GetByteSize() > 0:
                return found
    return None


def rust_vec(value):
    """A Rust `Vec`'s data pointer and length."""
    length = path(value, ".len")
    pointer = path(value, ".buf.inner.ptr.pointer.pointer", ".buf.ptr.pointer.pointer", ".buf.ptr.pointer")
    if length is None or pointer is None:
        return None
    return pointer.GetValueAsUnsigned(), length.GetValueAsUnsigned()


def render(value, process):
    """A value's text, and its members (for a reference), as IntelliJ shows
    them."""
    kind = value.GetTypeName() or ""
    if kind == "alloc::string::String":
        vec = path(value, ".vec")
        found = rust_vec(vec) if vec is not None else None
        if found:
            text = read_text(process, found[0], found[1])
            if text is not None:
                return quoted(text), []
    if kind in ("ref$<str>", "&str", "str*") or kind.startswith("ref$<str"):
        pointer = path(value, ".data_ptr")
        length = path(value, ".length")
        if pointer is not None and length is not None:
            text = read_text(process, pointer.GetValueAsUnsigned(), length.GetValueAsUnsigned())
            if text is not None:
                return quoted(text), []
    if kind.startswith("ref$<slice2$<") or kind.startswith("ref_mut$<slice2$<"):
        # A slice: its elements, as a vector's.
        pointer = path(value, ".data_ptr")
        length = path(value, ".length")
        element = pointer.GetType().GetPointeeType() if pointer is not None else None
        if pointer is not None and length is not None and element and element.GetByteSize() > 0:
            address, count = pointer.GetValueAsUnsigned(), length.GetValueAsUnsigned()
            size = element.GetByteSize()
            members = [
                value.CreateValueFromAddress("[%d]" % index, address + index * size, element)
                for index in range(min(count, ELEMENTS))
            ]
            return "size = %d" % count, members
    if (value.GetType().IsPointerType() or value.GetType().IsReferenceType()) and kind.startswith(("ref$<", "ref_mut$<", "&")):
        # A reference: what it refers to, as IntelliJ shows it.
        target = value.Dereference()
        if target and target.IsValid() and not target.GetError().Fail():
            return render(target, process)
    if kind.startswith("alloc::vec::Vec<"):
        found = rust_vec(value)
        element = element_type(value)
        if found and element is not None:
            address, length = found
            size = element.GetByteSize()
            members = [
                value.CreateValueFromAddress("[%d]" % index, address + index * size, element)
                for index in range(min(length, ELEMENTS))
            ]
            return "size = %d" % length, members
    if value.GetError().Fail():
        return "<not available>", []
    summary = value.GetSummary()
    shown = value.GetValue()
    count = value.GetNumChildren()
    members = [value.GetChildAtIndex(i) for i in range(min(count, ELEMENTS))]
    if shown is None and summary is not None:
        shown = summary
    elif shown is not None and summary is not None:
        shown = "%s %s" % (shown, summary)
    if shown is None:
        if count and members:
            inner = []
            for member in members[:4]:
                text, _ = render(member, process)
                inner.append("%s: %s" % (member.GetName(), text if len(text) < 30 else "…"))
            shown = "{%s%s}" % (", ".join(inner), ", …" if count > 4 else "")
        else:
            shown = "{}"
    return shown, members
