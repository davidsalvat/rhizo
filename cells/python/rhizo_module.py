"""Modules from Python (spec `cell-modules`, design D1 and D2 of
`add-cell-modules`): the client an agent adds a module with, and the
server of the `repl:python` interface a module runs.

Client. `add(module, label)` sends an `add` request on the cell's kernel
endpoint, `/run/rhizo/kernel`, in the control protocol's frames (written
here by hand, as a program in any language would), and returns the
module's channel, `/run/rhizo/chan/<label>`, as a `Module`; a refusal
raises `OSError` with the kernel's error number. `Module.request(dict)`
sends one JSON message carrying an `id` and returns the reply with that
`id`; `Module.eval(code)` is the `repl:python` request.

Server. `python rhizo_module.py serve repl:python [MODULE...]` imports
each `MODULE` (its warm-up), prints `warm` and sleeps until it has a
parent, however late the host freezes it as the module's template; each
copy then serves its parent on `/run/rhizo/chan/parent` until end of file,
first reseeding `random` when its copy generation is no longer the
template's. A request is
`{"id": N, "code": TEXT}`, with `"seconds"` for its time limit (10 by
default); the reply is `{"id": N, "output": TEXT}`, what the code printed
and, as in the REPL, the `repr` of a last expression that is not None,
capped at 4000 characters, as `agent_chat.py`'s snippet tool returns it.
The session persists: names a request defines stay for the next. A
message that is no such request gets `{"id": N, "error": TEXT}` (`id`
null when it has none).

Run with no argument (as `pack_stdlib.py` runs it to find the modules it
imports), it checks the snippet's limits and does nothing else.
"""

import ast
import contextlib
import errno
import importlib
import io
import json
import os
import random
import struct
import sys
import time
import traceback

# Control protocol (crate `rhizo-control`): magic, version, and the kinds
# of `add` and of its replies.
MAGIC = b"\x01Z"
VERSION = 17
ADD, DONE, FAILED = 0x27, 0x81, 0x82
# A message's most bytes on a channel.
MESSAGE = 1 << 16
# A request's default time limit, and characters of output kept.
SECONDS = 10.0
OUTPUT_CAP = 4000


def _bytes(b):
    return struct.pack("<I", len(b)) + b


def _frame(kind, ident, payload):
    return MAGIC + bytes([VERSION, kind]) + struct.pack("<II", ident, len(payload)) + payload


class Module:
    """A module added to this cell: its channel, and the module child's
    number as this cell sees it."""

    def __init__(self, label, cell):
        self.label, self.cell, self.next = label, cell, 1
        self.fd = os.open("/run/rhizo/chan/" + label, os.O_RDWR)

    def request(self, message):
        """Sends `message` (a dict) with a new `id`; returns the reply."""
        ident, self.next = self.next, self.next + 1
        os.write(self.fd, json.dumps(dict(message, id=ident)).encode())
        message = os.read(self.fd, MESSAGE)
        if not message:
            raise OSError("module %s ended" % self.label)
        reply = json.loads(message)
        if reply.get("id") != ident:
            raise OSError("reply %r to request %d" % (reply.get("id"), ident))
        return reply

    def eval(self, code, seconds=SECONDS):
        """Evaluates `code` in the module's `repl:python` session."""
        reply = self.request({"code": code, "seconds": seconds})
        if "error" in reply:
            raise OSError(reply["error"])
        return reply["output"]

    def close(self):
        os.close(self.fd)


# What a refusal for limits the child could not run in lacks.
LACKS = {errno.ENOMEM: "memory", errno.ETIME: "cpu", errno.ENOBUFS: "sockets"}


def add(module, label, version="", memory=0, sockets=0, cpu=0):
    """Adds `module` (at a version `version` is a prefix of, in whole
    parts) as `label`, with at least the module's least limits: `memory` in
    bytes, `sockets`, and `cpu` in seconds."""
    payload = _bytes(module.encode()) + _bytes(version.encode()) + _bytes(label.encode())
    payload += struct.pack("<QQII", memory, int(cpu * 1e9), sockets, 0)
    k = os.open("/run/rhizo/kernel", os.O_RDWR)
    try:
        os.write(k, _frame(ADD, 1, payload))
        reply = os.read(k, MESSAGE)
    finally:
        os.close(k)
    kind = reply[3] if reply[:3] == MAGIC + bytes([VERSION]) else None
    if kind == DONE and len(reply) == 16:
        return Module(label, struct.unpack_from("<I", reply, 12)[0])
    if kind == FAILED and len(reply) == 14:
        e = struct.unpack_from("<H", reply, 12)[0]
        why = os.strerror(e)
        if e in LACKS:
            why += ": its cell needs `%s`: ask for some, or load a module whose least limits have it" % LACKS[e]
        raise OSError(e, "%s: %s" % (module, why))
    raise OSError("not a reply to add: %r" % reply[:16])


