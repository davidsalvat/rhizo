"""Alternates kernels of several commits on one machine; one JSON line per boot."""
import glob, json, os, random, socket, subprocess, sys, threading, time

out = open("samples.jsonl", "a", buffering=1)
minutes = float(os.environ.get("MINUTES", "40"))
kinds = os.environ.get("KINDS", "server agent numpy").split()
names = {}
for path in sorted(glob.glob("kernels/*/*")):
    names[(os.path.basename(path), os.path.basename(os.path.dirname(path)))] = path

srv = socket.create_server(("127.0.0.1", 0))
def echo():
    while True:
        c, _ = srv.accept()
        def serve(c=c):
            try:
                while d := c.recv(65536):
                    c.sendall(d)
            except OSError:
                pass
        threading.Thread(target=serve, daemon=True).start()
threading.Thread(target=echo, daemon=True).start()

BASE = ["qemu-system-x86_64", "-machine", "mem-merge=off", "-cpu", "max", "-nodefaults",
        "-no-user-config", "-smp", "1", "-display", "none", "-no-reboot", "-accel", "kvm",
        "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04", "-debugcon", "stdio", "-serial", "none"]

def boot(kind, kernel):
    args = "console=e9 exit=debug-exit leave-free"
    machine = "microvm,rtc=off,pit=off,pic=off,isa-serial=on"
    if kind == "server":
        cmd = ["-M", machine, "-m", "1024M"]
        args += " bench=server cells=10000 secs=3"
        last = "rhizo-oom "
    elif kind == "agent":
        cmd = ["-M", machine + ",acpi=off", "-m", "256M", "-netdev", "user,id=n0",
               "-device", "virtio-net-device,netdev=n0", "-global", "virtio-mmio.force-legacy=false",
               "-device", "virtio-balloon-device,free-page-reporting=on"]
        args += f" ip=dhcp echo=10.0.2.2:{srv.getsockname()[1]}"
        last = "rhizo-agent "
    else:
        cmd = ["-M", machine, "-m", "1024M"]
        last = "rhizo-numpy "
    p = subprocess.Popen(BASE + cmd + ["-kernel", kernel, "-append", args],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    timer = threading.Timer(120, p.kill)
    timer.start()
    lines = []
    for raw in p.stdout:
        lines.append(raw.decode("utf-8", "replace").strip())
        if lines[-1].startswith(last):
            break
    p.kill(); p.wait(); timer.cancel()
    found = {}
    for l in lines:
        if not l.startswith("rhizo-"):
            continue
        word, *rest = l.split()
        for kv in rest:
            k, _, v = kv.partition("=")
            if v.isdigit():
                found[f"{word[6:]}.{k}"] = int(v)
    if not lines or not lines[-1].startswith(last):
        print("NO RESULT", kind, kernel, "\n".join(lines[-15:]), flush=True)
    return found

end = time.time() + minutes * 60
r = 0
while time.time() < end:
    for kind in kinds:
        feature = "numpy" if kind == "numpy" else "cell"
        todo = [(c, p) for (f, c), p in names.items() if f == feature]
        random.shuffle(todo)
        for commit, path in todo:
            if time.time() > end + 120:
                break
            t = time.time()
            v = boot(kind, path)
            out.write(json.dumps({"round": r, "kind": kind, "commit": commit, "s": round(time.time() - t, 1), "v": v}) + "\n")
    r += 1
    print("round", r, flush=True)
