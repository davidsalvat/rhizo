"""A builder cell's install (design D5 of `add-cell-modules`): what
`pip install --require-hashes --only-binary :all: --no-deps -r lock.txt`
does for wheels, from the package proxy alone; and the same install from
wheels the host writes, which makes a module's memory when it is loaded
(change `warm-up-at-load`).

    python3 /app/rhizo_build.py http://HOST:PORT/TOKEN/simple/ [MODULE...]
    python3 /app/rhizo_build.py load [MODULE...]

It reads the lockfile `/build/lock.txt` (`name==version
--hash=sha256:<hex>...`, `\\` continuing a line, `#` a comment), reads
each pinned project's simple page (PEP 691 JSON) from the index, takes the
first wheel the page lists whose SHA-256 the lockfile pins, downloads it,
checks its SHA-256 again, and unpacks it into `site-packages`. A project
with no pinned wheel (a source distribution pinned alone names itself as
such: builders install wheels only), a hash that differs, or an entry that
leaves the tree fails the build: it prints `FAIL <why>` and exits 1,
installing nothing more.

Every installed `.py` file is then compiled to its `__pycache__` in
`unchecked-hash` mode, so a `.pyc` depends on its source alone (and on
`PYTHONHASHSEED`, which the host fixes). Then it prints `tree <digest>`:
the BLAKE2b-256 of the installed tree, over its files sorted by path, each
as its path, a NUL, its mode in octal, a NUL, its length (8 bytes, little
endian) and its contents; then `ready`. The host computes that digest again
from the saved files and trusts none printed. It waits until the index
refuses its token or is out of reach (the host ends the build), imports each `MODULE` (the warm-up)
and serves `repl:python` as a module does (`rhizo_module.py`), printing
`warm` where the host freezes it.

With `load` there is no index. It prints `python <version>` and waits for the
wheels: that of the lockfile's `N`th project, by normalized name, in the files
`/build/wheels/N-0`, `N-1` and on, then an empty `/build/wheels/all`. It checks
them against the lockfile, installs and compiles them as above, prints `tree
<digest>` and waits for `/build/wheels/import`: until then nothing of a wheel
runs, so the digest is that of this script and interpreter. It refuses to start
with files in `site-packages`: the interpreter ran their `.pth` files and
`sitecustomize` before this script. Between its start and the digest it prints
nothing a wheel chose, except in the one line of an error that ends it, escaped:
the host acts on the lines it reads. Then it imports
each `MODULE` and serves, as above. Run with no argument (as `pack_stdlib.py`
runs it to find the modules it imports), it does nothing.

The cell has no `zipfile` nor `pip`: a wheel is read here, its stored and
deflated entries only. Sockets only, no `urllib`: the index is plain HTTP
inside the host, and every byte is checked against a pinned hash.
"""

import _imp
import hashlib
import importlib._bootstrap_external as external
import json
import os
import socket
import struct
import sys
import time
import warnings
import zlib

LOCK = "/build/lock.txt"
WHEELS = "/build/wheels"
SITE = os.path.join(os.path.dirname(os.__file__), "site-packages")


def fail(why):
    """Ends the script with one line, whatever `why` holds. `ascii` escapes it:
    a codec would be a module this cell lacks. And it ends here, though
    printing fails: Python would print the error with its text as it is."""
    try:
        print("FAIL", ascii(why)[1:-1], flush=True)
    finally:
        os._exit(1)


def normalize(name):
    out = ""
    for c in name.lower():
        if c in "-_.":
            if not out.endswith("-"):
                out += "-"
        else:
            out += c
    return out


def read_lock(text):
    pins = {}
    for line in text.replace("\\\n", " ").splitlines():
        line = line.split(" #")[0].strip()
        if not line or line.startswith("#"):
            continue
        words = line.split()
        name, _, version = words[0].partition("==")
        hashes = {w[len("--hash=sha256:") :] for w in words[1:] if w.startswith("--hash=sha256:")}
        if not name or not version or not hashes or len(hashes) != len(words) - 1:
            fail(f"lockfile: `{words[0]}` is not pinned with sha256 hashes")
        pins[normalize(name)] = hashes
    return pins


