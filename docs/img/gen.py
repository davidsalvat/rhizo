#!/usr/bin/env python3
"""Generate the README graphics (light and dark SVGs) in docs/img/ from one
benchmark run, so the charts agree with the README's generated tables:

    python3 docs/img/gen.py bench-results.json

`bench-results.json` is what `cargo xtask bench --output` writes (CI
publishes it as the `bench-results` artifact); regenerate the tables
from the same file with `cargo xtask bench --from bench-results.json
--readme`. Figures use the Firecracker column; ranges span every VMM.
"""
import json
import math
import sys

sys.dont_write_bytecode = True  # no __pycache__ next to the images
from svg import OUT, Svg, both  # noqa: E402
RESULTS = json.load(open(sys.argv[1]))


def median(name, guest="rhizo", vmm="firecracker", required=True):
    for m in RESULTS["metrics"]:
        if m["name"] == name and m["guest"] == guest and m["vmm"] == vmm:
            return m["median"]
    if required:
        raise SystemExit(f"{name}/{guest}/{vmm} is not in the results")
    return None


def spread(name):
    """(min, max) of a Rhizo metric over the VMMs."""
    v = [m["median"] for m in RESULTS["metrics"] if m["name"] == name and m["guest"] == "rhizo"]
    return min(v), max(v)


def us(v):
    """A time given in microseconds, as people write it."""
    if v >= 1000:
        return f"{v / 1000:.2f} ms"
    return f"{v:.0f} µs" if v >= 10 else f"{v:.2f} µs"


def times(fast, slow):
    """'≈ N× faster' (or slower, when `fast` is not), N to two significant
    figures; "about the same" within 10%."""
    if 1 / 1.1 < slow / fast < 1.1:
        return "about the same"
    if fast > slow:
        r = fast / slow
        r = round(r, 1 - int(math.floor(math.log10(r))))
        return f"≈ {r:,.0f}× slower" if r >= 10 else f"≈ {r:.1f}× slower"
    r = slow / fast
    r = round(r, 1 - int(math.floor(math.log10(r))))
    return f"≈ {r:,.0f}× faster" if r >= 10 else f"≈ {r:.1f}× faster"


def span(name):
    lo, hi = spread(name)
    return f"{lo:.1f}–{hi:.1f} µs" if f"{lo:.1f}" != f"{hi:.1f}" else f"{lo:.1f} µs"


RESUME = median("cell.resume_us")
FORK = median("cell.fork_us")
RUN = median("cell.run_us")
TEMPLATE = median("cell.spawn_from_template_us")
FC_RESTORE = median("snapshot.restore_ms", "linux") * 1000
RESUME_EAGER = median("cell.resume_eager_us")
RESUME_TOUCH = median("cell.resume_touch_us")
FORK_TOUCH = median("cell.fork_touch_us")


def process(name):
    """A Linux process baseline: inside the same Firecracker VM as the cells
    when measured there, else on the host. Returns (value, where)."""
    v = median(name, "linux-process", "firecracker", required=False)
    if v is not None:
        return v, "same VM"
    v = median(name, "linux-process", "host", required=False)
    return v, "host"


