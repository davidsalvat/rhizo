import sys,os
os.chdir(sys.argv[1]); add=open(sys.argv[2]).read()
p='kernel/src/cell/bench/cells.rs'; s=open(p).read(); open(p,'w').write(s+add)
p='kernel/src/cell/bench.rs'; s=open(p).read()
a='        let (serial, parallel, wake, calls_serial, calls_parallel) = multi_core();\n'; assert s.count(a)==1
open(p,'w').write(s.replace(a,'        wake_costs(console);\n'+a))
p='xtask/src/bench.rs'; s=open(p).read()
a='fn parse_smp_line(output: &str) -> Option<SmpLine> {\n'; assert s.count(a)==1
open(p,'w').write(s.replace(a,a+'    for l in output.lines().filter(|l| l.starts_with("ZZW ")) {\n        eprintln!("{l}");\n    }\n'))
