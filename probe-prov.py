import sys
r=sys.argv[1]
exec(open((sys.argv[3] if len(sys.argv)>3 else r)+'/probe-looks.py').read())
A='core::sync::atomic::'
ed('/kernel/src/cell/asks.rs',[
("PROBE[2].fetch_add(1, Ordering::Relaxed);","{ let n = PROBE[2].fetch_add(1, Ordering::Relaxed) as usize; if let Some(q) = REQ.get(n) { q.store((t / 100) as u32, Ordering::Relaxed); } }"),
("pub static WATCH:","pub static REQ: ["+A+"AtomicU32; 32768] = [const { "+A+"AtomicU32::new(0) }; 32768];\npub static TRIES: ["+A+"AtomicU64; 2] = [const { "+A+"AtomicU64::new(0) }; 2];\npub static WATCH:"),
])
p=r+'/kernel/src/cell.rs'; s=open(p).read(); s=s.replace("pub use asks::{LONG, PROBE};","pub use asks::{LONG, PROBE, REQ, TRIES};"); open(p,'w').write(s)
p=r+'/kernel/src/cell/host.rs'; s=open(p).read()
a="        loop {\n            core::hint::spin_loop();\n            let given = self.locked("
if a in s:
    s=s.replace(a,"        let (t1, mut tries) = (now_ns(), 0u64);\n        loop {\n            tries += 1;\n            core::hint::spin_loop();\n            let given = self.locked(")
    b="            match given {\n                Some(Some(live)) => return"
    assert s.count(b)==1
    s=s.replace(b,"            if given.is_some() {\n                super::asks::TRIES[0].fetch_add(tries, Ordering::Relaxed);\n                super::asks::TRIES[1].fetch_add(now_ns() - t1, Ordering::Relaxed);\n            }\n"+b)
a="    pub fn probe_waits("
s=s.replace(a,"""    pub fn probe_gap(&mut self) -> [u64; 2] {
        [false, true].map(|pause| {
            let t = now_ns();
            for _ in 0..100_000 {
                if pause { core::hint::spin_loop(); }
                let given = self.locked(|s| { let live = s.claimed.take(); let done = live.is_some() || running_on(s, u32::MAX) == 1 << 20; done.then_some(live) });
                assert!(core::hint::black_box(given).is_none());
            }
            (now_ns() - t) / 100
        })
    }

    #[cfg(feature = "ktest")]
"""+a,1)
open(p,'w').write(s)
p=r+'/kernel/src/tests/hierarchy.rs'; s=open(p).read()
s=s.replace('(b"yields", b"yields")]','(b"yields", b"yields"), (b"spin", b"split"), (b"flood", b"floodsplit"), (b"spin", b"many"), (b"flood", b"many")]')
s=s.replace('''        for _ in 0..crate::smp::count().max(2) - 2 { start(beside); }
        let (mut looks''','''        for _ in 0..crate::smp::count().max(2) - 2 { if beside == b"many" { for _ in 0..4 { start(b"flood"); } } else { start(beside); } }
        crate::cell::TRIES.iter().for_each(|t| t.store(0, Relaxed));
        let mut gap = [0; 2];
        let (mut looks''')
s=s.replace("if looks > 1 { h.probe_waits(id, &mut waits); }","if looks == 2 { gap = h.probe_gap(); } if looks > 1 { h.probe_waits(id, &mut waits); }")
s=s.replace('waits[n - 1] / 1000, n);\n','waits[n - 1] / 1000, n);\n        arch::console::BootConsole.write_bytes(line.as_bytes());\n        let line = alloc::format!("looks 5 gap: a take of the lock {} ps, with the pause {} ps; {} tries in {} ns\\n", gap[0], gap[1], crate::cell::TRIES[0].load(Relaxed), crate::cell::TRIES[1].load(Relaxed));\n',1)
s=s.replace('for role in [&b"flood"[..]] {\n        for _ in 0..5','for role in [&b"flood"[..], b"floodsplit", b"many"] {\n        for _ in 0..3')
s=s.replace('''            for _ in 0..crate::smp::count().max(2) - 1 {
                let id = spawn(&mut host, "asker", &[role]);''','''            let (role, each) = if role == b"many" { (&b"flood"[..], 4) } else { (role, 1) };
            for _ in 0..(crate::smp::count().max(2) - 1) * each {
                let id = spawn(&mut host, "asker", &[role]);''')
a='            let line = alloc::format!("looks {} wait'
assert s.count(a)==1
s=s.replace(a,'''            let mut q: alloc::vec::Vec<u32> = crate::cell::REQ.iter().take(p[2] as usize).map(|q| q.load(Relaxed)).collect();
            q.sort_unstable();
            let at = |of: usize| q.get(q.len() * of / 1000).map_or(0, |&q| q / 10);
            let line = alloc::format!("looks 5 {} x{each}: {} requests in 1 s, p50 {} us, p99 {} us, p99.9 {} us, longest {} us\\n", core::str::from_utf8(role).unwrap_or(""), p[2], at(500), at(990), at(999), p[1] / 1000);
            arch::console::BootConsole.write_bytes(line.as_bytes());
'''+a)
s=s.replace('"looks {} wait','"other {} wait').replace("take(p[4] as usize) {","take(0) {")
open(p,'w').write(s)
p=r+'/cells/src/bin/asker.rs'; s=open(p).read()
s=s.replace('        Some(b"flood") => flood(false),\n','        Some(b"flood") => flood(false),\n        Some(b"floodsplit") => flood(true),\n        Some(b"split") => loop { split() },\n')
s=s.replace("syscall(nr::GETRANDOM, [big as usize, 32 << 20, 0, 0, 0, 0]);","split();")
s=s.replace("fn flood(long: bool)",'''fn split() {
    #[repr(align(128))]
    struct Line([u8; 128]);
    let mut l = Line([0; 128]);
    let p = l.0.as_mut_ptr().wrapping_add(61);
    for _ in 0..200 {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: eight bytes of `l`, across two lines on purpose.
        unsafe { core::arch::asm!("lock add qword ptr [{}], 1", in(reg) p) };
        core::hint::black_box(p);
    }
}

fn flood(long: bool)''')
open(p,'w').write(s)
