# PROBE: argv: tree. Adds copies at 1/10/100 (ours) and the Firecracker side.
import sys, os, shutil
t = sys.argv[1]; here = os.path.dirname(os.path.abspath(__file__))
def sub(p, *prs):
    p = os.path.join(t, p); s = open(p).read()
    for a, b in prs:
        assert s.count(a) == 1, (p, s.count(a), a[:80]); s = s.replace(a, b)
    open(p, 'w').write(s)
w = 'kernel/src/cell/bench/workloads.rs'
sub(w, ("    let free = memory::free_bytes();\n    for _ in 0..10 {", '''    if cfg!(feature = "bun") {
        use core::fmt::Write;
        let mut c = crate::arch::console::BootConsole;
        let mut out = rhizo_hal::ConsoleWriter(&mut c);
        // One copy left waiting: does it keep writing? In ms since its answer.
        host.run(|_| false);
        let free = memory::free_bytes();
        let id = host.spawn_from_template(template, true, false).expect("fork");
        host.run_to_pause(id, answer, Pause::Waits).expect("one");
        let t0 = now_ns();
        for ms in [0u64, 100, 500, 1000, 2000, 5000, 10000] {
            let end = t0 + ms * 1_000_000;
            while now_ns() < end { host.run_until(end, |_| false); }
            let _ = writeln!(out, "PROBE idle_ms={ms} took_kib={}", (free - memory::free_bytes()) >> 10);
        }
        assert!(host.kill(id));
        host.run_until(now_ns() + 1_000_000, |_| false);
        for n in [1u64, 10, 100, 10, 100] {
            host.finished.clear();
            let free = memory::free_bytes();
            let t0 = bench_clock();
            let mut ids = Vec::new();
            for _ in 0..n {
                let id = host.spawn_from_template(template, true, false).expect("fork");
                host.run_to_pause(id, answer, Pause::Waits).unwrap_or_else(|why| panic!("{why}"));
                ids.push(id);
            }
            let took = ns(t0, bench_clock());
            let now = free - memory::free_bytes();
            let end = now_ns() + 10_000_000_000;
            while now_ns() < end { host.run_until(end, |_| false); }
            let _ = writeln!(out, "PROBE n={n} answered_us={} kib_per_copy={} after_10s={}", took / 1000,
                (now >> 10) / n, ((free - memory::free_bytes()) >> 10) / n);
            for id in ids { assert!(host.kill(id)); }
            host.run_until(now_ns() + 1_000_000, |_| false);
        }
        for _ in 0..3 {
            let f = super::fork_and_templates();
            let _ = writeln!(out, "PROBE fork_ns={} fork_touch_ns={}", f[0], f[1]);
        }
    }
    let free = memory::free_bytes();
    for _ in 0..10 {'''))
b = 'xtask/src/bench.rs'
sub(b, ('''    unavailable: crate::bun_unavailable_reason,
    memory_mib: crate::NODE_MEMORY_MIB,''', '''    unavailable: crate::bun_unavailable_reason,
    memory_mib: 2048,'''),
    ("            match (rt.parse)(&out.output) {", '''            for l in out.output.lines().filter(|l| l.contains("PROBE")) {
                println!("{} {l}", vmm.id());
            }
            for m in &out.marks {
                println!("{} PROBE mark {} pss={:?}", vmm.id(), m.name, m.pss_bytes);
            }
            match (rt.parse)(&out.output) {'''))
if os.environ.get("NORULE"):
    sub('crates/rhizo-mm/src/cow.rs', ("let promoted = copies + 1 == PROMOTE\n", "let promoted = false && copies + 1 == PROMOTE\n"))
