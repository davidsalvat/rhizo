"""Orders `Live` as it lay before `output` moved to its front."""
import re
p = 'kernel/src/cell/live.rs'; s = open(p).read()
names = ('cell demand fs frames ready deadlines output parked abi short clean cpus last peak tag shares echo '
         'random io_woken host_wake hold').split()
head = 'pub(super) struct Live {\n'; i = s.index(head); j = s.index('\n}\n', i); f, cur = {}, ''
for l in s[i + len(head):j + 1].splitlines(True):
    cur += l
    m = re.match(r'    pub\(super\) (\w+):', l)
    if m: f[m[1]], cur = cur, ''
assert not cur.strip() and sorted(f) == sorted(names), set(f) ^ set(names)
k = s.rindex('\n', 0, i) + 1
open(p, 'w').write(s[:k] + '#[repr(C)]\n' + head + ''.join(f[n] for n in names) + s[j + 1:])
