# <tree> <variant>: narrows the tests and breaks one thing
import sys
r,v=sys.argv[1:]
def ed(p,a,b):
    s=open(r+p).read(); assert s.count(a)==1,(p,a); open(r+p,'w').write(s.replace(a,b))
f="    fork::ALL.split_at(14).0.split_at(13).1,\n"; b="    smp::ALL.split_at(16).0.split_at(15).1,\n"; l="    smp::ALL.split_at(15).0.split_at(14).1,\n"
t={'green':l+b+f,'copies':f,'nocut':b,'fromcall':b}[v]
s=open(r+'/kernel/src/tests.rs').read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(r+'/kernel/src/tests.rs','w').write(s[:i]+t+s[j:])
S='/kernel/src/cell/services.rs'; k="        claimed(cell) || now_ns().saturating_sub(taken) >= rhizo_sched::SLICE_NS\n"
if v=='copies': ed('/kernel/src/cell/snapshot.rs',"        live.cell.threads.copied();\n","")
if v=='nocut': ed(S,k,"        let _ = (cell, taken);\n        false\n")
if v=='fromcall':
    ed(S,k,"        let taken = taken.max(CALLED.load(Ordering::Relaxed));\n"+k)
    ed('/kernel/src/cell/slice.rs',"    let t0 = prof::syscall_start();\n","    let t0 = prof::syscall_start();\n    CALLED.store(now_ns(), Ordering::Relaxed);\n")
    p=r+'/kernel/src/cell/sched.rs'; s=open(p).read(); open(p,'w').write(s+"\n/// Probe: when the call began.\npub(super) static CALLED: AtomicU64 = AtomicU64::new(0);\n")
if v=='green':
    p=r+'/kernel/src/tests/smp.rs'; s=open(p).read(); s=s.replace('        "getrandom",\n        "mmap",\n','        "getrandom",\n        "getrandom",\n        "mmap",\n',1); open(p,'w').write(s)
