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
