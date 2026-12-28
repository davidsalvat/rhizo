# Probe: one notification to the card per batch of frames.
import sys
def ed(p,rs):
    s=open(p).read()
    for a,b in rs:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(p,'w').write(s)
ed('crates/rhizo-hal/src/lib.rs',[('''    /// Hands the next received frame to `take`; `false` if none is waiting.
    fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool;
}

/// A link to an acc''','''    /// Hands the next received frame to `take`; `false` if none is waiting.
    fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool;
    /// Tells the card of what was sent and taken since.
    fn flush(&mut self) {}
}

/// A link to an acc''')])
V='crates/rhizo-virtio/src/lib.rs'
ed(V,[('''        self.tx.publish(&mut self.mem, &mut self.regs);
        true''','''        self.told[1] += 1;
        self.tell(1, 16);
        true'''),
    ('''        self.rx.publish(&mut self.mem, &mut self.regs);
        take(''','''        self.told[0] += 1;
        self.tell(0, 16);
        take('''),
    ('''impl<R: DeviceRegisters, M: PhysicalMemory> NetLink for VirtioNet<R, M> {
''','''impl<R: DeviceRegisters, M: PhysicalMemory> VirtioNet<R, M> {
    /// Shows the device what queue `q` offers, and notifies it once `n`
    /// buffers wait for that.
    fn tell(&mut self, q: usize, n: u16) {
        let queue = [&self.rx, &self.tx][q];
        if self.told[q] >= n {
            queue.publish(&mut self.mem, &mut self.regs);
            self.told[q] = 0;
        } else {
            self.regs.barrier();
            self.mem
                .write_bytes(queue.frame + AVAIL_AT + 2, &queue.avail.to_le_bytes());
        }
    }
}

impl<R: DeviceRegisters, M: PhysicalMemory> NetLink for VirtioNet<R, M> {
    fn flush(&mut self) {
        for q in 0..2 {
            if self.told[q] > 0 {
                self.tell(q, 1);
            }
        }
    }

'''),
    ('''pub struct VirtioNet<R, M> {
''','''pub struct VirtioNet<R, M> {
    /// Buffers offered to each queue since its last notification.
    told: [u16; 2],
''')])
ed(V,[('''            tx,
            frame: vec![0; FRAME_MAX],''','''            tx,
            told: [0; 2],
            frame: vec![0; FRAME_MAX],''')])
ed('crates/rhizo-net/src/wire.rs',[('''        let more = phy.left == 0;
''','''        let more = phy.left == 0;
        link.flush();
''')])