class Capped(io.TextIOBase):
    """A text stream that keeps the first `OUTPUT_CAP` characters."""

    def __init__(self):
        self.kept, self.size, self.dropped = [], 0, 0

    def writable(self):
        return True

    def write(self, text):
        room = max(OUTPUT_CAP - self.size, 0)
        self.kept.append(text[:room])
        self.size += min(len(text), room)
        self.dropped += max(len(text) - room, 0)
        return len(text)

    def text(self):
        out = "".join(self.kept)
        if self.dropped:
            out += "\n[%d more characters dropped]" % self.dropped
        return out


class TimeUp(Exception):
    pass


def run(code, namespace, seconds):
    """Runs `code` in `namespace`, its output captured and capped, stopped
    at the first line it runs after `seconds`; as in the REPL, a last
    statement that is an expression prints its value's `repr` unless it
    is None."""
    out = Capped()
    deadline = time.monotonic() + seconds

    def trace(frame, event, arg):
        if time.monotonic() > deadline:
            raise TimeUp()
        return trace

    try:
        tree = ast.parse(code, "<request>")
        last = None
        if tree.body and isinstance(tree.body[-1], ast.Expr):
            last = compile(ast.Expression(tree.body.pop().value), "<request>", "eval")
        body = compile(tree, "<request>", "exec")
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            sys.settrace(trace)
            try:
                exec(body, namespace)
                value = None if last is None else eval(last, namespace)
            finally:
                sys.settrace(None)
            if value is not None:
                print(repr(value))
    except TimeUp:
        out.write("%s[stopped after %g seconds]" % ("\n" if out.size else "", seconds))
    except BaseException:
        out.write(traceback.format_exc(limit=-3))
    return out.text() or "(no output)"


def answer(message, namespace):
    """The reply to one `repl:python` message."""
    ident = None
    try:
        request = json.loads(message)
        ident = request.get("id")
        code, seconds = request["code"], float(request.get("seconds", SECONDS))
        if not isinstance(code, str):
            raise TypeError("code is no string")
    except Exception as e:  # noqa: BLE001 (any malformed request is answered)
        return {"id": ident, "error": "%s: %s" % (type(e).__name__, e)}
    return {"id": ident, "output": run(code, namespace, seconds)}


def generation():
    """The cell's copy generation, which changes in every copy of it; None
    outside Rhizo."""
    try:
        with open("/run/rhizo/generation", "rb") as f:
            return f.read()
    except OSError:
        return None


def serve(interface, modules):
    if interface != "repl:python":
        sys.exit("no such interface: %s" % interface)
    for m in modules:
        importlib.import_module(m)
    seen = generation()
    print("warm", flush=True)
    # A copy starts to serve at the end of the sleep it was frozen in, so
    # the step is short. A server never frozen wakes up at each until its
    # host ends it: a builder's life is short.
    fd = None
    while fd is None:
        time.sleep(0.05)
        with contextlib.suppress(FileNotFoundError):  # no copy yet
            fd = os.open("/run/rhizo/chan/parent", os.O_RDWR)
    namespace = {"__name__": "__module__"}
    while message := os.read(fd, MESSAGE):
        # Every add is a copy of the template (design D1 of
        # `add-cell-modules`, D22 of `add-cell-hierarchy`): a copy draws
        # its own numbers, reseeded once it sees its generation changed.
        if (now := generation()) != seen:
            random.seed()
            seen = now
        os.write(fd, json.dumps(answer(message, namespace)).encode())


def main():
    if sys.argv[1:2] == ["serve"] and len(sys.argv) > 2:
        serve(sys.argv[2], sys.argv[3:])
        return
    # The limits hold (this runs whenever the cell's files are packed, so
    # a broken limit fails the build).
    ns = {}
    assert answer(b'{"id": 1, "code": "x = 6 * 7"}', ns) == {"id": 1, "output": "(no output)"}
    assert answer(b'{"id": 2, "code": "x"}', ns) == {"id": 2, "output": "42\n"}
    assert answer(b'{"id": 3, "code": "print(1)\\nwhile True: pass", "seconds": 0.05}', ns)[
        "output"
    ] == "1\n\n[stopped after 0.05 seconds]"
    assert answer(b'{"id": 4, "code": "print(\'x\' * 5000)"}', ns)["output"].endswith(
        "x\n[1001 more characters dropped]"
    )
    assert "ZeroDivisionError" in answer(b'{"id": 5, "code": "1 / 0"}', ns)["output"]
    assert answer(b'{"code": 1}', ns) == {"id": None, "error": "TypeError: code is no string"}
    assert answer(b"[", ns)["id"] is None


if __name__ == "__main__":
    main()
