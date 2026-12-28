import ctypes
LIBC = ctypes.CDLL(None, use_errno=True)
"""Alternates kernels of several commits on one machine; one JSON line per boot."""
import glob, json, os, random, socket, subprocess, sys, threading, time

out = open("samples.jsonl", "a", buffering=1)
minutes = float(os.environ.get("MINUTES", "40"))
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

def model():
    m = socket.create_server(("127.0.0.1", 0))
    def answer(body, served):
        h = 0xcbf29ce484222325
        for b in body:
            h = ((h ^ b) * 0x100000001b3) & 0xffffffffffffffff
        n, seed, i = 500 + h % 500, (h >> 20) % 1000, h & 0xffffffff
        args = json.dumps(json.dumps({"n": n, "seed": seed}))
        return ('{"object": "chat.completion", "model": "rhizo-fake", "choices": [{"index": 0, '
                '"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null, '
                '"tool_calls": [{"id": "call_%08x", "type": "function", "function": {"name": "compute", '
                '"arguments": %s}}]}}], "x_requests_on_connection": %d}' % (i, args, served)).encode()
    def serve(c):
        c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        data, served = b"", 0
        try:
            while True:
                while b"\r\n\r\n" not in data:
                    d = c.recv(65536)
                    if not d:
                        return
                    data += d
                head, data = data.split(b"\r\n\r\n", 1)
                low = head.decode("latin1").lower()
                size = next((int(l.split(":")[1]) for l in low.split("\r\n") if l.startswith("content-length:")), 0)
                close = "connection: close" in low
                while len(data) < size:
                    d = c.recv(65536)
                    if not d:
                        return
                    data += d
                body, data = data[:size], data[size:]
                served += 1
                a = answer(body, served)
                c.sendall(("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: %s\r\n\r\n"
                           % (len(a), "close" if close else "keep-alive")).encode() + a)
                if close:
                    return
        except OSError:
            pass
        finally:
            c.close()
    def accept():
        while True:
            threading.Thread(target=serve, args=(m.accept()[0],), daemon=True).start()
    threading.Thread(target=accept, daemon=True).start()
    return m.getsockname()[1]
LLM = model()

THP = "/sys/kernel/mm/transparent_hugepage/enabled"
def thp(mode):
    subprocess.run(["sudo", "tee", THP], input=mode.encode(), stdout=subprocess.DEVNULL, check=True)
HOST_THP = open(THP).read().split("[")[1].split("]")[0]
print("host huge pages:", HOST_THP, flush=True)

BASE = ["qemu-system-x86_64", "-machine", "mem-merge=off", "-cpu", "max", "-nodefaults",
        "-no-user-config", "-smp", "1", "-display", "none", "-no-reboot", "-accel", "kvm",
        "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04", "-debugcon", "stdio", "-serial", "none"]

