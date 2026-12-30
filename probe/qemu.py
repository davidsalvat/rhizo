#!/usr/bin/env python3
"""Runs QEMU; after each LENGTHS line, what the runner's CPUs lost since the
last: steal (/proc/stat) and the time QEMU's threads waited for a CPU."""
import glob, os, subprocess, sys

def steal():
    return int(open("/proc/stat").readline().split()[8]) * 1000 // os.sysconf("SC_CLK_TCK")

def waited(pid):
    n = 0
    for t in glob.glob(f"/proc/{pid}/task/*/schedstat"):
        try: n += int(open(t).read().split()[1])
        except OSError: pass
    return n // 1_000_000

p = subprocess.Popen([*os.environ.get("BEFORE", "").split(), "qemu-system-x86_64", *sys.argv[1:]], stdout=subprocess.PIPE)
last = [steal(), 0]
with open(os.environ["LENGTHS_OUT"], "a") as out:
    for line in p.stdout:
        sys.stdout.buffer.write(line); sys.stdout.buffer.flush()
        if line.startswith(b"LENGTHS"):
            now = [steal(), waited(p.pid)]
            out.write(f"{line.decode().strip()} steal_ms {now[0]-last[0]} waited_ms {now[1]-last[1]}\n"); out.flush()
            last = now
sys.exit(p.wait())
