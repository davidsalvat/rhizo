"""A builder cell's install (design D5 of `add-cell-modules`): what
`pip install --require-hashes --only-binary :all: --no-deps -r lock.txt`
does for wheels, from the package proxy alone.

    python3 /app/rhizo_build.py http://HOST:PORT/TOKEN/simple/

It reads the lockfile `/build/lock.txt` (`name==version
--hash=sha256:<hex>...`, `\\` continuing a line, `#` a comment), reads
each pinned project's simple page (PEP 691 JSON) from the index, takes the
first wheel the page lists whose SHA-256 the lockfile pins, downloads it,
checks its SHA-256 again, and unpacks it into `site-packages`. A project
with no pinned wheel, a hash that differs, or an entry that leaves the
tree fails the build: it prints `FAIL <why>` and exits 1, installing
nothing more.

Then it prints `tree <digest>`: the BLAKE2b-256 of the installed tree,
over its files sorted by path, each as its path, a NUL, its mode in
octal, a NUL, its length (8 bytes, little endian) and its contents. Then
`ready`, and it waits there for the host to freeze it. Run with no
argument (as `pack_stdlib.py` runs it to find the modules it imports), it
does nothing.

The cell has no `zipfile` nor `pip`: a wheel is read here, its stored and
deflated entries only. Sockets only, no `urllib`: the index is plain HTTP
inside the host, and every byte is checked against a pinned hash.
"""

import hashlib
import json
import os
import socket
import struct
import sys
import time
import zlib

LOCK = "/build/lock.txt"
SITE = os.path.join(os.path.dirname(os.__file__), "site-packages")


def fail(why):
    print("FAIL", why, flush=True)
    sys.exit(1)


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


def get(host, port, path, accept):
    """The body of `path`, which must answer 200."""
    with socket.create_connection((host, port), timeout=60) as s:
        s.sendall(
            f"GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: {accept}\r\n"
            "Connection: close\r\n\r\n".encode()
        )
        data = b""
        while chunk := s.recv(65536):
            data += chunk
    head, _, body = data.partition(b"\r\n\r\n")
    status = head.split(b" ", 2)[1:2]
    if status != [b"200"]:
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


def build(index):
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
        wheels = [
            f
            for f in page.get("files", [])
            if f.get("filename", "").endswith(".whl") and f.get("hashes", {}).get("sha256") in hashes
        ]
        if not wheels:
            fail(f"{name}: no pinned wheel")
        url = wheels[0]["url"].split("#")[0]
        wheel = get(host, port, url, "*/*")
        got = hashlib.sha256(wheel).hexdigest()
        if got not in hashes or got != wheels[0]["hashes"]["sha256"]:
            fail(f"{name}: hash mismatch: {wheels[0]['filename']} is {got}")
        install(wheel)
        print("installed", wheels[0]["filename"], flush=True)
    print("tree", tree_digest(SITE), flush=True)
    print("ready", flush=True)
    while True:
        time.sleep(3600)


if len(sys.argv) > 1:
    build(sys.argv[1])
