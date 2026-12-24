# MEASURE (not to be merged): module build, load and add through `rhizo`,
# the same steps with the binaries of two trees, in turns.
import hashlib, json, os, re, shutil, subprocess, sys, time, urllib.request, zipfile

vmm, bind, before, after, work = sys.argv[1:6]
TREES = {"before": before, "after": after}
AGENT = """import os, struct, sys, time
import rhizo_module
B = rhizo_module._bytes


def add(module, label):
    # As rhizo_module.add, which asks for no CPU time.
    p = B(module.encode()) + B(b"") + B(label.encode()) + struct.pack("<QQII", 24 << 20, 60 * 10**9, 4, 0)
    k = os.open("/run/rhizo/kernel", os.O_RDWR)
    os.write(k, rhizo_module._frame(rhizo_module.ADD, 1, p))
    reply = os.read(k, 65536)
    os.close(k)
    if reply[3] != rhizo_module.DONE:
        raise OSError(repr(reply))
    return rhizo_module.Module(label, 0)


for i in range(int(sys.argv[2])):
    t0 = time.monotonic_ns()
    m = add(sys.argv[1], "m%d" % i)
    m.eval("None")
    print("add", time.monotonic_ns() - t0, flush=True)
"""
WHEELS = {
    "x86_64": ("da/24/3bd070f3269dc609d8f26b2643f62ef91bb415841c0b294805aaf7fe06da",
               "numpy-2.5.4-cp313-cp313-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl",
               "6ffa07666f8da0eef81d149934a626d0d95fbd6838432a33e66245423a9062c0"),
    "aarch64": ("db/b6/135bb0953b61dc21c6cafa14b424ae666944e4899cf140e00c2b322a1a45",
                "numpy-2.5.4-cp313-cp313-manylinux_2_27_aarch64.manylinux_2_28_aarch64.whl",
                "1c2e71b04c6cad90026e544501bbe0ab9290fa8a4d845e7e8c0d124fb429c988"),
}
os.makedirs(work, exist_ok=True)
at = lambda *p: os.path.join(work, *p)


def wheels():
    small = at("rhizo_demo-1.0-py3-none-any.whl")
    with zipfile.ZipFile(small, "w") as z:
        for name, data in (("rhizo_demo/__init__.py", "ANSWER = 42\n"),
                           ("rhizo_demo-1.0.dist-info/METADATA", "Name: rhizo-demo\nVersion: 1.0\n")):
            z.writestr(zipfile.ZipInfo(name), data)
    part, name, sha = WHEELS[os.uname().machine]
    data = urllib.request.urlopen(f"https://files.pythonhosted.org/packages/{part}/{name}").read()
    assert hashlib.sha256(data).hexdigest() == sha
    with open(at(name), "wb") as f:
        f.write(data)
    return {"demo": ("rhizo-demo==1.0", small, "256", ["--import", "rhizo_demo"]),
            "numpy": ("numpy==2.5.4", at(name), "1024", [])}


def say(**k):
    print("MEASURE", json.dumps(k), flush=True)


def one(which, package, spec, lap):
    pin, wheel, memory, imports = spec
    state, tree = at(f"state-{which}"), TREES[which]
    shutil.rmtree(state, ignore_errors=True)
    env = dict(os.environ, XDG_CONFIG_HOME=at("config"), RHIZO_TRUST=at("trust"), RHIZO_CATALOGUE=at("catalogue"))

    def run(*words, limit=600, may_fail=False):
        t0 = time.monotonic()
        try:
            p = subprocess.run([f"{tree}/target/release/rhizo", "--state", state, *words], cwd=tree, env=env,
                               stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               text=True, errors="replace", timeout=limit)
            code, out = p.returncode, p.stdout
        except subprocess.TimeoutExpired as e:
            code, out = -1, (e.stdout or b"").decode(errors="replace") + " TIMEOUT"
        took = round((time.monotonic() - t0) * 1000, 1)
        if code and not may_fail:
            print(f"failed {which} {words}: {out[-1500:]}", flush=True)
            raise RuntimeError(words[0])
        return took, code, out

    run("up", "--vmm", vmm, "--memory", memory, "--index", f"{bind}:17071", limit=1500)
    try:
        cache = os.path.join(state, "proxy/cache/sha256")
        os.makedirs(cache, exist_ok=True)
        data = open(wheel, "rb").read()
        sha = hashlib.sha256(data).hexdigest()
        with open(os.path.join(cache, sha), "wb") as f:
            f.write(data)
        with open(os.path.join(cache, sha + ".name"), "w") as f:
            f.write(os.path.basename(wheel))
        lock, out = at(f"{package}.txt"), at(f"out-{which}")
        os.makedirs(out, exist_ok=True)
        with open(lock, "w") as f:
            f.write(f"{pin} --hash=sha256:{sha}\n")
        file = os.path.join(out, f"{package}-1.0.rzmod")
        for _ in range(1):
            if os.path.exists(file):
                os.remove(file)
            ms, _, _ = run("module", "build", lock, "--name", package, "--version", "1.0", *imports,
                           "--out", out, "--offline")
            say(which=which, package=package, lap=lap, step="build", ms=ms)
        say(which=which, package=package, lap=lap, step="file", bytes=os.path.getsize(file))
        n = 1
        for i in range(n):
            more = ["--deadline", "9m"] if which == "after" else []
            ms, _, _ = run("module", "load", file, "--unsigned", *more)
            say(which=which, package=package, lap=lap, step="load", ms=ms)
            if i + 1 < n:
                run("module", "unload", package)
        say(which=which, package=package, lap=lap, step="stats", text=run("stats")[2][:300])
        agent, policy = at("agent.py"), at("policy.toml")
        with open(agent, "w") as f:
            f.write(AGENT)
        with open(policy, "w") as f:
            f.write('[budget]\nchildren = 16\ncpu = "600s"\nmemory = "128M"\nsockets = 32\n\n[[allow]]\n'
                    f'module = "{package}"\nunsigned = true\n')
        for _ in range(5):
            _, _, text = run("run", "python", "--file", f"/app/agent.py={AGENT}", "--modules", policy, "--mem",
                             "160M", "--sockets", "64", "--cells", "20", "--", "/app/agent.py", package, "5")
            us = [int(x) // 1000 for x in re.findall(r"add (\d+)", text)]
            say(which=which, package=package, lap=lap, step="add", us=us)
            if len(us) < 5:
                print("error add:", (text[-900:] + run("audit", "tail")[2][-1500:] + run("ps")[2][-600:]).replace("\n", " | "), flush=True)
    finally:
        run("down", may_fail=True)


specs = wheels()
for which in TREES:  # builds the kernels and warms the caches
    try:
        one(which, "demo", specs["demo"], "warm")
    except Exception as e:
        print("error", which, e, flush=True)
for lap in range(4):
    for package in ("demo", "numpy") if vmm == "firecracker" else ("demo",):
        for which in ("before", "after") if lap % 2 == 0 else ("after", "before"):
            try:
                one(which, package, specs[package], lap)
            except Exception as e:
                print("error", which, package, lap, e, flush=True)
