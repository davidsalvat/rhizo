# order.py TREE cut|first|old: what runs before the agent in the bench's VM.
import sys,re
t,how=sys.argv[1:3]; p=t+'/kernel/src/cell/bench.rs'; s=open(p).read()
STOP="    if core::hint::black_box(true) {\n        return;\n    }\n"
i=s.index("    match agent_figures() {"); j=s.index("    let (idle, suspended) = density();"); agent=s[i:j]
def one(a,b):
    global s
    assert s.count(a)==1,(s.count(a),a); s=s.replace(a,b)
one("    benchmarks(console);\n    // Again in retired","    benchmarks(console);\n"+STOP+"    // Again in retired")
s=s.replace(agent,agent+STOP)
if how=='first':
    a='         switch_untagged_ns={untagged}"\n    );\n'; one(a,a+agent+STOP)
if how=='wire':
    a='         switch_untagged_ns={untagged}"\n    );\n'
    one(a,a+'''    for _ in 0..3 {
        if let Ok((rtt, rules, budget)) = wire_rtts() {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-wire tcp_rtt_ns={rtt} tcp_rtt_rules_ns={rules} tcp_rtt_budget_ns={budget}"
            );
        }
    }
'''+STOP)
if how=='sus':
    x=s.index("    let s = suspend_resume();"); y=s.index("    );\n",x)+len("    );\n"); snap=s[x:y]
    a='         switch_untagged_ns={untagged}"\n    );\n'; one(a,a+snap+STOP)
if how=='only':
    x=s.index("    let s = suspend_resume();"); y=s.index("    );\n",x)+len("    );\n"); snap=s[x:y]
    a='         switch_untagged_ns={untagged}"\n    );\n'; one(a,a+agent+snap+STOP)
if how=='old':
    def cut(a,b,new=''):
        global s
        x=s.index(a); y=s.index(b,x); s=s[:x]+new+s[y:]
    one("        switch_same_pointer_ns()\n","        0\n")
    one("    let opened = egress_opened();\n","    let opened = 0;\n")
    cut("    // What a poll of the card pays for accelerator","    let s = suspend_resume();")
    cut("    // The barrier between domains (design D9","    // Channels and handles (task 2.9")
    cut("    // The work of one report of a set number","    // Shared file views (task 3.5")
    cut("    // Volumes (task 3.4b","    // Before the figures below on purpose")
open(p,'w').write(s)

if how=='sus':
    p=t+'/kernel/src/cell/bench/cells.rs'; s=open(p).read()
    f=s.index('pub(super) fn suspend_resume()'); x=s.index('            if eager {\n',f); y=s.index('\n            }\n',x)+len('\n            }\n')
    s=s[:x]+'            samples[4].push(0);\n            samples[5].push(0);\n'+s[y:]
    i=s.index('    let mut out = [0u64; 8];\n',f)
    s=s[:i]+'''    {
        use core::fmt::Write;
        let mut console = crate::arch::console::BootConsole;
        let mut w = rhizo_hal::ConsoleWriter(&mut console);
        let _ = write!(w, "rhizo-sus");
        for (i, ns) in samples[0].iter().enumerate() {
            let _ = write!(w, " s{i}={ns}");
        }
        let _ = writeln!(w);
    }
'''+s[i:]
    open(p,'w').write(s)
