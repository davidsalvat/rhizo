# Probe: the filer writes from a buffer `off` bytes past a page, `chunk` at once.
import sys
off,chunk=sys.argv[1:]
p='cells/src/bin/filer.rs'; s=open(p).read()
def r(a,b):
    global s
    assert s.count(a)==1,a; s=s.replace(a,b)
r('const CHUNK: usize = 64 << 10;','const CHUNK: usize = %s;\nconst OFF: usize = %s;\n\n#[repr(align(4096))]\nstruct Buf([u8; CHUNK + 4096]);'%(chunk,off))
r('static mut BUF: [u8; CHUNK] = [0; CHUNK];','static mut BUF: Buf = Buf([0; CHUNK + 4096]);')
r('let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };','let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };\n    let buf = &mut buf.0[OFF..OFF + CHUNK];')
open(p,'w').write(s)
