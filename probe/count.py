# Probe: frames of the card, and times it was told (exits of the VM), between
# two kills; the few of the control plane's socket among them.
p='crates/rhizo-virtio/src/lib.rs'
s=open(p).read()
a='''    fn send(&mut self, frame: &[u8]) -> bool {
'''
i=s.index('NetLink for VirtioNet'); j=s.index(a,i)+len(a)
s=s[:j]+'        COUNTS[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);\n'+s[j:]
a='        take(&self.frame[..n]);\n'
assert s.count(a)==1
s=s.replace(a,'        COUNTS[1].fetch_add(1, core::sync::atomic::Ordering::Relaxed);\n'+a)
s=s.replace('const HDR: usize','''/// Probe: frames sent and taken; times told of either queue.
pub static COUNTS: [core::sync::atomic::AtomicU64; 4] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 4];
const HDR: usize''',1)
i=s.index('    fn publish<R'); a='if flags & USED_F_NO_NOTIFY == 0 {\n'
j=s.index(a,i)+len(a)
s=s[:j]+'''            COUNTS[2 + self.index as usize % 2].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
'''+s[j:]
open(p,'w').write(s)
p='kernel/src/cell.rs'
s=open(p).read()
a='        let top = TOP.with(core::mem::take);\n'
assert s.count(a)==1
s=s.replace(a,a+'''        let n: [u64; 4] = core::array::from_fn(|i| rhizo_virtio::COUNTS[i].swap(0, Relaxed));
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
            "PROBE-A away: frames sent {} taken {}, told of received {} of sent {}", n[0], n[1], n[2], n[3]
        );
''')
open(p,'w').write(s)
