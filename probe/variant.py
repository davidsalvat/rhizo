# Probe: without the balloon that gives free memory back to the host, or without the checksum of a load.
import sys
def ed(p, a, b):
    s = open(p).read(); assert s.count(a) == 1, (p, s.count(a), a); open(p, 'w').write(s.replace(a, b))
v = sys.argv[1]
if v.endswith('nb'):
    p = 'xtask/src/vmm.rs'; s = open(p).read(); a = 'free_page_reporting\\": true'
    assert s.count(a) == 1; open(p, 'w').write(s.replace(a, a[:-4] + 'false'))
if v == 'loadsns':
    p = 'kernel/src/cell/load.rs'
    ed(p, 'self.sum = crc32c_on(self.sum, &bytes[..summed.min(bytes.len())]);', 'let _ = (summed, crc32c_on);')
    ed(p, 'Read::Coming if !pieces.end_in(*sum) =>', 'Read::Coming if false =>')
