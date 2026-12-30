# The shares after everything else a scheduler holds, whatever they take.
f = "crates/rhizo-sched/src/lib.rs"
s = open(f).read()
i = s.index("pub struct Scheduler<T, F = ()> {")
j = s.index("\n}\n", i)
body = s[i:j]
a = "    /// How entries share the CPUs (design D23 of `add-cell-hierarchy`).\n    share: F,\n"
assert body.count(a) == 1
body = body.replace(a, "") + "\n" + a.rstrip("\n")
s = s[:i] + "#[repr(C)]\n" + body + s[j:]
open(f, "w").write(s)
