#!/usr/bin/env python3
"""Draw the README's hand-designed diagrams (light and dark SVGs) in
docs/img/. They hold no measurements, so they need no benchmark run:

    python3 docs/img/diagrams.py

The charts drawn from a benchmark run are `gen.py`'s. Both share the style
of `svg.py`.
"""
import sys

sys.dont_write_bytecode = True  # no __pycache__ next to the images
from svg import Svg, both  # noqa: E402


# ---------------------------------------------------------------- icons
# Each icon is drawn on a 24 x 24 grid, centred on (x, y), `size` wide.
def icon(s, name, x, y, size=24, color=None, sw=2, fill=None):
    t = s.t
    c = color or t["text"]
    k = size / 24
    f = fill or "none"
    body = {
        "bolt": f'<path d="M13 2L4 14h7l-1 8 9-12h-7z" fill="{c}" stroke="none"/>',
        "pause": f'<rect x="6" y="5" width="4" height="14" rx="1" fill="{c}"/>'
                 f'<rect x="14" y="5" width="4" height="14" rx="1" fill="{c}"/>',
        "play": f'<path d="M7 4l13 8-13 8z" fill="{c}" stroke="none"/>',
        "resume": f'<path d="M20 12a8 8 0 1 1-2.3-5.7"/><path d="M20 3v5h-5"/>'
                  f'<path d="M10 9l5 3-5 3z" fill="{c}" stroke="none"/>',
        "fork": '<circle cx="6" cy="5" r="2.5"/><circle cx="6" cy="19" r="2.5"/>'
                '<circle cx="18" cy="5" r="2.5"/><path d="M6 7.5v9"/>'
                '<path d="M18 7.5c0 5-12 4-12 9"/>',
        "shield": f'<path d="M12 2l8 3v6c0 5-3.4 9-8 11-4.6-2-8-6-8-11V5z" fill="{f}"/>'
                  '<path d="M8.5 12l2.5 2.5 4.5-5"/>',
        "lock": '<rect x="5" y="11" width="14" height="10" rx="2"/>'
                '<path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
        "download": '<path d="M12 3v12"/><path d="M7 10l5 5 5-5"/><path d="M4 20h16"/>',
        "chip": '<rect x="6" y="6" width="12" height="12" rx="2"/>'
                '<rect x="9.5" y="9.5" width="5" height="5" rx="1"/>'
                '<path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>',
        "star": f'<path d="M12 2.5l2.9 6 6.6.8-4.9 4.5 1.3 6.5L12 17l-5.9 3.3 1.3-6.5-4.9-4.5 '
                f'6.6-.8z" fill="{c}" stroke="none"/>',
        "save": '<path d="M5 3h11l3 3v15H5z"/><path d="M8 3v5h7V3"/>'
                '<rect x="8" y="13" width="8" height="6" rx="1"/>',
        "file": '<path d="M6 2h8l4 4v16H6z"/><path d="M14 2v4h4"/>',
        "snow": '<path d="M12 2v20M3.3 7l17.4 10M3.3 17L20.7 7"/>'
                '<path d="M9.5 3.5L12 6l2.5-2.5M9.5 20.5L12 18l2.5 2.5"/>',
        "spark": f'<path d="M12 2l2 7 7 2-7 2-2 7-2-7-7-2 7-2z" fill="{c}" stroke="none"/>',
        "robot": f'<rect x="4" y="7" width="16" height="13" rx="4" fill="{f}"/>'
                 '<path d="M12 7V3.5"/><circle cx="12" cy="3" r="1.3"/>'
                 f'<circle cx="9" cy="13" r="1.6" fill="{c}" stroke="none"/>'
                 f'<circle cx="15" cy="13" r="1.6" fill="{c}" stroke="none"/>'
                 '<path d="M9.5 17h5"/>',
        "laptop": '<rect x="4" y="4" width="16" height="11" rx="1.5"/><path d="M2 19h20l-2-4H4z"/>',
        "server": '<rect x="3" y="3" width="18" height="7" rx="1.5"/>'
                  '<rect x="3" y="14" width="18" height="7" rx="1.5"/>'
                  f'<circle cx="7" cy="6.5" r="1" fill="{c}"/><circle cx="7" cy="17.5" r="1" fill="{c}"/>',
        "flask": '<path d="M9 2h6M10 2v6L4.5 19a2 2 0 0 0 1.8 3h11.4a2 2 0 0 0 1.8-3L14 8V2"/>'
                 '<path d="M7 15h10"/>',
        "home": '<path d="M3 11l9-8 9 8"/><path d="M5 9.5V21h14V9.5"/><path d="M10 21v-6h4v6"/>',
        "globe": '<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/>'
                 '<path d="M12 3c3 3.5 3 14.5 0 18M12 3c-3 3.5-3 14.5 0 18"/>',
        "cross": '<path d="M6 6l12 12M18 6L6 18"/>',
        "check": '<path d="M4 12.5l5 5L20 6.5"/>',
        "key": '<circle cx="8" cy="15" r="4.5"/><path d="M11.5 12L20 3.5M16 7.5l3 3M18.5 5l2 2"/>',
        "cube": '<path d="M12 2l9 5v10l-9 5-9-5V7z"/><path d="M3 7l9 5 9-5M12 12v10"/>',
        "replay": '<path d="M4 12a8 8 0 1 0 2.3-5.7"/><path d="M4 3v5h5"/>',
        "flag": '<path d="M5 22V3"/><path d="M5 4h12l-2.5 4L17 12H5"/>',
        "cpu": '<rect x="5" y="5" width="14" height="14" rx="2"/>'
               '<path d="M9 2v3M15 2v3M9 19v3M15 19v3M2 9h3M2 15h3M19 9h3M19 15h3"/>',
        "eye": '<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>',
        "user": '<circle cx="12" cy="7" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>',
        "chart": '<path d="M3 3v18h18"/><path d="M8 17v-5M13 17V8M18 17V5"/>',
        "code": '<path d="M8 7l-5 5 5 5M16 7l5 5-5 5M14 4l-4 16"/>',
        "window": '<rect x="2.5" y="4" width="19" height="16" rx="2"/><path d="M2.5 9h19"/>'
                  '<path d="M5.5 6.5h.01M8 6.5h.01"/>',
        "plug": '<path d="M9 2v5M15 2v5"/><path d="M6 7h12v4a6 6 0 0 1-12 0z"/><path d="M12 17v5"/>',
    }[name]
    s.add(f'<g transform="translate({x - size / 2:g} {y - size / 2:g}) scale({k:g})" '
          f'fill="none" stroke="{c}" stroke-width="{sw / k * k:g}" stroke-linecap="round" '
          f'stroke-linejoin="round">{body}</g>')


