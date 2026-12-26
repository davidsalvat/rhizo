import sys
r=sys.argv[1]; v=sys.argv[2]
sys.argv=[sys.argv[0],r,'smp:beside_long_prints']
exec(open(r+'/probe-pick.py').read())
def sub(p,a,b,n=1):
    s=open(r+p).read(); assert s.count(a)==n,(p,a,s.count(a)); open(r+p,'w').write(s.replace(a,b))
m='/kernel/src/tests/smp.rs'
s=open(r+m).read(); i=s.index("fn a_cell_beside_long_prints"); j=s.index("\n}\n",i)
s=s[:i]+'''fn a_cell_beside_long_prints_gets_its_turns() {
    let say = |t: &str| arch::console::BootConsole.write_bytes(t.as_bytes());
    #[cfg(target_arch = "x86_64")]
    {
        let l = core::arch::x86_64::__cpuid_count(7, 0);
        say(&alloc::format!("\\nPROBE leaf7 ecx {:08x} edx {:08x} buslock {} ac {}\\n", l.ecx, l.edx, l.ecx >> 24 & 1, l.edx >> 30 & 1));
    }
    for round in 0..2 {
        for beside in ["none", "spin", "lock", "split"] {
            let mut host = Host::new();
            host.look_every(Some(1_000_000));
            let mut others = Vec::new();
            if beside != "none" {
                for _ in 0..2 { others.push(spawn(&mut host, "longcall", &[beside.as_bytes()])); }
            }
            let b0 = crate::arch::BUSLOCKS.load(core::sync::atomic::Ordering::Relaxed);
            let t = now_ns();
            let id = spawn(&mut host, "longcall", &[b"victim"]);
            host.run(|h| h.finished(id).is_some());
            let ms = (now_ns() - t) / 1_000_000;
            let traps = crate::arch::BUSLOCKS.load(core::sync::atomic::Ordering::Relaxed) - b0;
            say(&alloc::format!("PROBE {round} beside {beside}: {} | {ms} ms {traps} traps\\n", ended(&host, id).1.trim().replace('\\n', " | ")));
            for o in others { host.kill(o); }
        }
    }'''+s[j:]
open(r+m,'w').write(s)
p=r+'/kernel/src/arch/mod.rs'; s=open(p).read()+"\npub static BUSLOCKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);\n"; open(p,'w').write(s)
if v!='plain':
    sub('/kernel/src/arch/x86_64/cpu.rs',"        wrmsr(DEBUGCTL, 0);\n","        wrmsr(DEBUGCTL, if core::arch::x86_64::__cpuid_count(7, 0).ecx >> 24 & 1 == 1 { 4 } else { 0 });\n")
sub('/kernel/src/arch/x86_64/user.rs',"    if vector == 7 {","""    if vector == 1 {
        let dr6: u64;
        // SAFETY: reads and rearms the debug status register.
        unsafe { core::arch::asm!("mov {}, dr6", out(reg) dr6) };
        if dr6 & 0x800 == 0 {
            // SAFETY: as above.
            unsafe { core::arch::asm!("mov dr6, {}", in(reg) dr6 | 0x800) };
            crate::arch::BUSLOCKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            SLOW
            return Trap::Interrupt;
        }
    }
    if vector == 7 {""".replace("SLOW","let t = crate::cell::now_ns(); while crate::cell::now_ns() - t < 50_000 { core::hint::spin_loop(); }" if v=='slow' else ""))