LINUX_CALL, CALL_AT = process("process.fork_call_us")
LINUX_TOUCH, TOUCH_AT = process("process.fork_touch_us")
LINUX_SPAWN, SPAWN_AT = process("process.spawn_us")
CRIU = median("snapshot.restore_ms", "criu", "host", required=False)
CRIU = CRIU and CRIU * 1000
GV_RUN = median("sandbox.run_ms", "gvisor", "runsc", required=False)
GV_RESTORE = median("snapshot.restore_ms", "gvisor", "runsc", required=False)
GV_RUN = GV_RUN and GV_RUN * 1000
GV_RESTORE = GV_RESTORE and GV_RESTORE * 1000
CPY_COLD = median("workload.cpython_cold_us", required=False)
CPY_WARM = median("workload.cpython_warm_us", required=False)
LX_CPY_COLD = median("workload.cpython_cold_us", "linux-process", required=False)
LX_CPY_WARM = median("workload.cpython_warm_us", "linux-process", required=False)
NP_COLD = median("workload.numpy_cold_us", required=False)
NP_WARM = median("workload.numpy_warm_us", required=False)
LX_NP_COLD = median("workload.numpy_cold_us", "linux-process", required=False)
LX_NP_WARM = median("workload.numpy_warm_us", "linux-process", required=False)
NODE_COLD = median("workload.node_cold_us", required=False)
NODE_WARM = median("workload.node_warm_us", required=False)
LX_NODE_COLD = median("workload.node_cold_us", "linux-process", required=False)
PY_COLD = median("workload.python_cold_us")
PY_WARM = median("workload.python_warm_us")
IDLE_KB = median("cell.idle_bytes", vmm=None) / 1000
# ---------------------------------------------------------------- chart
def chart(t):
    def linux(label, value, at):
        return [(f"Linux {label}" + ("" if at == "same VM" else " (host)"), value, us(value),
                 False)] if value else []

    def ratio(fast, slow):
        return times(fast, slow) if slow else ""

    # Tier 1: the same operation, done by a cell and by a Linux process in the
    # same kind of VM (design D3 of `add-fair-comparisons`).
    fair = [
        ("Fork, holding 50 MiB (the fork call)", ratio(FORK, LINUX_CALL),
         [("Rhizo cell", FORK, us(FORK), True)] + linux("fork()", LINUX_CALL, CALL_AT)),
        ("Fork, then the child writes all 50 MiB", ratio(FORK_TOUCH, LINUX_TOUCH),
         [("Rhizo cell", FORK_TOUCH, us(FORK_TOUCH), True)]
         + linux("fork + write", LINUX_TOUCH, TOUCH_AT)),
        ("Run hello, from start to exit", ratio(RUN, LINUX_SPAWN),
         [("Rhizo cell", RUN, us(RUN), True)] + linux("posix_spawn", LINUX_SPAWN, SPAWN_AT)),
        ("Resume a suspended 8 MiB program", ratio(RESUME_EAGER, CRIU),
         [("Cell, lazy", RESUME, us(RESUME), True),
          ("Cell, eager", RESUME_EAGER, us(RESUME_EAGER), True),
          ("Cell, lazy + read all", RESUME_TOUCH, us(RESUME_TOUCH), True)]
         + ([("CRIU restore (host)", CRIU, us(CRIU), False)] if CRIU else [])),
    ] + ([
        ("CPython agent request, cold start", ratio(CPY_COLD, LX_CPY_COLD),
         [("Rhizo cell", CPY_COLD, us(CPY_COLD), True)]
         + linux("process", LX_CPY_COLD, "same VM")),
        ("CPython agent request, from a warm template", ratio(CPY_WARM, LX_CPY_WARM),
         [("Rhizo cell", CPY_WARM, us(CPY_WARM), True)]
         + linux("fork of warm", LX_CPY_WARM, "same VM")),
    ] if CPY_COLD and CPY_WARM else []) + ([
        ("numpy from PyPI wheels, cold start", ratio(NP_COLD, LX_NP_COLD),
         [("Rhizo cell", NP_COLD, us(NP_COLD), True)]
         + linux("process", LX_NP_COLD, "same VM")),
        ("numpy from PyPI wheels, from a warm template", ratio(NP_WARM, LX_NP_WARM),
         [("Rhizo cell", NP_WARM, us(NP_WARM), True)]
         + linux("fork of warm", LX_NP_WARM, "same VM")),
    ] if NP_COLD and NP_WARM else []) + ([
        # Node.js cannot fork itself: a Linux process can only start cold.
        ("Node.js agent request (Linux cannot fork Node.js)", ratio(NODE_WARM, LX_NODE_COLD),
         [("Cell, warm template", NODE_WARM, us(NODE_WARM), True),
          ("Cell, cold", NODE_COLD, us(NODE_COLD), False)]
         + linux("process, cold", LX_NODE_COLD, "same VM")),
    ] if NODE_COLD and NODE_WARM else []) + [
        ("Answer a Python request (MicroPython)", ratio(PY_WARM, PY_COLD),
         [("Warm template", PY_WARM, us(PY_WARM), True),
          ("Cold interpreter", PY_COLD, us(PY_COLD), False)]),
    ]
    # Tier 2: whole VMs and sandboxes. Not the same scope as a cell: shown
    # for scale, without a speed-up.
    whole = [
        ("Resume a whole environment", "",
         [("Cell, eager", RESUME_EAGER, us(RESUME_EAGER), True),
          ("Firecracker VM", FC_RESTORE, us(FC_RESTORE), False)]
         + ([("gVisor sandbox", GV_RESTORE, us(GV_RESTORE), False)] if GV_RESTORE else [])),
    ] + ([("Run hello in a new environment", "",
           [("Rhizo cell", RUN, us(RUN), True),
            ("gVisor sandbox", GV_RUN, us(GV_RUN), False)])] if GV_RUN else [])
    tiers = [("Same operation, same kind of VM: a cell against a Linux process", fair),
             ("Whole VMs and sandboxes: a larger scope, shown for scale", whole)]
    x0, x1 = 200, 676

    def X(v, longest):
        """Linear within a comparison: the longest bar spans the whole width,
        so bar lengths keep the ratios the labels state."""
        return x0 + max(3.0, v / longest * (x1 - x0))

    def gheight(g):
        return 30 + 32 * len(g[2]) + 18

    top = 104
    tier_h = 44
    bottom = top + sum(tier_h + sum(gheight(g) for g in gs) for _, gs in tiers)
    h = bottom + 78
    s = Svg(t, h, "Measured on the same machine",
            "Bar chart, lower is better, bars to scale within each comparison. "
            + " ".join(f"{name}. " + " ".join(
                f"{g[0]}: " + ", ".join(f"{n} {lab}" for n, _, lab, _ in g[2]) + "."
                for g in gs) for name, gs in tiers))
    s.text(24, 40, "Measured on the same machine", 20, weight=700)
    s.text(24, 64, "Time per operation; bars to scale within each comparison; "
           "lower is better", 14, fill=t["muted"])
    s.rect(24, 78, 14, 14, t["bar"], t["bar"], rx=3, sw=0)
    s.text(44, 90, "Rhizo", 14)
    s.rect(110, 78, 14, 14, t["other"], t["other"], rx=3, sw=0)
    s.text(130, 90, "Existing mechanism, or a cold start", 14)
    y = top
    for tier, gs in tiers:
        s.line(24, y + 14, 776, y + 14, color=t["boxline"], arrow=False, sw=1)
        s.text(24, y + 34, tier, 15, fill=t["accent"], weight=700)
        y += tier_h
        for title, rt, bars in gs:
            s.text(24, y + 22, title, 15, weight=700)
            if rt:
                color = (t["warn"] if "slower" in rt else
                         t["muted"] if rt == "about the same" else t["accent"])
                s.text(776, y + 22, rt, 15, fill=color, weight=700, anchor="end")
            by = y + 34
            longest = max(v for _, v, _, _ in bars)
            for name, v, lab, rh in bars:
                c = t["bar"] if rh else t["other"]
                s.text(x0 - 10, by + 17, name, 14, fill=t["text"] if rh else t["muted"],
                       anchor="end")
                s.rect(x0, by + 3, round(X(v, longest) - x0, 1), 20, c, c, rx=3, sw=0)
                s.add(f'<text x="{X(v, longest) + 8}" y="{by + 18}" font-size="14" fill="{t['text']}" '
                      f'font-weight="{700 if rh else 400}" stroke="{t['bg']}" '
                      f'stroke-width="5" stroke-linejoin="round" paint-order="stroke">'
                      f'{lab}</text>')
                by += 32
            y += gheight((title, rt, bars))
    cy = bottom + 20
    s.text(24, cy, "GitHub-hosted runners with KVM (shared machines, nested virtualization). "
           "Rhizo and", 14, fill=t["muted"])
    s.text(24, cy + 19, "the Linux processes run inside Firecracker; CRIU runs on the host. "
           "Eager resume restores", 14, fill=t["muted"])
    s.text(24, cy + 38, "every page first; lazy brings pages back on first touch.", 14,
           fill=t["muted"])
    return s


