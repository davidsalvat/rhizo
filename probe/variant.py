# Probe: another number of buffers at once, or the index shown at each.
import sys
p='crates/rhizo-virtio/src/lib.rs'
s=open(p).read()
v=sys.argv[1]
a='const TOLD_AT_ONCE: u16 = 16;'
assert s.count(a)==1
if v in ('b8','b32'):
    s=s.replace(a,a.replace('16;',v[1:]+';'))
elif v=='seen':
    for q in ('tx','rx'):
        a='''            self.%s.publish(&mut self.mem, &mut self.regs);
        }
'''%q
        assert s.count(a)==1
        s=s.replace(a,a[:-10]+'''        } else {
            self.regs.barrier();
            let at = self.%s.frame + AVAIL_AT + 2;
            self.mem.write_bytes(at, &self.%s.avail.to_le_bytes());
        }
'''%(q,q))
open(p,'w').write(s)
