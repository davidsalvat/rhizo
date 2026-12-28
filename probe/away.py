# Probe: what the kernel did in the longest times the CPU was away from a
# cell that wanted it. `fixed` also reads the clock after a turn of a
# transfer instead of before it.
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
fixed=len(sys.argv)>1 and sys.argv[1]=='fixed'
ed(T,[('''        let end = loop {
            let now = now_ns();
            match self.turn(stream, &mut from, now) {
                Ok(true) => break Ok(()),
                Ok(false) if now >= until_ns => return None,
''','''        let end = loop {
            let now = now_ns();
            let turned = self.turn(stream, &mut from, now);
            let after = now_ns();
            away::did(0, after - now, BYTES.swap(0, Ordering::Relaxed), CARD.swap(0, Ordering::Relaxed));
            match turned {
                Ok(true) => break Ok(()),
                Ok(false) if %s >= until_ns => return None,
'''%('after' if fixed else 'now')),
('''        self.wire_due = 0;
        self.poll_wire(now);
        let h = stream.socket;
''','''        self.wire_due = 0;
        self.poll_wire(now);
        CARD.store(now_ns() - now, Ordering::Relaxed);
        let h = stream.socket;
'''),
('''        let Some(n) = moved else {
            return Ok(true);
        };
''','''        let Some(n) = moved else {
            return Ok(true);
        };
        BYTES.store(n as u64, Ordering::Relaxed);
''')])
s=open(T).read(); s+='''
static BYTES: AtomicU64 = AtomicU64::new(0);
static CARD: AtomicU64 = AtomicU64::new(0);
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
# The host's side: many saves beside a spinner, a spinner alone as the base,
# and what the VMM's CPU thread waited for a CPU of its host.
ed('xtask/src/versus.rs',[("""    for &mib in &opts.sizes {
        let digest = match rhizo(opts, &guest, mib, Agent::C) {
""","""    for &mib in &opts.sizes {
        let dir = crate::target_dir().join("probe-away");
        if let Err(why) = files::away(opts.vmm, opts.accel, &control, mib, &dir) {
            eprintln!("PROBE failed: {why}");
        }
        std::process::exit(0);
        #[allow(unreachable_code)]
        let digest = match rhizo(opts, &guest, mib, Agent::C) {
""")])
F='xtask/src/versus/files.rs'
s=open(F).read()
a='3_000 + 150 * u32::from(mib)'
assert s.count(a)==1
s=s.replace(a,'6_000 + 60 * u32::from(mib)')
s+="""
/// Probe: the first save of a VM and seven more beside a spinner, and three
/// spinners alone.
pub fn away(vmm: Vmm, accel: Accel, kernel: &Path, mib: u16, dir: &Path) -> Result {
    let _ = std::fs::create_dir_all(dir);
    let options = run_options(accel, CPUS, MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, options, Stdio::null())?;
    let size = mib.to_string();
    for n in 0..11 {
        let agent = run(&mut vm, &[b"agent_state", size.as_bytes()], true)?;
        done(&mut vm, &Request::Output(agent))?;
        line(&mut vm, agent, &mut Vec::new(), "agent-ready ")?;
        done(&mut vm, &Request::Suspend(agent))?;
        vm.console.clear();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let over = stop.clone();
        let host = thread::spawn(move || {
            // What the thread waited in all, and the most in one look.
            let (first, mut last, mut most) = (delay(), delay(), 0);
            while !over.load(std::sync::atomic::Ordering::Relaxed) {
                thread::sleep(Duration::from_micros(300));
                let now = delay();
                most = most.max(now.saturating_sub(last));
                last = now;
            }
            (last.saturating_sub(first) / 1000, most / 1000)
        });
        let spinner = spin(&mut vm, mib)?;
        let alone = n % 4 == 3;
        if !alone {
            let t0 = Instant::now();
            save(&mut vm, vmm, agent, None)?;
            eprintln!("PROBE {n} save took {} us", t0.elapsed().as_micros());
        }
        let longest = longest_wait(&mut vm, spinner)?;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let (all, most) = host.join().expect("the sampler ends");
        forget(&mut vm, agent)?;
        let what = if alone { "alone" } else if n == 0 { "first" } else { "later" };
        eprintln!("PROBE {n} {what}: wait {longest} us; the VMM's CPU thread waited {all} us, {most} at once");
        let text = String::from_utf8_lossy(&std::mem::take(&mut vm.console)).into_owned();
        for l in text.lines().filter(|l| l.contains("PROBE-A away")).take(4) {
            eprintln!("PROBE {n} {what}: {l}");
        }
    }
    vm.shutdown();
    Ok(())
}

/// Probe: nanoseconds the newest thread `fc_vcpu 0` waited for a CPU.
fn delay() -> u64 {
    static OF: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let path = OF.get_or_init(|| {
        let mut found = std::path::PathBuf::from("/nowhere");
        for p in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            for t in std::fs::read_dir(p.path().join("task")).into_iter().flatten().flatten() {
                if std::fs::read_to_string(t.path().join("comm")).is_ok_and(|c| c.starts_with("fc_vcpu")) {
                    found = t.path().join("schedstat");
                }
            }
        }
        found
    });
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0)
}
"""
open(F,'w').write(s)

# `batch`: also one notification to the card per batch of frames.
if len(sys.argv)>1 and sys.argv[1]=='batch':
    ed(T,[('Ok(false) if now >= until_ns => return None,','Ok(false) if after >= until_ns => return None,')])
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

# Every build: the notifications of the card in a wait, their time, and the
# features the device offers.
V='crates/rhizo-virtio/src/lib.rs'
ed(V,[('''            t.notify(self.index);
''','''            // SAFETY: reads the cycle counter.
            let from = unsafe { core::arch::x86_64::_rdtsc() };
            t.notify(self.index);
            // SAFETY: as above.
            let took = unsafe { core::arch::x86_64::_rdtsc() } - from;
            TOLD[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            TOLD[1].fetch_add(took, core::sync::atomic::Ordering::Relaxed);
            TOLD[2].fetch_max(took, core::sync::atomic::Ordering::Relaxed);
'''),('''/// A virtio network card.
''','''/// Probe: notifications, their cycles, the longest; the features offered.
pub static TOLD: [core::sync::atomic::AtomicU64; 4] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 4];

