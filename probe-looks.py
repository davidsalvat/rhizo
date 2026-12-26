# <tree>: a probe of one second of endless requests: the longest request and, in it, the wait for the asker
import sys
r=sys.argv[1]
def ed(p,prs):
    s=open(r+p).read()
    for a,b in prs:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(r+p,'w').write(s)
ed('/kernel/src/cell/asks.rs',[
("        if self.with_live(cell, |l| l.frames.charge(room)) != Some(true) {\n            return Err(ENOMEM);","        let t0 = now_ns();\n        let ok = self.with_live(cell, |l| l.frames.charge(room));\n        let t = now_ns() - t0;\n        PROBE[0].fetch_max(t, Ordering::Relaxed);\n        if t > 5_000_000 {\n            let at = WATCH[5].load(Ordering::Relaxed);\n            let n = PROBE[4].load(Ordering::Relaxed) as usize;\n            if let Some(l) = LONG.get(n) {\n                l[0].store(t, Ordering::Relaxed);\n                for (i, j) in [(1, 1), (3, 3), (4, 4)] {\n                    l[i].store(WATCH[j].load(Ordering::Relaxed).saturating_sub(at), Ordering::Relaxed);\n                }\n                l[2].store(WATCH[2].load(Ordering::Relaxed), Ordering::Relaxed);\n            }\n        }\n        if ok != Some(true) {\n            return Err(ENOMEM);"),
("                Ok((id, request)) => match self.answer(&asked, id, &request) {","                Ok((id, request)) => match { let t0 = now_ns(); let a = self.answer(&asked, id, &request); let t = now_ns() - t0; PROBE[1].fetch_max(t, Ordering::Relaxed); PROBE[2].fetch_add(1, Ordering::Relaxed); PROBE[3].fetch_add(t, Ordering::Relaxed); PROBE[4].fetch_add(u64::from(t > 5_000_000), Ordering::Relaxed); a } {"),
("const SERVE_NS: u64","pub static WATCH: [core::sync::atomic::AtomicU64; 6] = [const { core::sync::atomic::AtomicU64::new(0) }; 6];\npub static LONG: [[core::sync::atomic::AtomicU64; 5]; 6] = [const { [const { core::sync::atomic::AtomicU64::new(0) }; 5] }; 6];\npub static PROBE: [core::sync::atomic::AtomicU64; 5] = [const { core::sync::atomic::AtomicU64::new(0) }; 5];\nconst SERVE_NS: u64"),
])
# what the claimed cell's CPU did meanwhile
ed('/kernel/src/cell/slice.rs',[
("            live.clean |= flushed_on(cpu);\n            match trap {","            live.clean |= flushed_on(cpu);\n            {\n                use core::sync::atomic::Ordering::Relaxed;\n                let w = &super::asks::WATCH;\n                if w[0].load(Relaxed) == u64::from(live.cell.id) + 1 {\n                    let now = now_ns();\n                    let _ = w[1].compare_exchange(0, now, Relaxed, Relaxed);\n                    w[2].fetch_add(1, Relaxed);\n                    if let Trap::Interrupt = trap {\n                        let _ = w[3].compare_exchange(0, now, Relaxed, Relaxed);\n                    }\n                }\n            }\n            match trap {"),
])
ed('/kernel/src/cell/sched.rs',[
("                    s.claimed = Some(live);","                    let _ = super::asks::WATCH[4].compare_exchange(0, now_ns(), Ordering::Relaxed, Ordering::Relaxed);\n                    s.claimed = Some(live);"),
])
ed('/kernel/src/cell/host.rs',[
("                CLAIM.store(id, Ordering::Relaxed);\n            }","                let w = &super::asks::WATCH;\n                w[1..].iter().for_each(|x| x.store(0, Ordering::Relaxed));\n                w[5].store(now_ns(), Ordering::Relaxed);\n                w[0].store(u64::from(id) + 1, Ordering::Relaxed);\n                CLAIM.store(id, Ordering::Relaxed);\n            }"),
])
s=open(r+'/kernel/src/cell.rs').read(); s+="\n#[cfg(feature = \"ktest\")]\npub use asks::{LONG, PROBE};\n"; open(r+'/kernel/src/cell.rs','w').write(s)
s=open(r+'/kernel/src/tests/hierarchy.rs').read(); i=s.index("fn endless_requests_do_not_hold_the_host() {\n"); j=s.index("\n}\n",i)
s=s[:i]+'''fn endless_requests_do_not_hold_the_host() {
    use core::sync::atomic::Ordering::Relaxed;
    for (what, beside) in [(&b"spin"[..], &b""[..]), (b"spin", b"yields"), (b"spin", b"flood"), (b"flood", b"flood"), (b"yields", b"yields")] {
        let mut host = Host::new();
        let mut start = |what: &[u8]| match what {
            b"" => 0,
            b"spin" => spawn(&mut host, "spin", &[]),
            b"yields" => spawn(&mut host, "yielder", &[b"getpid", b"4000000000"]),
            _ => { let a = spawn(&mut host, "asker", &[what]); host.grant_kernel(a, rhizo_control::cell::kernel::ALL).expect("kernel endpoint"); a }
        };
        let id = start(what);
        for _ in 0..crate::smp::count().max(2) - 2 { start(beside); }
        let (mut looks, mut waits) = (0, alloc::vec::Vec::new());
        host.look_every(Some(1_000_000));
        let end = crate::cell::now_ns() + 3_000_000_000;
        host.run(|h| { looks += 1; if looks > 1 { h.probe_waits(id, &mut waits); } waits.len() >= 1000 || crate::cell::now_ns() > end });
        waits.sort_unstable();
        let n = waits.len().max(1); waits.resize(n, 0);
        let line = alloc::format!("looks 5 take {:?} beside {:?}: median {} us, p99 {} us, longest {} us, {}\\n", core::str::from_utf8(what), core::str::from_utf8(beside), waits[n / 2] / 1000, waits[n * 99 / 100] / 1000, waits[n - 1] / 1000, n);
        arch::console::BootConsole.write_bytes(line.as_bytes());
    }
    for role in [&b"flood"[..]] {
        for _ in 0..5 {
            let mut host = Host::new();
            for _ in 0..crate::smp::count().max(2) - 1 {
                let id = spawn(&mut host, "asker", &[role]);
                host.grant_kernel(id, rhizo_control::cell::kernel::ALL).expect("kernel endpoint");
            }
            host.run_until(crate::cell::now_ns() + 200_000_000, |_| false);
            crate::cell::PROBE.iter().for_each(|p| p.store(0, Relaxed));
            host.run_until(crate::cell::now_ns() + 1_000_000_000, |_| false);
            let p = [0, 1, 2, 3, 4].map(|i| crate::cell::PROBE[i].load(Relaxed));
            let line = alloc::format!("looks {} wait {} us request {} us of {}, mean {} us, over 5 ms {}\\n", role.len(), p[0] / 1000, p[1] / 1000, p[2], p[3] / p[2].max(1) / 1000, p[4]);
            arch::console::BootConsole.write_bytes(line.as_bytes());
            for l in crate::cell::LONG.iter().take(p[4] as usize) {
                let l = [0, 1, 2, 3, 4].map(|i| l[i].load(Relaxed) / if i == 2 { 1 } else { 1000 });
                let line = alloc::format!("looks long: {} us; first trap {} us, {} traps, first interrupt {} us, back {} us\\n", l[0], l[1], l[2], l[3], l[4]);
                arch::console::BootConsole.write_bytes(line.as_bytes());
            }
        }
    }'''+s[j:]
