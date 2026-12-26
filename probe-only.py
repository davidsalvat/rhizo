# <tree> <fixed|noopen|noundo>: only the tests of cut memory calls
import sys
r,v=sys.argv[1:]
def sub(p,a,b):
    s=open(r+p).read(); assert s.count(a)==1,(p,a,s.count(a)); open(r+p,'w').write(s.replace(a,b))
p=r+'/kernel/src/tests/smp.rs'; s=open(p).read(); i=s.index('pub(super) const ALL'); j=s.index('];',i)
n=[x for x,l in enumerate([l for l in s[i:j].split('\n') if 'ktest_case!' in l]) if 'a_cut_unmapping' in l][0]
p=r+'/kernel/src/tests.rs'; s=open(p).read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(p,'w').write(s[:i]+"    smp::ALL.split_at(%d).1.split_at(4).0,\n"%n+s[j:])
if v=='noopen': sub('/crates/rhizo-cell/src/threads.rs',"self.open != 0 && self.open != tid","false && self.open != tid")
if v=='noundo': sub('/kernel/src/cell/snapshot.rs',"    if live.cell.threads.open == 0 {","    if true {")
if v=='nogoon':
    sub('/kernel/src/cell/slice.rs',"        if live.cell.threads.open != 0 {","        if false {")
    sub('/kernel/src/cell/gang.rs',"        if self.live.cell.threads.open == tid {","        if false {")
if v=='second': sub('/kernel/src/cell/gang.rs',"            gang.clean.store(0, Ordering::SeqCst);\n","")
