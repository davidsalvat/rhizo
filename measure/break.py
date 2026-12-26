import sys
def ed(p, a, b):
    s = open(p).read()
    assert s.count(a) == 1, (p, s.count(a))
    open(p, "w").write(s.replace(a, b))
if sys.argv[1] == "late-free":
    # A freed frame is set aside again after the frames lock is let go.
    ed("kernel/src/cell/frames.rs", "        drop_ref(phys, size, back);\n",
       "        let mut told = None;\n        drop_ref(phys, size, |freed| told = Some(freed));\n        if let Some(freed) = told {\n            back(freed);\n        }\n")
else:
    # A frame leaves what is set aside before the frames lock is taken.
    ed("kernel/src/memory.rs", "pub fn alloc_set_aside(count: usize, aside: &AtomicU64, keep: bool) -> Option<u64> {\n    with_frames(",
       "pub fn alloc_set_aside(count: usize, aside: &AtomicU64, keep: bool) -> Option<u64> {\n    aside.fetch_sub(count as u64, Ordering::Relaxed);\n    let got = with_frames(")
    s = open("kernel/src/memory.rs").read()
    a = s.index("    let got = with_frames(")
    t = s[a:].replace("        aside.fetch_sub(count as u64, Ordering::Relaxed);\n        Some(phys)\n    })\n    .flatten()\n}",
        "        Some(phys)\n    })\n    .flatten();\n    if got.is_none() {\n        aside.fetch_add(count as u64, Ordering::Relaxed);\n    }\n    got\n}", 1)
    assert t != s[a:]
    open("kernel/src/memory.rs", "w").write(s[:a] + t)
