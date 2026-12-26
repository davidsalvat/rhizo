# <tree> <fixed|base>: only the new test in the kernel's list; base undoes the change
import sys,re
r,v=sys.argv[1:]
p=r+'/kernel/src/tests/signals.rs'; s=open(p).read(); i=s.index('pub(super) const ALL'); j=s.index('];',i)
k=[l for l in s[i:j].split('\n') if 'ktest_case!' in l]; n=[x for x,l in enumerate(k) if 'a_handler_reads' in l][0]
p=r+'/kernel/src/tests.rs'; s=open(p).read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(p,'w').write(s[:i]+"    signals::ALL.split_at(%d).1,\n"%n+s[j:])
if v=='base':
    p=r+'/kernel/src/cell/signals.rs'; s=open(p).read(); a="if !user::TLB_FLUSH_IS_BROADCAST && (tlb"; assert a in s
    open(p,'w').write(s.replace(a,"if false && (tlb"))
