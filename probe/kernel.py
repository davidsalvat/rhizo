# Probe: what the kernel did in the longest times the CPU was away from a
# cell that wanted it.
import sys
def ed(p,rs):
    s=open(p).read()
    for a,b in rs:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(p,'w').write(s)
S='kernel/src/cell/slice.rs'
ed(S,[('''                user::enter_user(live.cell.root, live.tag, flush, live.cell.regs_mut())
''','''                super::away::enters();
                user::enter_user(live.cell.root, live.tag, flush, live.cell.regs_mut())
'''),('''            live.clean |= flushed_on(cpu);
            match trap {
                Trap::Syscall => {
                    let (outcome''','''            super::away::left(matches!(trap, Trap::Interrupt));
            live.clean |= flushed_on(cpu);
            match trap {
                Trap::Syscall => {
                    let (outcome''')])
open('kernel/src/cell.rs','a').write('''
pub(crate) mod away {
    //! Probe, on one CPU.
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
    const Z: AtomicU64 = AtomicU64::new(0);
    /// When a cell that wants the CPU left it.
    static LEFT: AtomicU64 = Z;
    /// Per kind: how many, their time, the longest, its bytes, its time on
    /// the card. 0: turns of a transfer; 1: steps of the sum; 2: the card
    /// polled outside them.
    static NOW: [[AtomicU64; 5]; 3] = [const { [const { AtomicU64::new(0) }; 5] }; 3];
    static TOP: Global<[(u64, [[u64; 5]; 3]); 4]> = Global::new([(0, [[0; 5]; 3]); 4]);

    pub fn left(wants: bool) {
        for k in &NOW {
            k.iter().for_each(|v| v.store(0, Relaxed));
        }
        LEFT.store(if wants { now_ns() } else { 0 }, Relaxed);
    }
    pub fn enters() {
        let left = LEFT.swap(0, Relaxed);
        if left == 0 {
            return;
        }
        let away = now_ns() - left;
        TOP.with(|t| {
            if away > t[3].0 {
                t[3] = (away, core::array::from_fn(|k| core::array::from_fn(|i| NOW[k][i].load(Relaxed))));
                t.sort_unstable_by_key(|t| core::cmp::Reverse(t.0));
            }
        });
    }
    pub fn did(k: usize, ns: u64, bytes: u64, card: u64) {
        let n = &NOW[k];
        n[0].fetch_add(1, Relaxed);
        n[1].fetch_add(ns, Relaxed);
        if ns > n[2].load(Relaxed) {
            n[2].store(ns, Relaxed);
            n[3].store(bytes, Relaxed);
            n[4].store(card, Relaxed);
        }
    }
    pub fn say() {
        use core::fmt::Write;
        let top = TOP.with(core::mem::take);
        for (away, [turn, sum, card]) in top {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
                "PROBE-A away {} us: {} turns {} us (longest {}: {} bytes, card {}), {} sums {} us (longest {}), card {} times {} us (longest {})",
                away / 1000, turn[0], turn[1] / 1000, turn[2] / 1000, turn[3], turn[4] / 1000,
                sum[0], sum[1] / 1000, sum[2] / 1000, card[0], card[1] / 1000, card[2] / 1000
            );
        }
    }
}
''')
T='kernel/src/cell/transfer.rs'
ed(T,[('match self.turn(stream, &mut from, now) {','match self.timed(stream, &mut from, now) {'),
('''        self.wire_due = 0;
        self.poll_wire(now);
        let ''','''        self.wire_due = 0;
        self.poll_wire(now);
        CARD.store(now_ns() - now, Ordering::Relaxed);
        let ''')])
s=open(T).read(); s+='''
static CARD: AtomicU64 = AtomicU64::new(0);

impl Host {
    /// Probe: a turn, and what it took.
    fn timed(
        &mut self,
        stream: &mut Stream,
        from: &mut Option<(&mut saves::Saved, Option<&Snapshot>)>,
        now: u64,
    ) -> Result<bool, Transfer> {
        let before = stream.moving;
        let turned = self.turn(stream, from, now);
        let bytes = stream.moving.saturating_sub(before) as u64;
        away::did(0, now_ns() - now, bytes, CARD.swap(0, Ordering::Relaxed));
        turned
    }
}
'''; open(T,'w').write(s)
ed('kernel/src/cell/saves.rs',[('''            let sum = (self.file).sum(of, &DirectMap, crate::arch::mem::crc32c_on, STEP);
''','''            let from = now_ns();
            let sum = (self.file).sum(of, &DirectMap, crate::arch::mem::crc32c_on, STEP);
            away::did(1, now_ns() - from, 0, 0);
''')])
s=open('kernel/src/cell/host.rs').read()
a='''        loop {
            self.poll_wire(now_ns());
            match take(&self.shared, 0, false) {'''
assert s.count(a)==1
s=s.replace(a,'''        loop {
            let from = now_ns();
            self.poll_wire(from);
            away::did(2, now_ns() - from, 0, 0);
            match take(&self.shared, 0, false) {''')
open('kernel/src/cell/host.rs','w').write(s)
ed('kernel/src/control.rs',[('''        let outcome = request.and_then(|request| self.execute(id, request));
''','''        if matches!(request, Ok(Request::Kill(_))) {
            cell::away::say();
        }
        let outcome = request.and_then(|request| self.execute(id, request));
''')])