p=r+'/cells/src/bin/longcall.rs'; s=open(p).read()
i=s.index("fn once(kind"); s=s[:i]+'''
/// Atomics without end, across two lines or in one.
fn atomics(at: usize) -> ! {
    #[repr(align(128))]
    struct Line([u8; 128]);
    let mut l = Line([0; 128]);
    let p = l.0.as_mut_ptr().wrapping_add(at);
    loop {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: eight bytes of `l`.
        unsafe { core::arch::asm!("lock add qword ptr [{}], 1", in(reg) p) };
        core::hint::black_box(p);
    }
}

struct Out;
impl core::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result { print(s.as_bytes()); Ok(()) }
}

fn victim() {
    const N: usize = 20_000;
    const MEM: usize = 64 << 20;
    let mem = map(0, MEM, READ_WRITE, 0);
    // SAFETY: fresh memory of this program.
    let mem = unsafe { core::slice::from_raw_parts_mut(mem as *mut u8, MEM) };
    mem.iter_mut().step_by(64).for_each(|b| *b = 1);
    let times = map(0, N * 8, READ_WRITE, 0);
    // SAFETY: as above.
    let times = unsafe { core::slice::from_raw_parts_mut(times as *mut u64, N) };
    let word = core::sync::atomic::AtomicU64::new(0);
    let mut x = 12345u64;
    for kind in ["registers", "calls", "atomics", "memory"] {
        let (start, mut n) = (now_ns(), 0);
        while n < N && now_ns() - start < 1_000_000_000 {
            let t = now_ns();
            for _ in 0..64 {
                match kind {
                    "registers" => { for _ in 0..16 { x = core::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1)); } }
                    "calls" => { syscall(nr::GETPID, [0; 6]); }
                    "atomics" => { word.fetch_add(1, core::sync::atomic::Ordering::SeqCst); }
                    _ => {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        x = x.wrapping_add(core::hint::black_box(mem[(x >> 33) as usize % MEM]) as u64);
                    }
                }
            }
            times[n] = now_ns() - t;
            n += 1;
        }
        let t = &mut times[..n];
        t.sort_unstable();
        let mut o = Out;
        use core::fmt::Write;
        let _ = writeln!(o, "{kind} n {n} p50 {} p99 {} max {}", t[n / 2], t[n * 99 / 100], t[n - 1]);
    }
}

'''+s[i:]
a="fn main() -> i32 {\n"; assert s.count(a)==1
s=s.replace(a,a+'    match arg(1) { Some(b"split") => atomics(61), Some(b"lock") => atomics(0), Some(b"spin") => loop { core::hint::spin_loop() }, Some(b"victim") => { victim(); return 0; } _ => {} }\n')
open(p,'w').write(s)
# how long one call that frees a whole file takes, by size and order of its blocks
sub('/xtask/src/lib.rs','const KTEST_MEMORY_MIB: u32 = 192;','const KTEST_MEMORY_MIB: u32 = 640;')
p=r+'/cells/src/bin/longcall.rs'; s=open(p).read()
s=s.replace("fn main() -> i32 {\n",'''fn free(mib: usize, scattered: bool, cut: bool) {
    const PAGE: usize = 4096;
    let buf = map(0, PAGE, READ_WRITE, 0);
    let n = mib << 8;
    let fd = open();
    for i in 0..n {
        let at = if scattered { i * 40503 % n } else { i };
        ok(nr::PWRITE64, [fd, buf, PAGE, at * PAGE, 0, 0]);
    }
    let (_, ns) = if cut {
        timed(call::FTRUNCATE, [fd, 0, 0, 0, 0, 0])
    } else {
        ok(call::UNLINKAT, [AT_FDCWD, PATH.as_ptr() as usize, 0, 0, 0, 0]);
        timed(nr::CLOSE, [fd, 0, 0, 0, 0, 0])
    };
    if cut {
        ok(call::UNLINKAT, [AT_FDCWD, PATH.as_ptr() as usize, 0, 0, 0, 0]);
        ok(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
    }
    use core::fmt::Write;
    let _ = writeln!(Out, "free {mib} MiB scattered {scattered} ftruncate {cut}: {ns} ns");
}

fn main() -> i32 {
    if arg(1) == Some(b"free") {
        for mib in [8, 64, 240, 8, 64, 240] { for (s, c) in [(false, false), (true, false), (true, true)] { free(mib, s, c); } }
        return 0;
    }
''',1)
open(p,'w').write(s)
s=open(r+m).read()
s=s.replace("    for round in 0..2 {\n        for beside in [",'''    let mut host = Host::new();
    let id = spawn(&mut host, "longcall", &[b"free"]);
    host.run(|h| h.finished(id).is_some());
    for l in ended(&host, id).1.lines() { say(&alloc::format!("PROBE {l}\\n")); }
    drop(host);
    for round in 0..2 {
        for beside in [''',1)
open(r+m,'w').write(s)