def boot(kind, kernel, vmm="qemu"):
    disk, bare, kind = kind == "disk", kind == "bare", "agent" if kind in ("disk", "bare") else kind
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
        args += f" ip=dhcp echo=10.0.2.2:{srv.getsockname()[1]} llm=10.0.2.2:{LLM}"
        last = "rhizo-agent "
        if bare:
            i = cmd.index("virtio-balloon-device,free-page-reporting=on")
            del cmd[i - 1:i + 1]
    else:
        cmd = ["-M", machine, "-m", "1024M"]
        last = "rhizo-numpy "
    if disk:
        with open("disk.img", "wb") as f:
            f.truncate(16 << 30)
        cmd += ["-drive", "file=disk.img,if=none,id=d0,format=raw,cache=writeback", "-device", "virtio-blk-device,drive=d0"]
        last = "rhizo-volume-speed "
    cmd = BASE + cmd + ["-kernel", kernel, "-append", args]
    if vmm == "fc" and kind == "agent":
        json.dump({"boot-source": {"kernel_image_path": os.path.abspath(kernel), "boot_args": "console=serial exit=i8042 leave-free"},
                   "drives": [], "network-interfaces": [], "machine-config": {"vcpu_count": 1, "mem_size_mib": 256},
                   } | ({} if bare else {"balloon": {"amount_mib": 0, "deflate_on_oom": False, "free_page_reporting": True}}), open("fc.json", "w"))
        cmd = ["./fc", "--no-api", "--config-file", "fc.json", "--level", "Error"]
    elif vmm == "fc":
        args = "console=serial exit=i8042 leave-free bench=server cells=10000 secs=3"
        json.dump({"boot-source": {"kernel_image_path": os.path.abspath(kernel), "boot_args": args},
                   "drives": [], "network-interfaces": [],
                   "machine-config": {"vcpu_count": 1, "mem_size_mib": 1024}}, open("fc.json", "w"))
        cmd = ["./fc", "--no-api", "--config-file", "fc.json", "--level", "Error"]
    elif vmm in ("ch", "choff") and kind == "agent":
        cmd = ["./ch", "--cpus", "boot=1" + (",core_scheduling=off" if vmm == "choff" else ""), "--memory", "size=256M", "--console", "off", "--kernel", kernel,
               "--cmdline", "console=e9 exit=ch-acpi leave-free", "--serial", "off", "--debug-console", "tty"]
    elif vmm == "ch":
        args = "console=e9 exit=ch-acpi leave-free bench=server cells=10000 secs=3"
        cmd = ["./ch", "--cpus", "boot=1", "--memory", "size=1024M", "--console", "off",
               "--kernel", kernel, "--cmdline", args, "--serial", "off", "--debug-console", "tty"]
    pin = os.environ.get("PINNED") == "1"
    os.sched_setaffinity(0, {0, 1, 2} if pin else {0, 1, 2, 3})
    p = subprocess.Popen(cmd,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    timer = threading.Timer(120, p.kill)
    timer.start()
    lines, backing, before = [], {}, None
    vcpu = None
    for raw in p.stdout:
        lines.append(raw.decode("utf-8", "replace").strip())
        if vcpu is None:
            for t in os.listdir(f"/proc/{p.pid}/task"):
                if open(f"/proc/{p.pid}/task/{t}/comm").read().strip() == "vcpu0":
                    vcpu = int(t); os.sched_setaffinity(vcpu, {3} if pin else {0, 1, 2, 3})
                    c = ctypes.c_ulong(0)
                    rc = LIBC.prctl(62, 0, ctypes.c_ulong(vcpu), 0, ctypes.byref(c))
                    backing |= {"cookie": int(c.value != 0) if rc == 0 else -1}
        if vcpu:
            ran, waited, _ = map(int, open(f"/proc/{p.pid}/task/{vcpu}/schedstat").read().split())
            st = [int(x) for x in open("/proc/stat").readline().split()[1:]]
            w = "u" if "switch_untagged_ns=" in lines[-1] else "f" if "switch_fp_ns=" in lines[-1] else None
            if w and before:
                backing |= {f"{w}.ran_us": (ran - before[0]) // 1000, f"{w}.waited_us": (waited - before[1]) // 1000, f"{w}.steal": st[7] - before[2]}
            before = (ran, waited, st[7])
        if lines[-1].startswith(last):
            break
    p.kill(); p.wait(); timer.cancel()
    found = dict(backing)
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
# KIND=commit,commit... per word of PLAN; kind `small-numpy`: the host gives the VM no huge pages.
plan = [(w.split("=")[0], w.split("=")[1].split(",")) for w in os.environ["PLAN"].split()]
r = 0
while time.time() < end:
    todo = [(kind, c) for kind, cs in plan for c in cs]
    random.shuffle(todo)
    for name, commit in todo:
        if time.time() > end + 60:
            break
        os.environ["PINNED"] = str(r % 2) if os.environ.get("ALWAYS_FREE") != "1" else "0"
        small, kind = name.startswith("small-"), name.removeprefix("small-")
        if small:
            thp("never")
        t = time.time()
        kind, _, vmm = kind.partition("@")
        v = boot(kind, names["numpy" if kind == "numpy" else "cell", commit], vmm or "qemu")
        if small:
            thp(HOST_THP)
        out.write(json.dumps({"round": r, "kind": name, "commit": commit, "pin": r % 2, "s": round(time.time() - t, 1), "v": v}) + "\n")
    r += 1
    print("round", r, flush=True)