def badge(s, x, y, r, name, fill, color):
    s.circle(x, y, r, fill)
    icon(s, name, x, y, r * 1.15, color)


def pod(s, x, y, w, h, title, sub=None, dim=False, gold=False, size=15, rx=None):
    """A cell: a rounded green box with a title and an optional second line."""
    t = s.t
    stroke = t["gold"] if gold else (t["pending"] if dim else t["cellline"])
    s.rect(x, y, w, h, t["box"] if dim else t["cell"], stroke,
           rx=rx if rx is not None else min(h / 2, 22), sw=2.5 if gold else 2)
    cy = y + h / 2 + (-3 if sub else 5)
    s.text(x + w / 2, cy, title, size, weight=700, anchor="middle",
           fill=t["muted"] if dim else t["text"])
    if sub:
        s.text(x + w / 2, cy + 18, sub, 12.5, anchor="middle", fill=t["muted"])


def tagline(s, x, y, txt, kind="designed"):
    """A small rounded tag ending at x: 'designed, not built yet' and the like."""
    t = s.t
    w = 7.4 * len(txt) + 28
    fill, col = (t["warnfill"], t["warn"]) if kind == "designed" else (t["cell"], t["accent"])
    s.rect(x - w, y, w, 42, fill, col, rx=21, sw=1.2)
    s.text(x - w / 2, y + 26, txt, 12.5, weight=700, fill=col, anchor="middle")


def heading(s, title, sub=None):
    s.text(24, 40, title, 20, weight=700)
    if sub:
        s.text(24, 64, sub, 14, fill=s.t["muted"])


# ---------------------------------------------------------------- hero
def steps(s, y, names, seconds, starts):
    """Numbered steps across the top; each stands out from its start (a
    percentage of the loop) to the next one's."""
    t = s.t
    w = (s.w - 48) / len(names)
    for i, name in enumerate(names):
        x = 24 + i * w
        with s.group(f"step{i}"):
            s.circle(x + 15, y, 15, t["accent"])
            s.text(x + 15, y + 6, str(i + 1), 16, weight=700, fill=t["bg"], anchor="middle")
            s.text(x + 40, y + 6, name, 18, weight=700)
        end = starts[i + 1] if i + 1 < len(starts) else 96
        a, b = starts[i], end
        frames = {0: "opacity:.3", max(a, 1): "opacity:.3", a + 2: "opacity:1",
                  b: "opacity:1", b + 2: "opacity:.3", 100: "opacity:.3"}
        s.move(f"step{i}", seconds, dict(sorted(frames.items())))


def hero(t):
    ideas = [("update the library", 262), ("rewrite the query", 170), ("add a retry", 262),
             ("clear the cache", 120), ("change the parser", 210)]
    s = Svg(t, 400, "Clone an agent, try five ideas at once, keep the best",
            "An agent has to fix a failing test. It is cloned into five copies; each "
            "tries its own idea at the same time. The copy that adds a retry passes "
            "the tests and is kept; the others are dropped.")
    steps(s, 42, ["An agent", "Clone it", "Try ideas", "Keep the best"], 12, [0, 14, 30, 66])
    s.rect(24, 158, 188, 136, t["cell"], t["cellline"], rx=22, sw=2.5)
    icon(s, "robot", 118, 202, 52, t["accent"], fill=t["bg"])
    s.text(118, 252, "Your agent", 17, weight=700, anchor="middle")
    s.text(118, 274, "“fix the failing test”", 14, fill=t["muted"], anchor="middle")
    for i, (idea, reach) in enumerate(ideas):
        y, best = 88 + i * 58, i == 2
        with s.group(f"wire{i}"):
            s.path(f"M212 226 C 270 226, 270 {y + 24}, 330 {y + 24}", arrow=False,
                   color=t["gold"] if best else t["cellline"], sw=3 if best else 2)
        with s.group(f"copy{i}"):
            s.rect(330, y, 446, 48, t["cell"] if best else t["box"],
                   t["gold"] if best else t["boxline"], rx=16, sw=2.5 if best else 1.5)
            icon(s, "robot", 356, y + 24, 26, t["accent"] if best else t["muted"])
            s.text(380, y + 30, idea, 16, weight=700)
            s.rect(546, y + 19, 134, 10, t["bg"], t["boxline"], rx=5, sw=1)
        with s.group(f"bar{i}", "transform-box:fill-box;transform-origin:left"):
            s.rect(546, y + 19, 134 if best else round(reach * 134 / 290), 10,
                   t["bar"] if best else t["other"], "none", rx=5, sw=0)
        with s.group(f"end{i}"):
            icon(s, "star" if best else "cross", 704, y + 24, 22 if best else 16,
                 t["gold"] if best else t["muted"])
            s.text(721, y + 30, "keep" if best else "drop", 15, weight=700,
                   fill=t["gold"] if best else t["muted"])
        s.move(f"wire{i}", 12, {0: "opacity:0", 14: "opacity:0", 18: "opacity:1",
                                96: "opacity:1", 98: "opacity:0", 100: "opacity:0"})
        last = "opacity:1" if best else "opacity:.35"
        s.move(f"copy{i}", 12, {
            0: "opacity:0;transform:translateX(-90px)", 14: "opacity:0;transform:translateX(-90px)",
            20 + i: "opacity:1;transform:none", 66: "opacity:1;transform:none",
            70: f"{last};transform:none", 96: f"{last};transform:none",
            98: "opacity:0;transform:none", 100: "opacity:0;transform:none"})
        s.move(f"bar{i}", 12, {0: "opacity:0;transform:scaleX(0)", 30: "opacity:1;transform:scaleX(0)",
                               62: "opacity:1;transform:scaleX(1)", 66: "opacity:1;transform:scaleX(1)",
                               70: f"{last};transform:scaleX(1)", 96: f"{last};transform:scaleX(1)",
                               98: "opacity:0;transform:scaleX(1)", 100: "opacity:0;transform:scaleX(0)"})
        s.move(f"end{i}", 12, {0: "opacity:0", 66: "opacity:0", 70: "opacity:1",
                               96: "opacity:1", 98: "opacity:0", 100: "opacity:0"})
    return s


