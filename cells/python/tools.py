# The tools of a chat in Python (change `add-chat-tools`, design D10 to D13):
# it answers `{"id": N, "tool": NAME, ...}` on the newest channel
# `/run/rhizo/chan/tools-K` with `{"id": N, "output" or "error": TEXT}`, as
# `cells/bun/tools.js` does.
import ast
import builtins
import importlib
import io
import json
import os
import random
import re
import signal
import ssl
import sys
import sysconfig
import time
import traceback
import types

RHIZO = "/run/rhizo"
MESSAGE = 64 << 10  # a channel's longest message
OUTPUT = 4000  # characters of a snippet's output kept, half from each end
READ = 16000  # bytes of a file or a list kept
SECONDS = 10
SNIPPET = "<snippet>"

# What a server in a cell imports before it is frozen, beside every extension
# module: the image has no compiled modules, so a snippet would wait for them.
COMMON = """argparse asyncio base64 bisect calendar collections contextlib copy csv
dataclasses datetime decimal difflib email enum fractions functools glob gzip hashlib
heapq html http.client http.server inspect itertools logging math operator pathlib pickle
pprint secrets shutil sqlite3 statistics string subprocess tempfile textwrap threading
typing unittest urllib.parse urllib.request uuid xml.etree.ElementTree zipfile zoneinfo"""


