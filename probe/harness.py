import sys
p=sys.argv[1]+'/xtask/src/bench.rs'; s=open(p).read()
def one(a,b):
    global s
    assert s.count(a)==1,(s.count(a),a); s=s.replace(a,b)
one("                    spawn.push(c.spawn_ns as f64 / 1000.0);\n","""                    for l in out.output.lines().filter(|l| l.starts_with("rhizo-")) {
                        eprintln!("PROBE {} {l}", vmm.id());
                    }
                    eprintln!("PROBE {} end", vmm.id());
                    spawn.push(c.spawn_ns as f64 / 1000.0);
""")
a="\n    measure_cells(opts, &mut metrics, &mut skipped)?;\n"
one(a,a+"    std::process::exit(0);\n")
open(p,'w').write(s)