# ---------------------------------------------------------------- scorecard
def scorecard(t):
    s = Svg(t, 250, "Thesis targets and where they stand",
            f"Fork a 50 MB cell: target under 1 ms, measured {span('cell.fork_us')}, met. "
            f"Resume from memory: target under 100 µs, measured {span('cell.resume_us')} "
            f"with lazy restore, met ({us(RESUME_EAGER)} eager). "
            "Overhead per idle cell: target a few KB plus its "
            f"own pages, measured {IDLE_KB:.0f} KB with 1,000 idle cells live, met.")
    cards = [
        ("Fork a ~50 MB cell", "target < 1 ms", span("cell.fork_us"), "copy-on-write", True),
        ("Resume from memory", "target < 100 µs", span("cell.resume_us"),
         f"lazy; eager {us(RESUME_EAGER)}", True),
        ("Idle cell overhead", "target: a few KB", f"{IDLE_KB:.0f} KB",
         "1,000 idle cells live", True),
    ]
    cw, gap, x = 240, 16, 24
    for title, target, value, note, met in cards:
        s.rect(x, 24, cw, 202, t["cell"] if met else t["box"],
               t["cellline"] if met else t["boxline"], rx=12)
        s.text(x + 18, 56, title, 16, weight=700)
        s.text(x + 18, 80, target, 14, fill=t["muted"])
        s.text(x + 18, 134, value, 30, weight=700,
               fill=t["accent"] if met else t["text"])
        s.text(x + 18, 160, note, 14, fill=t["muted"])
        if met:
            dot(s, t, x + 27, 194, "done")
            s.text(x + 44, 199, "Met", 14, fill=t["accent"], weight=700)
        else:
            dot(s, t, x + 27, 194, "now")
            s.text(x + 44, 199, "In progress", 14, fill=t["warn"], weight=700)
        x += cw + gap
    return s