class Printed(io.TextIOBase):
    """What a snippet prints: all of it, or its two ends, where errors and
    totals are."""

    start = rest = ""
    length = 0

    def writable(self):
        return True

    def write(self, text):
        self.length += len(text)
        room = OUTPUT // 2 - len(self.start)
        self.start += text[:room]
        self.rest += text[room:]
        # Not at each line: it copies what it keeps.
        if len(self.rest) > 4 * OUTPUT:
            self.rest = self.rest[-OUTPUT // 2 :]
        return len(text)

    def take(self):
        text = self.start + self.rest
        if self.length > OUTPUT:
            out = f"\n[{self.length - OUTPUT} characters left out: this is not the whole output]\n"
            text = self.start + out + self.rest[-OUTPUT // 2 :]
        self.start = self.rest = ""
        self.length = 0
        return text


class TimeUp(BaseException):
    pass


def time_up(_, frame):
    """Stops the snippet, wherever it is, and never the server."""
    while frame:
        if frame.f_code.co_filename == SNIPPET:
            raise TimeUp
        frame = frame.f_back


def generation():
    """The cell's copy generation, new in every copy of it."""
    try:
        with open(f"{RHIZO}/generation", "rb") as f:
            return f.read()
    except OSError:
        return b""


printed = Printed()
main = types.ModuleType("__main__")
seen = generation()


class Returned(BaseException):
    pass


class Returns(ast.NodeTransformer):
    """Lets a snippet `return` outside a function, as in JavaScript: it shows
    the value and ends. Names that no snippet can write stand for the two."""

    vars(builtins).update({"<show>": sys.__displayhook__, "<returned>": Returned})

    def visit_Return(self, node):
        value = node.value or ast.Constant(None)
        show = ast.Expr(ast.Call(ast.Name("<show>", ast.Load()), [value], []))
        end = ast.Raise(ast.Name("<returned>", ast.Load()))
        return [ast.fix_missing_locations(ast.copy_location(n, node)) for n in (show, end)]

    def leave(self, node):
        return node

    visit_FunctionDef = visit_AsyncFunctionDef = visit_ClassDef = leave


def execute(code):
    tree = Returns().visit(ast.parse(code, SNIPPET))
    last = tree.body[-1:] if tree.body and isinstance(tree.body[-1], ast.Expr) else []
    if last:
        tree.body.pop()
    exec(compile(tree, SNIPPET, "exec"), vars(main))
    # As the interpreter shows a value: `repr` runs within the snippet.
    exec(compile(ast.Interactive(last), SNIPPET, "single"), vars(main))


def failed(e):
    """The error as told from the snippet's first frame on."""
    tb = e.__traceback__
    while tb and tb.tb_frame.f_code.co_filename != SNIPPET:
        tb = tb.tb_next
    return "".join(traceback.format_exception(type(e), e, tb, limit=-5))


def run_python(code, seconds=SECONDS):
    global seen
    now = generation()
    if now != seen:
        random.seed()
        ssl.RAND_add(os.urandom(32), 32.0)
        seen = now
    # What an earlier snippet may have replaced.
    sys.modules["__main__"] = main
    sys.stdin = io.StringIO()
    sys.stdout = sys.stderr = printed
    sys.displayhook = sys.__displayhook__
    signal.signal(signal.SIGALRM, time_up)
    # Again and again, for a snippet that catches it.
    signal.setitimer(signal.ITIMER_REAL, seconds, 0.25)
    try:
        try:
            execute(code)
        except TimeUp:
            raise
        except Returned:
            pass
        except BaseException as e:
            printed.write(failed(e))
    except TimeUp:
        printed.write(f"[stopped after {seconds} seconds; variables and files are kept]")
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
    return printed.take() or "(no output)"


def cut(data):
    """The first `READ` bytes of `data`, whole characters."""
    end = min(len(data), READ)
    while 0 < end < len(data) and data[end] & 0xC0 == 0x80:
        end -= 1
    return data[:end].decode(errors="replace") + ("\n[truncated]" if len(data) > READ else "")


def read_file(path):
    with open(path, "rb") as f:
        return cut(f.read(READ + 1))


def write_file(path, content, append=False):
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path, "ab" if append else "wb") as f:
        f.write(content.encode(errors="replace"))
    return f"{'added' if append else 'wrote'} {len(content)} characters to {path}"


def list_dir(path):
    at = path or "/"
    names = (n + "/" * os.path.isdir(os.path.join(at, n)) for n in sorted(os.listdir(at)))
    return cut("\n".join(names).encode(errors="replace")) or "(empty)"


TOOLS = {f.__name__: f for f in (run_python, read_file, write_file, list_dir)}
answered = False  # whether this cell, or the one it is a copy of, did


def answer(message):
    """The reply to one message, which fits one. The first one says so: by it
    the agent knows a cell that has nothing of an earlier one."""
    global answered
    number = None
    try:
        call = json.loads(message)
        number = call.pop("id", None)
        tool = call.pop("tool", None)
        if tool not in TOOLS:
            raise ValueError(f"no tool named {tool}")
        reply = {"id": number, "output": TOOLS[tool](**call)}
    except Exception as e:
        reply = {"id": number, "error": str(e)[:OUTPUT]}
    if not answered:
        reply["first"] = answered = True
    text = json.dumps(reply, ensure_ascii=False).encode(errors="replace")
    if len(text) <= MESSAGE:
        return text
    why = "the result does not fit a message: too many control characters"
    return json.dumps({"id": number, "error": why}).encode()


def channel_after(last):
    """The newest channel of the host's, once there is one after `last`."""
    copy, looks = None, 0
    while True:
        try:
            names = os.listdir(f"{RHIZO}/chan")
        except OSError:
            names = []  # none given yet
        numbers = [int(m[1]) for m in map(re.compile(r"tools-(\d+)").fullmatch, names) if m]
        newest = max(numbers, default=0)
        if newest > last:
            # Each entry counts as a socket of this cell and of its copies.
            for n in numbers:
                if n < newest:
                    os.unlink(f"{RHIZO}/chan/tools-{n}")
            return newest
        # Often just after a copy, whose channel is on its way; then seldom.
        now = generation()
        looks = looks + 1 if now == copy else 0
        copy = now
        time.sleep(0.001 if looks < 50 else 0.02)


def settle_in():
    """Imports what snippets may want, and removes the files not read again: a
    snapshot would hold their bytes. Only where the files are this program's
    own, as `rhizo` says."""
    stdlib = sysconfig.get_path("stdlib")
    built = os.path.join(stdlib, "lib-dynload")
    # Those with `_test` or `xx` in front are Python's own trials.
    names = [f.partition(".")[0] for f in os.listdir(built)]
    for name in COMMON.split() + [n for n in names if not n.startswith(("_test", "_xx", "xx"))]:
        try:
            importlib.import_module(name)
        except ImportError:
            pass  # one whose library the image leaves out
    kept = (stdlib, "/usr/share/zoneinfo", "/etc", "/dev", "/proc", "/run", "/tmp")
    for at, _, files in os.walk("/"):
        if at == built or not f"{at}/".startswith(tuple(f"{k}/" for k in kept)):
            for name in files:
                os.unlink(os.path.join(at, name))


def serve():
    if sys.argv[1:] == ["--in-a-cell"]:
        settle_in()
    two = run_python("1 + 1")
    if two != "2\n":
        raise RuntimeError(f"snippets do not run: {two}")
    print("warm", file=sys.__stdout__, flush=True)
    last = 0
    while True:
        last = channel_after(last)
        try:
            with open(f"{RHIZO}/chan/tools-{last}", "r+b", buffering=0) as channel:
                while message := channel.read(MESSAGE):
                    channel.write(answer(message))
        except OSError:
            pass  # the agent's end is gone, or this is a copy: the next channel


if __name__ == "__main__":
    serve()