# ---------------------------------------------------------------- travel
def travel(t):
    s = Svg(t, 300, "Pause an agent, and carry on somewhere else",
            "An agent on your laptop has done steps 1, 2 and 3 of its work. It is paused "
            "and saved to a file. The file is loaded on a server, where the agent carries "
            "on with steps 4, 5 and 6.")
    steps(s, 42, ["It works", "Save it to a file", "It carries on there"], 12, [0, 28, 60])
    for side, x, name, pic, first in [("a", 24, "Your laptop", "laptop", 1),
                                      ("b", 506, "A server", "server", 4)]:
        s.rect(x, 84, 270, 156, t["box"], t["boxline"], rx=18)
        icon(s, pic, x + 34, 114, 26, t["muted"])
        s.text(x + 58, 120, name, 16, weight=700)
        with s.group(f"cell{side}"):
            s.rect(x + 18, 142, 234, 80, t["cell"], t["cellline"], rx=18, sw=2)
            icon(s, "robot", x + 50, 182, 36, t["accent"], fill=t["bg"])
        for k in range(3):
            with s.group(f"n{first + k}"):
                s.circle(x + 100 + k * 54, 182, 20, t["accent"])
                s.text(x + 100 + k * 54, 188, str(first + k), 18, weight=700, fill=t["bg"],
                       anchor="middle")
            on = (6 + 7 * k) if side == "a" else (66 + 7 * k)
            s.move(f"n{first + k}", 12, {
                0: "opacity:0", on: "opacity:0", on + 2: "opacity:1",
                **({30: "opacity:1", 36: "opacity:.3"} if side == "a" else {}),
                95: "opacity:.3" if side == "a" else "opacity:1",
                98: "opacity:0", 100: "opacity:0"})
    s.move("cella", 12, {0: "opacity:1", 30: "opacity:1", 36: "opacity:.35", 95: "opacity:.35",
                         98: "opacity:1", 100: "opacity:1"})
    s.move("cellb", 12, {0: "opacity:0", 58: "opacity:0", 62: "opacity:1", 95: "opacity:1",
                         98: "opacity:0", 100: "opacity:0"})
    s.line(294, 190, 506, 190, color=t["blue"], sw=2, dash=True)
    with s.group("file"):
        s.rect(338, 104, 124, 64, t["bluefill"], t["blueline"], rx=14, sw=2)
        icon(s, "file", 362, 136, 26, t["blue"])
        s.text(378, 141, "agent.snap", 13, weight=700, fill=t["blue"])
    s.move("file", 12, {0: "opacity:0;transform:translateX(-150px)",
                        34: "opacity:0;transform:translateX(-150px)",
                        38: "opacity:1;transform:translateX(-130px)",
                        46: "opacity:1;transform:none", 50: "opacity:1;transform:none",
                        58: "opacity:1;transform:translateX(130px)",
                        62: "opacity:0;transform:translateX(150px)",
                        100: "opacity:0;transform:translateX(150px)"})
    s.text(159, 272, "rhizo save 7 agent.snap", 15, fill=t["muted"], anchor="middle")
    s.text(641, 272, "rhizo load agent.snap", 15, fill=t["muted"], anchor="middle")
    return s


# ---------------------------------------------------------------- walls
def walls(t):
    s = Svg(t, 372, "A cell reaches only what you allow",
            "An agent in its cell tries to reach four things. Your model is allowed, so "
            "it gets through the wall. The internet, another agent and your own files "
            "are not, so the wall stops it.")
    s.rect(24, 24, 330, 324, t["cell"], t["cellline"], rx=26, sw=2)
    icon(s, "robot", 110, 160, 78, t["accent"], fill=t["bg"])
    s.text(110, 232, "Your agent", 18, weight=700, anchor="middle")
    s.text(110, 256, "in its cell", 14, fill=t["muted"], anchor="middle")
    rows = [("chip", "Your model", "you allowed it", True),
            ("globe", "The internet", "closed unless you open it", False),
            ("robot", "Another agent", "cannot even see it", False),
            ("file", "Your files", "only those you hand over", False)]
    for i, (pic, name, why, ok) in enumerate(rows):
        y = 60 + i * 84
        s.rect(490, y - 32, 286, 64, t["bluefill"] if ok else t["box"],
               t["blueline"] if ok else t["boxline"], rx=16, sw=2 if ok else 1.5)
        icon(s, pic, 522, y, 30, t["blue"] if ok else t["muted"])
        s.text(550, y - 4, name, 16, weight=700)
        s.text(550, y + 15, why, 13.5, fill=t["muted"])
        color = t["accent"] if ok else t["red"]
        if ok:
            s.line(200, y, 490, y, color=color, sw=2.5)
        else:
            s.line(200, y, 337, y, color=color, arrow=False, sw=2.5, dash=True)
            badge(s, 354, y, 17, "cross", t["redline"], t["bg"])
        with s.group(f"try{i}"):
            s.circle(212, y, 8, color)
        go, at = (262, 40) if ok else (118, 26)
        start = 4 + i * 8
        back = ({start + at + 6: f"opacity:0;transform:translateX({go}px)"} if ok else
                {start + at + 8: f"opacity:1;transform:translateX({go - 60}px)",
                 start + at + 14: f"opacity:0;transform:translateX({go - 60}px)"})
        s.move(f"try{i}", 7, {0: "opacity:0;transform:none", start: "opacity:0;transform:none",
                              start + 3: "opacity:1;transform:none",
                              start + at: f"opacity:1;transform:translateX({go}px)", **back,
                              100: "opacity:0;transform:none"})
    return s