/// A virtio network card.
'''),('''        let low = negotiate(&mut regs, F_MAC)?;
        let mac''','''        let low = negotiate(&mut regs, F_MAC)?;
        TOLD[3].store(regs.device_features(0).into(), core::sync::atomic::Ordering::Relaxed);
        let mac''')])
ed('kernel/src/cell.rs',[('''    static TOP: Global<[(u64, [[u64; 5]; 3]); 4]> = Global::new([(0, [[0; 5]; 3]); 4]);
''','''    static TOP: Global<[(u64, [[u64; 5]; 3], [u64; 3]); 4]> =
        Global::new([(0, [[0; 5]; 3], [0; 3]); 4]);
    use rhizo_virtio::TOLD;
'''),('''        LEFT.store(if wants''','''        TOLD[..3].iter().for_each(|v| v.store(0, Relaxed));
        LEFT.store(if wants'''),
('''core::array::from_fn(|i| NOW[k][i].load(Relaxed))));''','''core::array::from_fn(|i| NOW[k][i].load(Relaxed))), core::array::from_fn(|i| TOLD[i].load(Relaxed)));'''),
('''        for (away, [turn, sum, card]) in top {
''','''        let us = |c| crate::arch::timer::cycles_to_ns(c).unwrap_or(0) / 1000;
        for (away, [turn, sum, card], told) in top {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
                "PROBE-N away {} us: told the card {} times {} us (longest {}); features {:x}",
                away / 1000, told[0], us(told[1]), us(told[2]), TOLD[3].load(Relaxed)
            );
''')])
ed(F,[('''l.contains("PROBE-A away")).take(4)''','''l.contains("PROBE-A away") || l.contains("PROBE-N away")).take(8)''')])