def status(host, port, path, accept):
    """The status and body of `path`."""
    with socket.create_connection((host, port), timeout=60) as s:
        # The proxy sends nothing of a file before it has all of it, however
        # long that takes: the host ends a build that takes too long.
        s.settimeout(None)
        s.sendall(
            f"GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: {accept}\r\n"
            "Connection: close\r\n\r\n".encode()
        )
        data = b""
        while chunk := s.recv(65536):
            data += chunk
    head, _, body = data.partition(b"\r\n\r\n")
    return head, body


def get(host, port, path, accept):
    """The body of `path`, which must answer 200."""
    head, body = status(host, port, path, accept)
    if head.split(b" ", 2)[1:2] != [b"200"]:
        fail(f"{path}: {head.splitlines()[0].decode(errors='replace')}")
    return body


def entries(wheel):
    """The files of a wheel: name and contents."""
    end = wheel.rfind(b"PK\x05\x06")
    if end < 0:
        fail("not a wheel")
    count, size, offset = struct.unpack_from("<HII", wheel, end + 10)
    at = offset
    for _ in range(count):
        if wheel[at : at + 4] != b"PK\x01\x02":
            fail("a damaged wheel")
        method, = struct.unpack_from("<H", wheel, at + 10)
        packed, plain, name_len, extra, comment = struct.unpack_from("<IIHHH", wheel, at + 20)
        local, = struct.unpack_from("<I", wheel, at + 42)
        name = wheel[at + 46 : at + 46 + name_len].decode()
        if not name.isprintable():
            fail(f"{name}: a file name that cannot be printed")
        at += 46 + name_len + extra + comment
        n, e = struct.unpack_from("<HH", wheel, local + 26)
        start = local + 30 + n + e
        raw = wheel[start : start + packed]
        if method == 0:
            data = raw
        elif method == 8:
            data = zlib.decompress(raw, -15)
        else:
            fail(f"{name}: compression {method}")
        if len(data) != plain:
            fail(f"{name}: damaged")
        yield name, data


def install(wheel):
    for name, data in entries(wheel):
        parts = name.split("/")
        if name.startswith("/") or ".." in parts or "\\" in name:
            fail(f"{name}: outside the tree")
        if name.endswith("/"):
            continue
        path = os.path.join(SITE, *parts)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)


def compile_tree(root):
    """Each `.py` file's `.pyc`, in `unchecked-hash` mode."""
    sources = []
    for top, _, names in os.walk(root):
        sources += [os.path.join(top, n) for n in names if n.endswith(".py")]
    for path in sorted(sources):
        with open(path, "rb") as f:
            source = f.read()
        try:
            # Its warnings would print the file's name and its text.
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                code = compile(source, path, "exec", dont_inherit=True)
        except SyntaxError as e:
            fail(f"{os.path.relpath(path, root)}: {e}")
        key = _imp.source_hash(external._RAW_MAGIC_NUMBER, source)
        pyc = external.cache_from_source(path)
        os.makedirs(os.path.dirname(pyc), exist_ok=True)
        with open(pyc, "wb") as f:
            f.write(external._code_to_hash_pyc(code, key, False))


def tree_digest(root):
    files = []
    for top, _, names in os.walk(root):
        for n in names:
            path = os.path.join(top, n)
            files.append((os.path.relpath(path, root).encode(), path))
    h = hashlib.blake2b(digest_size=32)
    for rel, path in sorted(files):
        with open(path, "rb") as f:
            data = f.read()
        mode = os.stat(path).st_mode & 0o7777
        h.update(rel + b"\0" + oct(mode).encode() + b"\0" + struct.pack("<Q", len(data)) + data)
    return h.hexdigest()


