"""Two ways to start an image: its files private to each start, or published.
Two VMs of each, in turn; 30 starts of each program in a VM."""
import statistics as st, subprocess, sys, tempfile, time
FILE = sys.argv[1]
PY = "/usr/local/bin/python3.13"
def note(title, text): print(f"::notice title={title}::{text}", flush=True)
def vm(way):
    state = tempfile.mkdtemp()
    r = ["target/release/rhizo", "--state", state]
    def run(*a):
        o = subprocess.run(r + list(a), stdin=subprocess.DEVNULL, capture_output=True, text=True)
        if o.returncode: raise SystemExit(f"{a}: {o.stdout} {o.stderr}")
        return o.stdout + o.stderr
    up = run("up", "--memory", "768"); print(up)
    run("run", "--yes", "--image", FILE)
    if way == "published": print(run("publish", "1"))
    out = {}
    for name, code in (("print", "print(1)"), ("json ssl", "import json, ssl; print(1)")):
        first, whole, own = [], [], []
        for i in range(32):
            t = time.monotonic()
            p = subprocess.Popen(r + ["run", f"image:1:{PY}", "--", "-c", code], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            got = b""
            while b"\n1\n" not in b"\n" + got:
                b = p.stdout.read1(4096)
                if not b: break
                got += b
            f = time.monotonic() - t
            rest, err = p.communicate(); w = time.monotonic() - t
            text = (got + rest + err).decode()
            if p.returncode or "\n1\n" not in "\n" + (got + rest).decode(): raise SystemExit(text)
            if i >= 2: first.append(f * 1000); whole.append(w * 1000)
        out[name] = first, whole
        q = st.quantiles(first, n=10)
        note(f"{way} {name}", "first output ms: median %.2f, p10 %.2f, p90 %.2f; whole run: median %.2f, min %.2f; n %d" % (st.median(first), q[0], q[8], st.median(whole), min(whole), len(first)))
    log = [l.split("start at")[1] for l in run("audit", "tail").splitlines() if "start at" in l]
    note(f"{way} in the kernel", "last starts: " + "; ".join(log[-3:]))
    run("down"); return out
all_ = {"private": {}, "published": {}}
for way in ("private", "published", "published", "private"):
    for name, (f, w) in vm(way).items():
        for kind, v in (("first output", f), ("whole run", w)): all_[way].setdefault((name, kind), []).extend(v)
for k in all_["private"]:
    a, b = st.median(all_["private"][k]), st.median(all_["published"][k])
    note("both " + " ".join(k), f"private {a:.2f} ms, published {b:.2f} ms: {100 * (a / b - 1):+.1f} %, {a - b:+.2f} ms, n {len(all_['private'][k])}")