open(r+'/kernel/src/tests/hierarchy.rs','w').write(s)
ed('/cells/src/bin/asker.rs',[('        Some(b"flood") => flood(),\n','        Some(b"flood") => flood(false),\n        Some(b"floodlong") => flood(true),\n'),
("fn flood() -> i32 {","fn flood(long: bool) -> i32 {"),
("        send_fds(k as usize, &frame, &[]);\n    }\n}\n\nfn denied","        send_fds(k as usize, &frame, &[]);\n        if long {\n            syscall(nr::GETRANDOM, [big as usize, 32 << 20, 0, 0, 0, 0]);\n        }\n    }\n}\n\nfn denied"),
("    let k = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR | O_NONBLOCK, 0, 0, 0]);\n    check(k >= 0, \"open the kernel endpoint\");\n    // A channel it never","    let big = syscall(nr::MMAP, [0, 32 << 20, 3, 0x22, usize::MAX, 0]);\n    let k = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR | O_NONBLOCK, 0, 0, 0]);\n    check(k >= 0, \"open the kernel endpoint\");\n    // A channel it never")])
s=open(r+'/kernel/src/tests/hierarchy.rs').read(); t=s[s.index("ALL: &"):]; t=t[:t.index("];")]
names=[l for l in t.split('\n') if 'ktest_case!' in l]; k=[i for i,l in enumerate(names) if 'endless_requests' in l][0]
p=r+'/kernel/src/tests.rs'; s=open(p).read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(p,'w').write(s[:i]+"    hierarchy::ALL.split_at(%d).0.split_at(%d).1,\n"%(k+1,k)+s[j:])

p=r+'/kernel/src/cell/host.rs'; s=open(p).read(); a="    fn take(&mut self, id: u32, tables: bool)"; assert s.count(a)==1
open(p,'w').write(s.replace(a,"""    #[cfg(feature = "ktest")]
    pub fn probe_waits(&mut self, id: u32, waits: &mut Vec<u64>) {
        for _ in 0..100 {
            let next = now_ns() + 50_000;
            while now_ns() < next { core::hint::spin_loop(); }
            if self.locked(|s| running_on(s, id)) != 0 {
                let t0 = now_ns();
                self.with_live(id, |_| ()).expect("spins");
                waits.push(now_ns() - t0);
            }
        }
    }

"""+a))
