# Every cell shares by weight, plain or not.
f = "kernel/src/cell/shares.rs"
s = open(f).read()
a = "    n.root_cap() == Some(u32::MAX) && n.weight() == WEIGHT_DEFAULT\n"
b = "    spec.weight == WEIGHT_DEFAULT && spec.cpu_max == u32::MAX && spec.cpus == 0\n"
c = "        true => alone(n) && n.weight() == WEIGHT_DEFAULT,\n"
for old, new in [(a, "    n.id() == u32::MAX && n.root_cap().is_some()\n"), (b, "    spec.weight == 0\n"), (c, "        true => alone(n) && n.weight() == 0,\n")]:
    assert s.count(old) == 1, old
    s = s.replace(old, new)
open(f, "w").write(s)
s = open(f).read()
for old, new in [("let enters = !self.by_weight && plain && left.is_some();", "let enters = !plain && plain && left.is_some();"), ("if !self.by_weight && joins.plain {", "if joins.enter == usize::MAX {")]:
    assert s.count(old) == 1, old
    s = s.replace(old, new)
open(f, "w").write(s)
