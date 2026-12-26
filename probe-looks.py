# <tree>: a probe of one second of endless requests: the longest request and, in it, the wait for the asker
import sys
r=sys.argv[1]
def ed(p,prs):
    s=open(r+p).read()
    for a,b in prs:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(r+p,'w').write(s)
ed('/kernel/src/cell/asks.rs',[
("        if self.with_live(cell, |l| l.frames.charge(room)) != Some(true) {\n            return Err(ENOMEM);","        let t0 = now_ns();\n        let ok = self.with_live(cell, |l| l.frames.charge(room));\n        PROBE[0].fetch_max(now_ns() - t0, Ordering::Relaxed);\n        if ok != Some(true) {\n            return Err(ENOMEM);"),
("                Ok((id, request)) => match self.answer(&asked, id, &request) {","                Ok((id, request)) => match { let t0 = now_ns(); let a = self.answer(&asked, id, &request); let t = now_ns() - t0; PROBE[1].fetch_max(t, Ordering::Relaxed); PROBE[2].fetch_add(1, Ordering::Relaxed); PROBE[3].fetch_add(t, Ordering::Relaxed); PROBE[4].fetch_add(u64::from(t > 5_000_000), Ordering::Relaxed); a } {"),
("const SERVE_NS: u64","pub static PROBE: [core::sync::atomic::AtomicU64; 5] = [const { core::sync::atomic::AtomicU64::new(0) }; 5];\nconst SERVE_NS: u64"),
])
s=open(r+'/kernel/src/cell.rs').read(); s+="\n#[cfg(feature = \"ktest\")]\npub use asks::PROBE;\n"; open(r+'/kernel/src/cell.rs','w').write(s)
s=open(r+'/kernel/src/tests/hierarchy.rs').read(); i=s.index("fn endless_requests_do_not_hold_the_host() {\n"); j=s.index("\n}\n",i)
s=s[:i]+'''fn endless_requests_do_not_hold_the_host() {
    use core::sync::atomic::Ordering::Relaxed;
    for role in [&b"flood"[..], b"floodlong"] {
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