# ---------------------------------------------------------------- compare
def compare(t):
    s = Svg(t, 506, "A cell, a container and a microVM",
            "Three ways to give an agent its own space. A container shares the host's "
            "Linux kernel with every other container; pausing and cloning are added from "
            "outside. A microVM gives each agent a virtual machine with its own guest "
            "Linux kernel: strong walls, but a whole operating system to boot and keep "
            "per agent. A Rhizo cell runs on one Rhizo kernel inside one VM, many cells "
            "side by side, each in its own address space; create, pause, resume and "
            "clone are operations of that kernel.")
    heading(s, "Three ways to give an agent a room of its own")
    cols = [(24, "Container"), (282, "MicroVM"), (540, "Rhizo cell")]
    cw = 236
    base = 336

    def layer(x, y, w, label, kind="box", h=42, size=13):
        fill, line = {"box": (t["box"], t["boxline"]), "hw": (t["bg"], t["boxline"]),
                      "risk": (t["redfill"], t["redline"]),
                      "rhizo": (t["cell"], t["cellline"]),
                      "agent": (t["bluefill"], t["blueline"])}[kind]
        s.rect(x, y, w, h, fill, line, rx=8, sw=2 if kind == "rhizo" else 1.3)
        if label:
            s.text(x + w / 2, y + h / 2 + 4.5, label, size, anchor="middle",
                   weight=700 if kind in ("rhizo", "agent") else 400)

    def row(n):
        """Top of layer row n above the hardware (row 0)."""
        return base - 48 * n

    for x, name in cols:
        s.text(x + cw / 2, 92, name, 18, weight=700, anchor="middle",
               fill=t["accent"] if name == "Rhizo cell" else t["text"])
        layer(x, base, cw, "Hardware", "hw")
    subs = ["light, but one kernel for all", "a whole OS per agent",
            "many cells, one kernel built for them"]
    for (x, _), sub in zip(cols, subs):
        s.text(x + cw / 2, 116, sub, 12.5, fill=t["muted"], anchor="middle")
    # Container.
    x = 24
    layer(x, row(2), cw, "", "risk", h=90)
    s.text(x + cw / 2, row(2) + 40, "Host Linux kernel", 14, weight=700, anchor="middle")
    s.text(x + cw / 2, row(2) + 62, "shared by every container", 12.5, anchor="middle",
           fill=t["red"], weight=700)
    layer(x, row(3), cw, "Container runtime")
    for i in range(2):
        layer(x + i * 122, row(4) - 6, 114, "agent", "agent", h=48)
    # MicroVM.
    x = 282
    layer(x, row(1), cw, "Host Linux + KVM")
    for i in range(2):
        xx = x + i * 122
        layer(xx, row(2), 114, "VMM")
        layer(xx, row(3), 114, "Guest Linux")
        layer(xx, row(4) - 6, 114, "agent", "agent", h=48)
    # Rhizo.
    x = 540
    layer(x, row(1), cw, "Host + one VMM")
    layer(x, row(3), cw, "", "rhizo", h=90)
    s.text(x + cw / 2, row(3) + 40, "Rhizo kernel", 15, weight=700, anchor="middle")
    s.text(x + cw / 2, row(3) + 62, "create · pause · resume · clone", 12.5,
           anchor="middle", fill=t["accent"], weight=700)
    for i in range(4):
        layer(x + i * 61, row(4) - 6, 53, "cell", "agent", h=48, size=12.5)

    notes = [
        [("cross", "walls: one shared kernel"), ("check", "starts fast"),
         ("cross", "pause, clone: added outside")],
        [("check", "walls: a kernel per agent"), ("cross", "boots a whole OS"),
         ("cross", "pause, clone: whole VM copies")],
        [("check", "walls: own address spaces"), ("check", "starts in microseconds"),
         ("check", "pause, clone: built in")],
    ]
    for (x, _), rows in zip(cols, notes):
        for j, (kind, txt) in enumerate(rows):
            y = 404 + j * 26
            good = kind == "check"
            icon(s, kind, x + 10, y - 5, 15, t["accent"] if good else t["red"], sw=2.6)
            s.text(x + 26, y, txt, 13.5, fill=t["text"] if good else t["muted"])
    s.text(24, 488, "Containers and microVMs can be paused and copied too, with tools added "
           "around them (CRIU, VM snapshots).", 12.5, fill=t["muted"])
    return s


# ---------------------------------------------------------------- memory
def memory(t):
    s = Svg(t, 330, "Copies share memory until they change it",
            "A warm agent holds six pages of memory. Three copies of it point at the same "
            "six pages. When a copy writes to a page it gets its own version of that page "
            "only: here copy 1 has one and copy 3 another. Four agents take eight pages, "
            "not twenty-four.")
    steps(s, 42, ["A warm agent", "Three copies", "Only changes cost"], 10,
          [0, 20, 52])

    def pages(x, y, own=(), full=False):
        for k in range(6):
            mine = k in own
            if mine or full:
                s.rect(x + k * 34, y, 26, 26, t["copy"] if mine else t["cellline"],
                       t["copy"] if mine else t["cellline"], rx=6)
            else:
                s.rect(x + k * 34, y, 26, 26, "none", t["cellline"], rx=6, dash=True)

    s.rect(24, 128, 250, 110, t["cell"], t["cellline"], rx=20, sw=2.5)
    s.text(44, 162, "Python, already started", 16, weight=700)
    pages(48, 188, full=True)
    for i in range(3):
        y = 84 + i * 68
        with s.group(f"share{i}"):
            s.path(f"M274 183 C 330 183, 330 {y + 27}, 384 {y + 27}", color=t["cellline"],
                   arrow=False, sw=2)
            s.rect(384, y, 392, 54, t["box"], t["boxline"], rx=16)
            icon(s, "robot", 412, y + 27, 26, t["accent"])
            s.text(436, y + 33, f"Copy {i + 1}", 16, weight=700)
            pages(552, y + 14)
        s.move(f"share{i}", 10, {0: "opacity:0", 20 + 6 * i: "opacity:0", 26 + 6 * i: "opacity:1",
                                 96: "opacity:1", 99: "opacity:0", 100: "opacity:0"})
    for i, k in [(0, 1), (2, 4)]:
        with s.group(f"write{i}"):
            s.rect(552 + k * 34, 98 + i * 68, 26, 26, t["copy"], t["copy"], rx=6)
        at = 54 + 5 * i
        s.move(f"write{i}", 10, {0: "opacity:0", at: "opacity:0", at + 4: "opacity:1",
                                 96: "opacity:1", 99: "opacity:0", 100: "opacity:0"})
    s.text(24, 306, "Four agents, eight pages of memory instead of twenty-four", 16, weight=700,
           fill=t["accent"])
    s.rect(560, 294, 14, 14, "none", t["cellline"], rx=4, dash=True)
    s.text(582, 306, "shared", 14, fill=t["muted"])
    s.rect(652, 294, 14, 14, t["copy"], t["copy"], rx=4)
    s.text(674, 306, "its own", 14, fill=t["muted"])
    return s


