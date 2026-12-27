import re,sys
p='kernel/src/cell/live.rs'; s=open(p).read(); v=sys.argv[1]
i=s.index('pub(super) struct Live {'); j=s.index('\n}\n',i)
body=s[i+len('pub(super) struct Live {\n'):j+1]
fields=[];cur=''
for l in body.splitlines(True):
  cur+=l
  m=re.match(r'    pub\(super\) (\w+):',l)
  if m: name=m.group(1)
  if m and l.rstrip().endswith(','): fields.append((name,cur));cur=''
assert not cur.strip(),cur
d=dict(fields)
hot='ready deadlines clean cpus last peak tag shares echo io_woken host_wake hold output fs abi frames'.split()
rest=[n for n,_ in fields if n not in hot and n!='cell']
order=(['cell'] if v=='v2' else [])+hot+rest+(['cell'] if v=='v1' else [])
assert sorted(order)==sorted(d),(set(d)^set(order))
s=s[:i]+'pub(super) struct Live {\n'+''.join(d[n] for n in order)+s[j+1:]
k=s.rindex('\n',0,i)+1
s=s[:k]+'#[repr(C)]\n'+s[k:]
open(p,'w').write(s); print(order)
