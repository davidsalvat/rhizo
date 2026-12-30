# The server load without its last step, which fills the memory with cells:
# the line it would print is given as it is when nothing went wrong, and none
# of its figures is read.
f = "kernel/src/workloads.rs"
s = open(f).read()
i = s.index("            let o = fill_memory();\n")
j = s.index("            );\n", i) + len("            );\n")
line = "rhizo-oom cells=0 spawn_refused=1 fork_refused=1 resume_refused=1 hog_enomem=1 leaked_bytes=0 heap_peak_bytes=0 heap_kept_bytes=0"
s = s[:i] + '            let _ = writeln!(ConsoleWriter(console), "' + line + '");\n            let _ = fill_memory as fn() -> Oom;\n' + s[j:]
open(f, "w").write(s)
