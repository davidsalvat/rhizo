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