def wait_ended(host, port, base):
    """Waits until the host ended the build: no token is alive in what it
    freezes (design D5). The host suspends this cell meanwhile; resumed, it
    is no builder and cannot reach the index (`EACCES`). A connection cut on
    the way is tried again."""
    while True:
        try:
            if status(host, port, base, "*/*")[0].split(b" ", 2)[1:2] == [b"403"]:
                return
        except PermissionError:
            return
        except OSError:
            pass
        time.sleep(0.01)


def written(n):
    """The wheel the host wrote for project `n`, each part removed once read:
    the cell's files and its memory come from one budget."""
    wheel, part = bytearray(), 0
    while os.path.exists(path := f"{WHEELS}/{n}-{part}"):
        with open(path, "rb") as f:
            wheel += f.read()
        os.remove(path)
        part += 1
    return wheel


def wait_for(name):
    """Waits until the host wrote the empty file `name`, and removes it."""
    path = f"{WHEELS}/{name}"
    while not os.path.exists(path):
        time.sleep(0.002)
    os.remove(path)


def serve(modules):
    sys.excepthook = sys.__excepthook__
    sys.dont_write_bytecode = True
    # `site` adds `site-packages` only when it exists at the start; the
    # frozen memory keeps the path for every copy. Last, so that no module
    # installed there stands in for one of the interpreter's.
    if SITE not in sys.path:
        sys.path.append(SITE)
    import rhizo_module

    rhizo_module.serve("repl:python", modules)


def load(modules):
    if os.path.isdir(SITE) and os.listdir(SITE):
        fail("site-packages holds files already, which may have run")
    # What this process still imports for itself comes from no wheel.
    sys.path[:] = [p for p in sys.path if p != SITE]
    with open(LOCK) as f:
        pins = read_lock(f.read())
    os.makedirs(SITE, exist_ok=True)
    os.makedirs(WHEELS, exist_ok=True)
    print("python", sys.version.split()[0], flush=True)
    wait_for("all")
    for n, (name, hashes) in enumerate(sorted(pins.items())):
        wheel = written(n)
        got = hashlib.sha256(wheel).hexdigest()
        if got not in hashes:
            fail(f"{name}: hash mismatch: the wheel written is {got}")
        install(wheel)
    compile_tree(SITE)
    print("tree", tree_digest(SITE), flush=True)
    wait_for("import")
    serve(modules)


def build(index, modules):
    rest = index.split("://", 1)[1]
    hostport, _, base = rest.partition("/")
    host, _, port = hostport.partition(":")
    port = int(port or 80)
    base = "/" + base
    with open(LOCK) as f:
        pins = read_lock(f.read())
    os.makedirs(SITE, exist_ok=True)
    for name, hashes in sorted(pins.items()):
        page = json.loads(get(host, port, f"{base}{name}/", "application/vnd.pypi.simple.v1+json"))
        pinned = [f for f in page.get("files", []) if f.get("hashes", {}).get("sha256") in hashes]
        wheels = [f for f in pinned if f.get("filename", "").endswith(".whl")]
        if pinned and not wheels:
            fail(f"{name}: a source distribution ({pinned[0].get('filename')}); builders install wheels only")
        if not wheels:
            fail(f"{name}: no pinned wheel")
        url = wheels[0]["url"].split("#")[0]
        wheel = get(host, port, url, "*/*")
        got = hashlib.sha256(wheel).hexdigest()
        if got not in hashes or got != wheels[0]["hashes"]["sha256"]:
            fail(f"{name}: hash mismatch: {wheels[0]['filename']} is {got}")
        install(wheel)
        print("installed", wheels[0]["filename"], flush=True)
    compile_tree(SITE)
    print("tree", tree_digest(SITE), flush=True)
    print("ready", flush=True)
    wait_ended(host, port, base)
    serve(modules)


# An error nobody caught may carry a wheel's text too.
sys.excepthook = lambda kind, e, _: fail(f"{kind.__name__}: {e}")
if sys.argv[1:2] == ["load"]:
    load(sys.argv[2:])
elif len(sys.argv) > 1:
    build(sys.argv[1], sys.argv[2:])