shutil.copy(here + '/linux_bun.c', t + '/bench/host/linux_bun.c')
sub('xtask/src/compare.rs', ("        std::hint::spin_loop();\n    }\n    Err(\"Firecracker's API socket", "        std::thread::sleep(Duration::from_micros(100));\n    }\n    Err(\"Firecracker's API socket"), ("fn static_init(", "pub(crate) fn static_init("))
v = 'xtask/src/versus.rs'
sub(v, ("pub fn cmd(opts: &Options) -> Result {\n", '''pub fn cmd(opts: &Options) -> Result {
    if std::env::var_os("PROBE_BUN").is_some() {
        return probe_bun();
    }
'''))
open(os.path.join(t, v), 'a').write('''
fn probe_bun() -> Result {
    let dir = std::env::temp_dir().join(format!("rhizo-pb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let _ = crate::build_cells()?;
    let root = &crate::dynamic::roots()[3];
    let mut files = Vec::new();
    compare::collect(root, "", &mut files)?;
    println!("PROBE files {:?}", files.iter().map(|f| (&f.0, f.1.len())).collect::<Vec<_>>());
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    let init = std::fs::read(compare::static_init("linux_bun", &dir)?).map_err(|e| e.to_string())?;
    let initrd = dir.join("initrd.cpio");
    std::fs::write(&initrd, refguest::initramfs_with(&init, &entries)).map_err(|e| e.to_string())?;
    let (binary, kernel) = (tools::firecracker()?, tools::reference_kernel()?);
    let config = format!(
        "{{\\"boot-source\\": {{\\"kernel_image_path\\": {:?}, \\"boot_args\\": {:?}, \\"initrd_path\\": {:?}}}, \\"drives\\": [], \\"machine-config\\": {{\\"vcpu_count\\": 1, \\"mem_size_mib\\": 512}}}}",
        kernel.display().to_string(), vmm::linux_cmdline(Vmm::Firecracker), initrd.display().to_string());
    let t0 = Instant::now();
    let mut vm = Fc::boot(&binary, &dir, &config, 0)?;
    vm.wait("warm")?;
    println!("PROBE fc cold_to_warm_us={:.0}", micros(t0));
    vm.stdin.write_all(b"s\n").and_then(|()| vm.stdin.flush()).map_err(|e| e.to_string())?;
    vm.wait("stopped")?;
    std::thread::sleep(Duration::from_millis(500));
    let snap = dir.join("base");
    let t0 = Instant::now();
    vm.pause()?;
    vm.snapshot(&snap, "Full")?;
    println!("PROBE fc snapshot_us={:.0} bytes={}", micros(t0), snapshot_bytes(&snap)?);
    drop(vm);
    let mut first = None;
    let one = |id: usize| -> Result<(Fc, String)> {
        let mut vm = Fc::restore(&binary, &dir, &snap, id)?;
        vm.stdin.write_all(b"go\\n").and_then(|()| vm.stdin.flush()).map_err(|e| e.to_string())?;
        for again in 0..20 {
            match vm.lines.recv_timeout(Duration::from_secs(3)) {
                Ok(line) if line.contains("folded") => return Ok((vm, line.trim().to_string())),
                Ok(_) => {}
                Err(_) => {
                    println!("PROBE fc copy {id} silent for 3 s, asked again ({again})");
                    vm.stdin.write_all(b"g\n").and_then(|()| vm.stdin.flush()).map_err(|e| e.to_string())?;
                }
            }
        }
        Err("no answer".into())
    };
    drop(one(1)?); // fills the page cache
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    for round in 0..3 {
        for n in [1usize, 10, 100] {
            for w in [1, workers / 2, workers, workers * 2] {
                if w > n && w > 1 { continue; }
                let t0 = Instant::now();
                let next = std::sync::atomic::AtomicUsize::new(0);
                let vms: Vec<(Fc, String)> = std::thread::scope(|s| {
                    let hs: Vec<_> = (0..w).map(|_| s.spawn(|| -> Result<Vec<(Fc, String)>> {
                        let mut out = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= n { return Ok(out); }
                            out.push(one(1000 + i)?);
                        }
                    })).collect();
                    let mut all = Vec::new();
                    for h in hs { all.extend(h.join().expect("thread")?); }
                    Ok::<_, String>(all)
                })?;
                let took = micros(t0);
                for (_, line) in &vms {
                    let f = first.get_or_insert_with(|| line.clone());
                    if f != line { return Err(format!("answers differ: {f} / {line}")); }
                }
                let pss = || vms.iter().map(|v| vmm::process_pss_bytes(v.0.child.id()).unwrap_or(0)).sum::<u64>() / n as u64 / 1024;
                let now = pss();
                std::thread::sleep(Duration::from_secs(10));
                println!("PROBE fc round={round} n={n} at_once={w} answers={} answered_us={took:.0} pss_kib_per_copy={now} after_10s={}", vms.len(), pss());
            }
        }
    }
    println!("PROBE fc answer {}", first.unwrap_or_default());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
''')
