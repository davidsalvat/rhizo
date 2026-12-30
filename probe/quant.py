# The server load prints 39 quantiles of the wait for a CPU, 2.5 % apart.
f = "kernel/src/workloads.rs"
s = open(f).read()
a = "    let sys = &report.syscall_cycles;\n    let mut out = ConsoleWriter(console);\n"
assert s.count(a) == 1
s = s.replace(a, a + '''    let _ = write!(out, "rhizo-server-quantiles");
    for i in 1..40 { let _ = write!(out, " {}", q(&report.sched, i * 25_000)); }
    let _ = writeln!(out);
''')
open(f, "w").write(s)
