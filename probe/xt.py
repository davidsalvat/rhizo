# xt.py TREE: `xtask build` builds the bench kernel; `xtask bench` measures $KERNEL's cells only.
import sys,glob
t=sys.argv[1]; n=0
for p in glob.glob(t+'/xtask/src/lib.rs')+glob.glob(t+'/xtask/src/main.rs'):
    s=open(p).read(); a='build_kernel(Profile::from_args(rest), &[])'; n+=s.count(a)
    open(p,'w').write(s.replace(a,'build_kernel(Profile::from_args(rest), &["bench-cell"])'))
assert n==1,n
if len(sys.argv)>2:
    p=t+'/xtask/src/bench.rs'; s=open(p).read()
    def one(a,b):
        global s
        assert s.count(a)==1,(s.count(a),a); s=s.replace(a,b)
    one("                    spawn.push(c.spawn_ns as f64 / 1000.0);\n","""                    for l in out.output.lines().filter(|l| l.starts_with("rhizo-")) {
                        eprintln!("PROBE {} {l}", vmm.id());
                    }
                    eprintln!("PROBE {} end", vmm.id());
                    spawn.push(c.spawn_ns as f64 / 1000.0);
""")
    a='    let kernel = build_kernel(Profile::Release, &["bench-cell"])?;\n    let guest = Guest::Rhizo(kernel);\n'
    one(a,'    let kernel = std::path::PathBuf::from(std::env::var_os("KERNEL").unwrap());\n    let guest = Guest::Rhizo(kernel);\n')
    a="fn measure(opts: &Options) -> Result<Results> {\n"
    one(a,a+'    if std::env::var_os("KERNEL").is_some() {\n        let r = measure_cells(opts, &mut Vec::new(), &mut Vec::new());\n        eprintln!("{}", if r.is_ok() { "done" } else { "error" });\n        std::process::exit(0);\n    }\n')
    open(p,'w').write(s)