# ---------------------------------------------------------------- numbers
def numbers(t):
    """The README's headline figures: Rhizo against the usual way."""
    rows = [
        ("Start a small program", "Linux process", RUN, LINUX_SPAWN),
        ("Copy a program that holds 50 MiB", "Linux process", FORK, LINUX_CALL),
        ("Python answers a request, from a warm copy", "Linux process", CPY_WARM, LX_CPY_WARM),
        # Node.js cannot fork itself: a Linux process can only start cold.
        ("Node.js answers a request, from a warm copy", "Linux, cold", NODE_WARM, LX_NODE_COLD),
        ("Boot the whole system", "Linux kernel",
         median("boot.time_to_ready_ms") * 1000,
         median("boot.time_to_ready_ms", "linux") * 1000),
    ]
    if not all(a and b for _, _, a, b in rows):
        return None
    x0, wide, top, rh = 24, 560, 96, 84
    s = Svg(t, top + rh * len(rows) + 24, "How long it takes, against Linux",
            "Bar chart, shorter is better, bars to scale within each pair. " + " ".join(
                f"{name}: Rhizo {us(a)}, {other} {us(b)}." for name, other, a, b in rows))
    s.text(24, 40, "How long it takes", 20, weight=700)
    s.text(24, 64, "Shorter is better. Same machine, same kind of virtual machine.", 14,
           fill=t["muted"])
    for i, (name, other, a, b) in enumerate(rows):
        y = top + i * rh
        s.text(x0, y + 14, name, 16, weight=700)
        s.text(776, y + 14, times(a, b), 16, weight=700, anchor="end",
               fill=t["accent"] if "faster" in times(a, b) else t["muted"])
        for k, (who, v) in enumerate([("Rhizo", a), (other, b)]):
            by, w = y + 26 + k * 24, max(4, round(v / max(a, b) * wide, 1))
            c = t["bar"] if k == 0 else t["other"]
            s.rect(x0, by, w, 16, c, c, rx=3, sw=0)
            s.text(x0 + w + 10, by + 13, f"{who} {us(v)}", 14, weight=700 if k == 0 else 400)
    return s


# ---------------------------------------------------------------- marks
def dot(s, t, x, y, kind):
    if kind == "done":
        s.add(f'<circle cx="{x}" cy="{y}" r="9" fill="{t["done"]}"/>')
        s.add(f'<path d="M{x-4.5} {y}l3 3l6-6" fill="none" stroke="{t["donetext"]}" '
              'stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>')
    elif kind == "now":
        s.add(f'<circle cx="{x}" cy="{y}" r="9" fill="{t["warnfill"]}" '
              f'stroke="{t["warn"]}" stroke-width="2"/>')
        s.add(f'<path d="M{x} {y-7}A7 7 0 0 1 {x} {y+7}z" fill="{t["warn"]}"/>')
    elif kind == "vision":
        s.add(f'<circle cx="{x}" cy="{y}" r="8" fill="{t["bg"]}" '
              f'stroke="{t["pending"]}" stroke-width="1.5" stroke-dasharray="1.5 2.5"/>')
        s.add(f'<circle cx="{x}" cy="{y}" r="2.5" fill="{t["pending"]}"/>')
    else:
        s.add(f'<circle cx="{x}" cy="{y}" r="8" fill="{t["bg"]}" '
              f'stroke="{t["pending"]}" stroke-width="2" stroke-dasharray="3 2.5"/>')


for name, fn in [("numbers", numbers), ("measured", chart), ("scorecard", scorecard)]:
    both(name, fn)
print("ok")
