# 24 bytes more in the shares, which nothing reads.
f = "crates/rhizo-sched/src/fair.rs"
s = open(f).read()
a = "    longest: u64,\n    /// Set by every change"
assert s.count(a) == 1
s = s.replace(a, "    longest: u64,\n    #[allow(dead_code)]\n    pad: [u64; 3],\n    /// Set by every change")
a = "            longest: 0,\n            dirty: true,\n"
assert s.count(a) == 1
s = s.replace(a, "            longest: 0,\n            pad: [0; 3],\n            dirty: true,\n")
open(f, "w").write(s)