# ---------------------------------------------------------------- architecture
def arch(t):
    s = Svg(t, 600, "Architecture of Rhizo",
            "On the host machine, the rhizo command-line tool talks to a small server, "
            "which drives one virtual machine over its virtio socket device (vsock), "
            "authenticated with a secret the kernel draws at each boot, or over its "
            "serial line where it has none. The VMM (QEMU, "
            "Firecracker or Cloud Hypervisor) runs the Rhizo kernel; above it run the "
            "cells, unmodified Linux programs. The kernel is a set of Rust crates: the "
            "control loop, Linux system calls, sockets, files, memory, the scheduler, "
            "cells and snapshots, over narrow hardware interfaces for AArch64 and x86_64 "
            "and virtio devices. Cells reach the model through the virtual network card.")
    heading(s, "How it fits together")
    mono = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace"
    s.rect(24, 80, 752, 504, t["bg"], t["boxline"], rx=16)
    s.text(40, 104, "Host machine (Linux with KVM)", 13.5, weight=700, fill=t["muted"])
    # Host programs.
    for x, w, name, sub, blue in [(40, 160, "rhizo CLI", "up · run · fork · chat", False),
                                  (224, 170, "rhizo server", "owns the VM", False),
                                  (560, 200, "Your model", "Ollama, llama.cpp…", True)]:
        s.rect(x, 116, w, 62, t["bluefill"] if blue else t["box"],
               t["blueline"] if blue else t["boxline"], rx=10)
        s.text(x + w / 2, 142, name, 14, weight=700, anchor="middle")
        s.text(x + w / 2, 162, sub, 12, anchor="middle", fill=t["muted"])
    s.line(200, 147, 224, 147, sw=1.8)
    # The VM.
    s.rect(40, 200, 720, 368, t["box"], t["boxline"], rx=14)
    s.text(216, 226, "One VM: QEMU, Firecracker or Cloud Hypervisor", 13.5, weight=700,
           fill=t["muted"])
    s.text(64, 260, "cells: Linux", 12.5, fill=t["muted"])
    s.text(64, 277, "programs", 12.5, fill=t["muted"])
    for i, name in enumerate(["agent", "fork", "template", "tools"]):
        x = 290 + i * 106
        s.rect(x, 240, 96, 46, t["bluefill"], t["blueline"], rx=20, sw=1.5)
        s.text(x + 48, 268, name, 13.5, weight=700, anchor="middle")
    # The kernel.
    s.rect(56, 302, 688, 250, t["cell"], t["cellline"], rx=14, sw=2)
    s.text(72, 330, "Rhizo kernel", 15, weight=700)
    s.text(728, 330, "Rust, no_std, MIT", 12.5, fill=t["muted"], anchor="end")
    blocks = [
        ("Control loop", "rhizo-control"), ("Linux system calls", "rhizo-abi"),
        ("Sockets", "rhizo-net"), ("Files", "rhizo-fs"),
        ("Memory", "rhizo-mm"), ("Scheduler", "rhizo-sched"),
        ("Cells, ELF, quotas", "rhizo-cell"), ("Snapshots", "rhizo-snapshot"),
    ]
    bw, bh = 160, 62
    for i, (name, crate) in enumerate(blocks):
        x = 72 + (i % 4) * (bw + 8)
        y = 344 + (i // 4) * (bh + 8)
        s.rect(x, y, bw, bh, t["bg"], t["cellline"], rx=8, sw=1.2)
        s.text(x + bw / 2, y + 27, name, 13, weight=700, anchor="middle")
        s.add(f'<text x="{x + bw / 2}" y="{y + 46}" font-size="12" fill="{t["muted"]}" '
              f'text-anchor="middle" font-family="{mono}">{crate}</text>')
    s.rect(72, 484, 656, 62, t["bg"], t["boxline"], rx=8, sw=1.2)
    s.text(400, 509, "Narrow hardware interfaces: rhizo-hal, arch/ (AArch64, x86_64), "
           "virtio", 13, weight=700, anchor="middle")
    s.text(400, 529, "so the core runs and is tested on the host, deterministically", 12,
           anchor="middle", fill=t["muted"])
    # vsock (or the serial line) to the control loop; network card to the sockets.
    s.path("M309 178 V 190 H 200 V 344", dash=True, sw=1.8)
    s.text(208, 262, "vsock, with", 12, fill=t["muted"], weight=700)
    s.text(208, 277, "a secret, or", 12, fill=t["muted"], weight=700)
    s.text(208, 292, "serial line", 12, fill=t["muted"], weight=700)
    nx = 72 + 2 * (bw + 8) + bw / 2
    s.path(f"M720 178 V 294 H {nx} V 344", color=t["blue"], sw=2)
    s.text(712, 226, "network card", 12, fill=t["blue"], weight=700, anchor="end")
    return s


# ---------------------------------------------------------------- host operations
def hostops(t):
    s = Svg(t, 624, "Host operations stop only the cell's CPUs",
            "Four CPUs run cells A, B and X over time. When the host suspends cell X: "
            "before, every CPU stopped for the operation; now, only the CPUs running X "
            "stop, and cells A and B keep running.")
    heading(s, "Pausing one cell no longer pauses the others",
            "The host suspends cell X while four CPUs run cells A, B and X.")
    x0, x1 = 112, 760
    op0, op1 = 400, 470
    lanes = [[("A", 112, 760)], [("X", 112, 760)], [("B", 112, 560), ("A", 560, 760)],
             [("X", 112, 760)]]
    cols = {"A": (t["cell"], t["cellline"]), "B": (t["bluefill"], t["blueline"]),
            "X": (t["copyfill"], t["copy"])}

    def panel(y, title, all_stop):
        s.text(24, y, title, 15, weight=700,
               fill=t["muted"] if all_stop else t["accent"])
        for i, segs in enumerate(lanes):
            ly = y + 16 + i * 48
            s.text(x0 - 14, ly + 26, f"CPU {i}", 13, fill=t["muted"], anchor="end")
            for name, a, b in segs:
                f, c = cols[name]
                s.rect(a, ly, b - a, 42, f, c, rx=8, sw=1.3)
                for xx in ([a + 30] if b - a < 300 else [a + 30, b - 40]):
                    if not (op0 - 20 < xx < op1 + 10):
                        s.text(xx, ly + 26, name, 13, weight=700, anchor="middle")
            stop = all_stop or any(n == "X" for n, _, _ in segs)
            if stop:
                s.rect(op0, ly, op1 - op0, 42, t["bg"], t["red"], rx=6, sw=1.5,
                       dash=True)
                icon(s, "pause", (op0 + op1) / 2, ly + 21, 16, t["red"])
        return y + 16 + 4 * 48

    icon(s, "pause", op0 - 2, 96, 14, t["red"])
    s.text(op0 + 10, 101, "suspend X", 13, weight=700, fill=t["red"])
    end = panel(124, "Before: every CPU stops", True)
    s.text(x1, 124, "A and B wait too", 12.5, fill=t["red"], anchor="end",
           weight=700)
    end = panel(end + 34, "Now: only the CPUs running X stop", False)
    s.text(x1, end - 4 * 48 - 16, "A and B keep running", 12.5, fill=t["accent"],
           anchor="end", weight=700)
    s.line(x0, end + 16, x1, end + 16, sw=1.5, arrow=False)
    s.text(x1, end + 36, "time →", 12.5, fill=t["muted"], anchor="end")
    return s


# ---------------------------------------------------------------- snapshot path
def snapshot_path(t):
    s = Svg(t, 490, "Saving a cell to a file and loading it elsewhere",
            "On machine A, rhizo save sends a request with a one-time token on the control "
            "channel (vsock, or the serial line); the kernel streams the snapshot's bytes over TCP through the VM's "
            "network card to a listener rhizo opened, which writes a file ending in a "
            "checksum. On machine B, rhizo load asks the kernel to fetch the file the same "
            "way; the kernel checks the header, the checksum and every field, caps the "
            "cell's quotas, and then resumes the cell or forks copies of the template.")
    heading(s, "A cell travels as a file", "rhizo save on one machine, rhizo load on another.")
    mono = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace"

    def machine(x, title, cmd, cell, note, saving):
        s.rect(x, 84, 300, 332, t["bg"], t["boxline"], rx=16)
        s.text(x + 16, 108, title, 13.5, weight=700, fill=t["muted"])
        s.rect(x + 16, 120, 268, 44, t["box"], t["boxline"], rx=10)
        s.add(f'<text x="{x + 150}" y="{147}" font-size="13" fill="{t["text"]}" '
              f'text-anchor="middle" font-weight="700" font-family="{mono}">{cmd}</text>')
        s.rect(x + 16, 214, 268, 186, t["cell"], t["cellline"], rx=12, sw=2)
        s.text(x + 32, 240, "Rhizo VM", 13.5, weight=700)
        s.rect(x + 32, 254, 112, 60, t["bluefill"], t["blueline"], rx=20, sw=1.5)
        s.text(x + 88, 289, cell, 13, weight=700, anchor="middle")
        s.rect(x + 168, 254, 100, 60, t["bg"], t["cellline"], rx=8, sw=1.2)
        s.text(x + 218, 279, "network", 12.5, weight=700, anchor="middle")
        s.text(x + 218, 296, "card", 12.5, weight=700, anchor="middle")
        for j, ln in enumerate(note):
            s.text(x + 32, 340 + j * 19, ln, 12.5, fill=t["muted"])
        # The request and its token on the control channel (dashed), the bytes over TCP.
        s.line(x + 120, 164, x + 120, 254, dash=True, sw=1.6)
        s.text(x + 112, 184, "request +", 12, fill=t["muted"], anchor="end")
        s.text(x + 112, 199, "one-time token", 12, fill=t["muted"], anchor="end")
        if saving:
            s.line(x + 218, 254, x + 218, 164, color=t["blue"], sw=2.2)
        else:
            s.line(x + 218, 164, x + 218, 254, color=t["blue"], sw=2.2)
        s.text(x + 230, 184, "bytes", 12, fill=t["blue"], weight=700)
        s.text(x + 230, 199, "over TCP", 12, fill=t["blue"], weight=700)

    machine(24, "Machine A", "rhizo save 7 agent.snap", "cell 7",
            ["suspend, then send the bytes;", "shared pages written in full,",
             "so the file stands alone"], True)
    machine(476, "Machine B", "rhizo load agent.snap", "template",
            ["checks: header, checksum,", "every field; quotas capped;",
             "then resume, or fork copies"], False)
    # The file.
    s.rect(352, 190, 96, 120, t["box"], t["boxline"], rx=12)
    icon(s, "file", 400, 228, 40, t["text"])
    s.text(400, 272, "agent.snap", 12.5, weight=700, anchor="middle")
    s.text(400, 290, "+ CRC-32C", 12, anchor="middle", fill=t["muted"])
    s.line(324, 250, 352, 250, sw=2)
    s.line(448, 250, 476, 250, sw=2)
    s.text(400, 446, "Copy it, keep it, share it: the file is the cell, ready to wake up.",
           14, anchor="middle", weight=700)
    s.text(400, 468, "Same architecture on both sides; a file from elsewhere is refused "
           "with its reason.", 12.5, anchor="middle", fill=t["muted"])
    return s


# ---------------------------------------------------------------- security
def security(t):
    s = Svg(t, 586, "Security: trust boundaries and defences",
            "Everything that reaches the Rhizo kernel from cells, snapshot files and the "
            "network is untrusted: hostile cells, hostile snapshot files and hostile "
            "network frames. The host's control requests are trusted but decoded "
            "defensively; the VMM and hardware are trusted. The kernel defends with "
            "privilege levels and own address spaces, quotas, KPTI, E0PD, eager FP/SIMD switching, SMEP, SMAP "
            "and PAN, write-or-execute pages, and zeroed memory. Three internal reviews "
            "and the fixes since then dealt with 31 findings and fuzzers keep them fixed; an external audit is scoped "
            "but not done yet.")
    heading(s, "Who is trusted, and what stands in the way")
    # Untrusted inputs.
    ins = [(24, "Hostile cells", "any code, any call"),
           (284, "Snapshot files", "anyone may write one"),
           (544, "Network frames", "any host on the link")]
    for x, name, sub in ins:
        s.rect(x, 84, 232, 64, t["redfill"], t["redline"], rx=12)
        icon(s, {24: "robot", 284: "file", 544: "globe"}[x], x + 30, 116, 24, t["red"])
        s.text(x + 54, 111, name, 15, weight=700)
        s.text(x + 54, 131, sub, 12.5, fill=t["muted"])
        s.line(x + 116, 148, x + 116, 190, color=t["red"], sw=2)
    s.text(776, 72, "untrusted", 12.5, weight=700, fill=t["red"], anchor="end")
    # Kernel with defences.
    s.rect(24, 190, 752, 206, t["cell"], t["cellline"], rx=16, sw=2.5)
    badge(s, 52, 220, 15, "shield", t["cellline"], t["cell"])
    s.text(76, 226, "Rhizo kernel: every input checked at the boundary", 16, weight=700)
    chips = [("Own address space", "per cell, lower half only"),
             ("Quotas", "memory, CPU, sockets"),
             ("KPTI · E0PD · eager FP", "Meltdown, LazyFP closed"),
             ("SMEP · SMAP · PAN", "kernel stays out"),
             ("Write or execute", "never both, JIT too"),
             ("Zeroed memory", "nothing leaks on reuse")]
    for i, (a, b) in enumerate(chips):
        x = 44 + (i % 3) * 244
        y = 246 + (i // 3) * 70
        s.rect(x, y, 228, 62, t["bg"], t["cellline"], rx=10, sw=1.2)
        icon(s, "check", x + 22, y + 31, 18, t["accent"], sw=2.6)
        s.text(x + 42, y + 27, a, 14, weight=700)
        s.text(x + 42, y + 46, b, 12.5, fill=t["muted"])
    # Trusted below.
    s.line(209, 396, 209, 416, color=t["blue"], sw=2, arrow=False)
    s.rect(24, 416, 370, 62, t["bluefill"], t["blueline"], rx=12)
    s.text(44, 442, "Host control requests", 14, weight=700)
    s.text(44, 462, "trusted, but decoded defensively", 12.5, fill=t["muted"])
    s.rect(406, 416, 370, 62, t["box"], t["boxline"], rx=12)
    s.text(426, 442, "VMM, firmware, hardware", 14, weight=700)
    s.text(426, 462, "trusted, out of scope", 12.5, fill=t["muted"])
    # Assurance.
    s.line(24, 496, 776, 496, color=t["boxline"], arrow=False, sw=1)
    items = [("check", "31 findings so far", "30 fixed, 1 worked around", t["accent"]),
             ("check", "Fuzzers, hostile cells", "calls, snapshots, frames", t["accent"]),
             ("eye", "External audit", "scoped, not done yet", t["warn"])]
    for i, (ic, a, b, c) in enumerate(items):
        x = 24 + i * 254
        icon(s, ic, x + 16, 522, 20, c, sw=2.4)
        s.text(x + 36, 519, a, 14, weight=700, fill=c if ic == "eye" else t["text"])
        s.text(x + 36, 538, b, 12.5, fill=t["muted"])
    s.text(24, 568, "Details: docs/security.md (threat model, findings), "
           "docs/audit-scope.md (what an auditor gets).", 12.5, fill=t["muted"])
    return s


# ---------------------------------------------------------------- hierarchy
def hierarchy(t):
    s = Svg(t, 560, "Built: the cell hierarchy",
            "Built: the tree, its domains, budgets, egress policies, CPU shares by "
            "weight, the audit log, handles, channels, shared views and cells creating "
            "cells. The host is the root; each of its children roots a "
            "domain. Agent A, with egress to the model only and a budget of 1 GiB and 8 "
            "cells, has two children with no egress: tools, reached over a channel, and "
            "a python module. Agent B has an allowlist egress policy and a worker child. "
            "Authority flows down. Between domains nothing is shared: no loopback, no "
            "files, no counters; only slow timing channels remain, measured. Handles carry "
            "rights that can only shrink.")
    heading(s, "Agents in families, walled from each other")
    tagline(s, 776, 20, "built", kind="built")
    # Host.
    s.rect(330, 74, 140, 42, t["box"], t["boxline"], rx=21)
    icon(s, "user", 362, 95, 18, t["text"])
    s.text(410, 100, "host", 14, weight=700, anchor="middle")
    # Domains.
    s.rect(24, 140, 444, 304, t["bg"], t["cellline"], rx=18, dash=True, sw=1.8)
    s.text(40, 166, "Domain 1", 13, weight=700, fill=t["accent"])
    s.rect(500, 140, 276, 304, t["bg"], t["cellline"], rx=18, dash=True, sw=1.8)
    s.text(760, 166, "Domain 2", 13, weight=700, fill=t["accent"], anchor="end")
    # Square elbows: each edge crosses a domain's border at a right angle.
    s.path("M360 116 V 122 Q 360 128 354 128 H 242 Q 236 128 236 134 V 180")
    s.path("M440 116 V 122 Q 440 128 446 128 H 632 Q 638 128 638 134 V 180")

    def node(x, y, w, name, egress, budget=None, mod=False):
        s.rect(x, y, w, 86 if budget else 68, t["cell"], t["cellline"], rx=16, sw=2)
        icon(s, "cube" if mod else "robot", x + 26, y + 25, 22, t["accent"])
        s.text(x + 46, y + 30, name, 14.5, weight=700)
        none = egress == "none"
        icon(s, "globe", x + 24, y + 48, 15, t["muted"] if none else t["blue"], sw=1.8)
        s.text(x + 38, y + 52, f"egress: {egress}", 12.5,
               fill=t["muted"] if none else t["blue"], weight=700)
        if budget:
            s.text(x + 16, y + 71, budget, 12, fill=t["muted"])

    node(152, 180, 168, "Agent A", "model", "1 GiB · 8 cells")
    node(44, 330, 168, "tools", "none")
    node(256, 330, 188, "python", "none", mod=True)
    node(554, 180, 168, "Agent B", "allowlist", "512 MiB · 4 cells")
    node(554, 330, 168, "worker", "none")
    # Tree edges; the two children of A are also reached over a channel.
    s.path("M200 266 V 292 Q 200 298 194 298 H 134 Q 128 298 128 304 V 330")
    s.path("M272 266 V 292 Q 272 298 278 298 H 344 Q 350 298 350 304 V 330")
    s.path("M638 266 V 330")
    s.text(124, 292, "+ channel", 12, fill=t["gold"], weight=700, anchor="end")
    s.text(358, 292, "+ channel", 12, fill=t["gold"], weight=700)
    s.text(246, 426, "authority flows down: a cell acts only on its descendants", 12.5,
           fill=t["muted"], anchor="middle")
    s.text(638, 426, "budget carved from its parent", 12.5, fill=t["muted"],
           anchor="middle")
    # The wall.
    s.rect(474, 196, 20, 200, t["redfill"], t["redline"], rx=6, sw=1.2)
    icon(s, "cross", 484, 296, 14, t["red"], sw=2.6)
    # Legend.
    leg = [("No shared loopback, files or counters", "storage channels closed"),
           ("Egress checked on every socket", "inherited, only narrowed; default: none"),
           ("Handles with rights that only shrink", "cells, channels, views; revocable")]
    for i, (a, b) in enumerate(leg):
        x = 24 + i * 254
        s.text(x, 474, a, 13, weight=700)
        s.text(x, 493, b, 12, fill=t["muted"])
    s.text(24, 536, "Timing channels on shared CPUs remain: listed and measured, and reduced "
           "further with exclusive CPU sets.", 12.5, fill=t["muted"])
    return s


# ---------------------------------------------------------------- modules
MODULES = [
    # (icon, name, task, contents, egress, kind of egress, base template)
    ("chart", "Data analysis", ["“Analyse this sheet", "and chart it”"],
     ["Python, pandas,", "plotting"], "egress: none", "none", "Python + data"),
    ("code", "Coding tools", ["“Fix the failing", "test in my repo”"],
     ["git, Node.js,", "a test runner"], "egress: proxy only", "some", "Node.js + git"),
    ("window", "Web browser", ["“Check this on", "a website”"],
     ["headless Chromium"], "egress: allowlist", "approve", "Chromium"),
    ("file", "Documents", ["“Read these", "invoices”"],
     ["PDF reader,", "OCR"], "egress: none", "none", "Python + OCR"),
    ("plug", "Your own tools", ["“Update the", "customer record”"],
     ["your MCP servers:", "CRM, database"], ["egress: you set it,", "within the agent's"], "some", "your image"),
]


def modules(t):
    s = Svg(t, 700, "Built: abilities as child cells",
            "Built, with Python and numpy in the catalogue so far; the other abilities "
            "shown are next. A small static chat agent starts with egress to its "
            "model only. Each task that needs an ability adds a child cell, forked from a "
            "signed, warm template and reached only over a channel: " + "; ".join(
                f"{' '.join(task)} adds {name.lower()} ({' '.join(c)}), "
                f"{eg if isinstance(eg, str) else ' '.join(eg)}"
                for _, name, task, c, eg, _, _ in MODULES) + ". The web browser is the "
            "sensitive one: the parent or the operator approves it first, and it may reach "
            "only allowed sites. Children fork in milliseconds from templates that share "
            "their base runtime (measured for CPython and Node.js). Templates are built by "
            "a builder cell through rhizo proxy from a lockfile and signed by the operator. "
            "Every child talks only to its agent, over a channel, with a budget carved from "
            "the agent's and never more egress; what the browser reads stays in that "
            "agent's tree.")
    heading(s, "An agent grows the abilities each task needs")
    tagline(s, 776, 20, "built: Python and numpy so far", kind="built")
    # The agent, small, talking to its model only.
    s.text(24, 122, "Starts small", 15, weight=700)
    s.text(24, 142, "then grows per task", 12.5, fill=t["muted"])
    s.rect(250, 92, 220, 66, t["cell"], t["cellline"], rx=18, sw=2)
    icon(s, "robot", 276, 125, 24, t["accent"])
    s.text(298, 120, "Your agent", 14.5, weight=700)
    s.text(298, 140, "small static chat agent", 12, fill=t["muted"])
    s.rect(600, 92, 176, 66, t["bluefill"], t["blueline"], rx=14)
    icon(s, "chip", 626, 125, 24, t["blue"])
    s.text(648, 130, "Your model", 14, weight=700)
    s.line(470, 125, 600, 125, color=t["blue"], sw=2)
    s.text(535, 116, "egress: model only", 12, fill=t["blue"], weight=700, anchor="middle")
    # Channels: one trunk from the agent, one drop to each child.
    cw, gap, top = 140, 12, 214
    xs = [24 + i * (cw + gap) for i in range(len(MODULES))]
    mids = [x + cw / 2 for x in xs]
    trunk = (f"M360 158 V 186 M{mids[0]} 186 H {mids[-1]} "
             + " ".join(f"M{m} 186 V {top}" for m in mids))
    s.path(trunk, color=t["gold"], arrow=False, sw=2, dash=True)
    s.text(520, 178, "channels only", 12, fill=t["gold"], weight=700)
    # The children.
    for x, (ic, name, task, contents, egress, kind, base) in zip(xs, MODULES):
        cx = x + cw / 2
        sensitive = kind == "approve"
        s.rect(x, top, cw, 200, t["cell"], t["warn"] if sensitive else t["cellline"], rx=14,
               sw=2.5 if sensitive else 2)
        for j, ln in enumerate(task):
            s.text(cx, top + 26 + j * 17, ln, 12, fill=t["muted"], anchor="middle",
                   italic=True)
        icon(s, ic, cx, top + 74, 26, t["accent"])
        s.text(cx, top + 108, name, 13.5, weight=700, anchor="middle")
        for j, ln in enumerate(contents):
            s.text(cx, top + 127 + j * 17, ln, 12, fill=t["muted"], anchor="middle")
        if sensitive:
            s.text(cx, top + 147, "approved first by", 12, fill=t["warn"], anchor="middle",
                   weight=700)
            s.text(cx, top + 163, "parent or operator", 12, fill=t["warn"], anchor="middle",
                   weight=700)
        lines = [egress] if isinstance(egress, str) else egress
        for j, ln in enumerate(reversed(lines)):
            s.text(cx, top + 182 - j * 17, ln, 12, weight=700, anchor="middle",
                   fill={"none": t["muted"], "some": t["blue"], "approve": t["warn"]}[kind])
        # Forked from its warm template, below.
        s.line(cx, 440, cx, top + 200, sw=2)
        s.text(cx + 14, 431, "fork", 12, fill=t["muted"])
        s.rect(x, 440, cw, 44, t["box"], t["boxline"], rx=10)
        icon(s, "snow", x + 24, 462, 16, t["accent"])
        s.text(x + 40, 467, base, 12.5, weight=700)
    s.text(24, 508, "Signed, warm templates: a child forks from one in milliseconds "
           "(measured for CPython and Node.js),", 12.5, fill=t["muted"])
    s.text(24, 526, "and templates share their base runtime, so Python under data and "
           "documents is held once.", 12.5, fill=t["muted"])
    s.line(24, 542, 776, 542, color=t["boxline"], arrow=False, sw=1)
    s.text(24, 566, "How a template reaches the catalogue", 14, weight=700, fill=t["muted"])
    steps = [("lock", "rhizo proxy", "lockfile files only"),
             ("cube", "Builder cell", "its own domain"),
             ("key", "Operator", "reviews and signs"),
             ("shield", "Catalogue", "signed templates")]
    for i, (ic, name, sub) in enumerate(steps):
        x = 24 + i * 194
        last = i == len(steps) - 1
        s.rect(x, 578, 170, 62, t["cell"] if last else t["box"],
               t["cellline"] if last else t["boxline"], rx=12, sw=2 if last else 1.3)
        icon(s, ic, x + 26, 609, 20, t["accent"] if last else t["text"])
        s.text(x + 46, 605, name, 13.5, weight=700)
        s.text(x + 46, 624, sub, 12, fill=t["muted"])
        if not last:
            s.line(x + 170, 609, x + 194, 609, sw=2)
    s.text(24, 666, "Each child talks only to its agent, over a channel, with a budget carved "
           "from the agent's and never more egress;", 12.5, fill=t["muted"])
    s.text(24, 684, "what the browser reads stays in this agent's tree.", 12.5,
           fill=t["muted"])
    return s


for name, fn in [("hero", hero), ("travel", travel), ("walls", walls), ("memory", memory),
                 ("compare", compare),
                 ("architecture", arch), ("hostops", hostops),
                 ("snapshot-path", snapshot_path), ("security", security),
                 ("hierarchy", hierarchy), ("modules", modules)]:
    both(name, fn)
print("ok")
