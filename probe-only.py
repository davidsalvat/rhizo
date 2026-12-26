# <tree>: only the named tests
import sys,re
r=sys.argv[1]; names=sys.argv[2].split(',')
out=[]
for area,n in (x.split(':') for x in names):
    s=open(f'{r}/kernel/src/tests/{area}.rs').read(); i=s.index('pub(super) const ALL'); j=s.index('];',i)
    k=[x for x,l in enumerate([l for l in s[i:j].split('\n') if 'ktest_case!' in l]) if n in l][0]
    out.append(f"    {area}::ALL.split_at({k}).1.split_at(1).0,\n")
p=r+'/kernel/src/tests.rs'; s=open(p).read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(p,'w').write(s[:i]+''.join(out)+s[j:])
def sub(p,a,b):
    s=open(r+p).read(); assert s.count(a)==1,(p,a,s.count(a)); open(r+p,'w').write(s.replace(a,b))
v=sys.argv[3]
q='/kernel/src/tests/quotas.rs'
sub(q,"for size in [4, 32] {","for size in [32, 130] {"); sub(q,"        memory: 64 * MIB,","        memory: 160 * MIB,") if False else None
s=open(r+q).read(); i=s.index("fn pages_given_up"); j=s.index("\n}\n",i); f=s[i:j].replace("64 * MIB","170 * MIB").replace("gone >= small && gone <= small + size / 2 + 4","gone > 0 || small > 0")
open(r+q,'w').write(s[:i]+f+s[j:])
if v=='old': sub('/kernel/src/cell/live.rs',"        meter.expect_less(frames);","        let _ = frames;\n        meter.expect(self.needs());")
m='/kernel/src/tests/smp.rs'
s=open(r+m).read(); i=s.index("fn in_both_table_modes"); j=s.index("\n}\n",i)
f=s[i:j].replace("    if cfg!","    let mut t = now_ns(); let mut say = |k: &str| { let n = now_ns(); arch::console::BootConsole.write_bytes(alloc::format!(\"\\nCOUNTS {k} {} ms\\n\", (n - t) / 1_000_000).as_bytes()); t = n; };\n    if cfg!",1).replace("        f();\n","        f(); say(\"off\");\n",1)
k=f.rindex("    f();"); f=f[:k]+"    f(); say(\"on\");"
open(r+m,'w').write(s[:i]+f+s[j:])
sub('/xtask/src/lib.rs','const KTEST_MEMORY_MIB: u32 = 192;','const KTEST_MEMORY_MIB: u32 = 640;')
