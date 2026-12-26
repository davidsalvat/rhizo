import sys,os
os.chdir(sys.argv[1]); add=open(sys.argv[2]).read()
p='kernel/src/cell/bench/cells.rs'; s=open(p).read(); open(p,'w').write(s+add)
p='kernel/src/cell/bench.rs'; s=open(p).read()
a='        let (serial, parallel, wake, calls_serial, calls_parallel) = multi_core();\n'; assert s.count(a)==1
open(p,'w').write(s.replace(a,'        wake_costs(console);\n'+a))
p='xtask/src/bench.rs'; s=open(p).read()
a='fn parse_smp_line(output: &str) -> Option<SmpLine> {\n'; assert s.count(a)==1
open(p,'w').write(s.replace(a,a+'    for l in output.lines().filter(|l| l.starts_with("ZZW ")) {\n        eprintln!("{l}");\n    }\n'))
p='cells/src/bin/sleeper.rs'; s=open(p).read()
a='    let start = now_ns();\n    sleep_ns(ns);\n'; assert s.count(a)==1
s=s.replace(a,'''    if arg(2) == Some(b"gain") {
        const EVERY: u64 = 50_000_000;
        let busy = ns / 1000;
        for _ in 0..20 {
            let due = (now_ns() / EVERY + 1) * EVERY;
            rhizo_cells::sleep_until(due);
            let start = now_ns();
            while now_ns() - start < busy {}
            let mut us = (now_ns() - due) / 1000;
            let mut out = [b'0'; 8];
            for d in out.iter_mut().rev() {
                *d = b'0' + (us % 10) as u8;
                us /= 10;
            }
            print(&out);
        }
        return 0;
    }
'''+a)
open(p,'w').write(s)
open('kernel/src/smp.rs','a').write("""
/// Measurement only: takes whose look made several cells runnable.
pub static TOGETHER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
""")
p='kernel/src/cell/sched.rs'; s=open(p).read()
a='        for _ in 1..due.min('
if a in s:
    s=s.replace(a,'        crate::smp::TOGETHER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);\n'+a)
    open(p,'w').write(s)
