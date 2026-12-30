//! `bench-cell`: real programs as workloads (CPython, NumPy, Node.js,
//! dynamically linked programs, the agent) and cell density.

use super::*;

/// numpy from its wheel (design D5 of `add-pip-packages`): the packages'
/// CPython started from its files, importing numpy and computing, run to
/// its exit after a first run that keeps the file pages; and forked from a
/// template frozen once numpy was imported (`ready`). Robust figures over
/// 10 runs each; `None` when the packages were not packed.
pub(super) fn numpy() -> Option<(u64, u64)> {
    const RUNS: usize = 10;
    const PATH: &[u8] = b"usr/bin/python3";
    const ARGV: [&[u8]; 3] = [PATH, b"-s", b"app/numpy_demo.py"];
    let files = packages_files()?;
    let ns = |t0: u64, t1: u64| timer::cycles_to_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let mut cold = Vec::with_capacity(RUNS);
    for i in 0..=RUNS {
        host.finished.clear();
        let t0 = Counter.cycles();
        let id = host
            .spawn_file(files.clone(), PATH, &ARGV, &[], true, false)
            .expect("spawn");
        host.run(|h| h.finished(id).is_some());
        let t = ns(t0, Counter.cycles());
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
        if i > 0 {
            cold.push(t);
        }
    }
    let template = host
        .spawn_file(
            files,
            PATH,
            &[ARGV[0], ARGV[1], ARGV[2], b"wait"],
            &[],
            true,
            false,
        )
        .expect("spawn");
    host.run_to_pause(template, b"ready", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    let mut warm = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let t0 = Counter.cycles();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run(|h| h.finished(id).is_some());
        warm.push(ns(t0, Counter.cycles()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    Some((robust(&mut cold), robust(&mut warm)))
}

/// The dynamically linked `hello` (design D8 of `add-dynamic-linking`):
/// started from the cell's files and run to its exit, its interpreter
/// mapping `libc` and relocating, after a first run that keeps the file
/// pages; and forked from a template frozen once it printed `ready`, the
/// relocations done. Robust figures over 25 runs; `None` when the files
/// were not packed. Nothing of it stays, neither the decoded files nor their
/// published pages: the figures after it must not depend on them.
pub(super) fn dynamic() -> Option<(u64, u64)> {
    const RUNS: usize = 25;
    const PATH: &[u8] = b"/usr/bin/hello";
    let bytes = test_image("dynamic-files");
    if bytes.is_empty() {
        return None;
    }
    let mut files = Fs::decode(bytes).expect("xtask packs a valid file system");
    rhizo_files(&mut files);
    let pages = publish_files(&mut files);
    let ns = |t0: u64, t1: u64| timer::cycles_to_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let mut run = Vec::with_capacity(RUNS);
    for i in 0..=RUNS {
        host.finished.clear();
        let t0 = Counter.cycles();
        let id = host
            .spawn_file(files.clone(), PATH, &[b"hello"], &[], true, false)
            .expect("spawn");
        host.run(|h| h.finished(id).is_some());
        let t = ns(t0, Counter.cycles());
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
        if i > 0 {
            run.push(t);
        }
    }
    let template = host
        .spawn_file(files, PATH, &[b"hello", b"wait"], &[], true, false)
        .expect("spawn");
    host.run_to_pause(template, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    let mut warm = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let t0 = Counter.cycles();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run(|h| h.finished(id).is_some());
        warm.push(ns(t0, Counter.cycles()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    drop(host);
    withdraw_pages(&pages);
    PAGES.with(|pages| pages.trim(&mut ImageFrames::default()));
    Some((robust(&mut run), robust(&mut warm)))
}

/// The same `hello` as a command of an image that stays loaded (design D7 of
/// `add-images`): looked up in the image's files and started a step at a
/// time, to its exit. Of an image that is not published, which `rhizo run
/// --image` loads, its cell copying the pages it maps; and of the same image
/// published. Robust figures over 25 runs; `None` as in [`dynamic`], and
/// nothing stays.
pub(super) fn image_runs() -> Option<[u64; 2]> {
    const RUNS: usize = 25;
    let bytes = test_image("dynamic-files");
    if bytes.is_empty() {
        return None;
    }
    let mut files = Fs::decode(bytes).expect("xtask packs a valid file system");
    rhizo_files(&mut files);
    let mut host = Host::new();
    let image = host
        .spawn_with_files(test_image("idle"), &[b"idle"], files, false, false)
        .expect("spawn");
    host.run(|h| h.asleep(image));
    assert!(host.freeze(image));
    let figures = [false, true].map(|published| {
        if published {
            host.publish(image, true).expect("published");
        }
        let mut run = Vec::with_capacity(RUNS);
        for i in 0..=RUNS {
            host.finished.clear();
            let t0 = bench_clock();
            let files = host.image_files(image).expect("a template");
            let env = Vec::from([b"PATH=/usr/local/bin:/usr/bin".to_vec()]);
            let mut start =
                crate::cell::Start::new(files, Vec::from([b"hello".to_vec()]), env, u64::MAX)
                    .expect("a number");
            assert_eq!(start.part(u64::MAX).ok(), Some(false));
            let id = start.finish(&mut host).expect("a cell");
            host.run(|h| h.finished(id).is_some());
            let t = bench_ns(bench_clock() - t0).unwrap_or(0);
            assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
            if i > 0 {
                run.push(t);
            }
        }
        robust(&mut run)
    });
    assert!(host.drop_template(image));
    drop(host);
    PAGES.with(|pages| pages.trim(&mut ImageFrames::default()));
    Some(figures)
}

/// A real program (`libc_warm`, static glibc) answering one request: started
/// cold from its executable (warm-up included), and forked from a template
/// frozen after its warm-up. Medians over 7 rounds.
pub(super) fn workload() -> (u64, u64) {
    cold_and_warm("libc_warm", &[], b"warm")
}

/// A WebAssembly tool run by `wasmi` (`wasm`, change `add-wasm-cell`):
/// started cold from its executable (the interpreter, the module validated
/// and instantiated, the tool's answer, exit), and forked from a template
/// frozen once the module was instantiated (`wasm wait`). Medians over 7
/// rounds.
pub(super) fn wasm() -> (u64, u64) {
    cold_and_warm("wasm", &[b"wait"], b"ready")
}

/// Test cell `name` run cold to its exit, and copies of a template of it
/// (started with `template_args`) frozen at the end of the slice that
/// printed `line`, each run to its exit. Medians over 7 rounds.
fn cold_and_warm(name: &str, template_args: &[&[u8]], line: &[u8]) -> (u64, u64) {
    const ROUNDS: usize = 7;
    let image = test_image(name);
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let id = host
            .spawn(image, &[name.as_bytes()], true, false)
            .expect("spawn");
        host.run(|h| h.finished(id).is_some());
        cold.push(ns(t0, bench_clock()));
    }
    let mut argv = alloc::vec![name.as_bytes()];
    argv.extend_from_slice(template_args);
    let template = host.spawn(image, &argv, true, false).expect("spawn");
    host.run_to_pause(template, line, Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run(|h| h.finished(id).is_some());
        warm.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    cold.sort_unstable();
    warm.sort_unstable();
    (cold[ROUNDS / 2], warm[ROUNDS / 2])
}

/// MicroPython answering one request (`cells/python/rhizo_demo.py`): started
/// cold from its executable (interpreter start, imports, warm-up), and
/// forked from a template frozen after the warm-up. Medians over 7 rounds;
/// `None` when MicroPython was not built.
pub(super) fn python() -> Option<(u64, u64)> {
    const ROUNDS: usize = 7;
    const COMMAND: &[u8] =
        b"import sys; sys.path.insert(0, 'lib'); import rhizo_demo; rhizo_demo.main()";
    let image = test_image("micropython");
    if image.is_empty() {
        return None;
    }
    let files = || {
        let mut fs = Fs::new();
        fs.put_file(
            b"/lib/rhizo_demo.py",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../cells/python/rhizo_demo.py"
            )),
        )
        .expect("module");
        fs
    };
    let argv: [&[u8]; 3] = [b"micropython", b"-c", COMMAND];
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let id = host
            .spawn_with_files(image, &argv, files(), true, false)
            .expect("spawn");
        host.run(|h| h.finished(id).is_some());
        cold.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    let template = host
        .spawn_with_files(image, &argv, files(), true, false)
        .expect("spawn");
    host.run_to_pause(template, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run(|h| h.finished(id).is_some());
        warm.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    cold.sort_unstable();
    warm.sort_unstable();
    Some((cold[ROUNDS / 2], warm[ROUNDS / 2]))
}

/// Measures one runtime of the script; `None` when it was not packed.
pub(super) type Measure = fn() -> Option<Javascript>;

/// Copies of a warm template whose memory is measured.
const COPIES: u64 = 10;

/// The figures of a JavaScript runtime ([`javascript`]).
pub(super) struct Javascript {
    /// Nanoseconds from a spawn, and from a copy, to the end.
    pub cold: u64,
    pub warm: u64,
    /// Changes of write-or-execute pages in one cold run.
    pub flips: u64,
    /// Bytes read in one copy to know whether they are zero already (change
    /// `mark-zero-pages`).
    pub looked: u64,
    /// Bytes the first cell took once warm, its files' pages included, and
    /// [`COPIES`] copies of it more, each of which answered (0 where no
    /// metric reads them).
    pub cell: u64,
    pub copies: u64,
}

/// Node.js answering one tool call (`cells/node/demo.js`; change
/// `add-node-workload`), with `--jitless` or with its JIT (`jit`, change
/// `node-jit`); `None` when it was not packed.
pub(super) fn node(jit: bool) -> Option<Javascript> {
    let argv: &[&[u8]] = match jit {
        false => &[b"/usr/bin/node", b"--jitless", b"/app/demo.js", b"wait"],
        true => &[b"/usr/bin/node", b"/app/demo.js", b"wait"],
    };
    let copies = if jit { 0 } else { COPIES };
    Some(javascript(&node_files()?, argv, &[], copies))
}

/// The same script compiled ahead of time by Bun (change
/// `add-bun-workload`); `None` when it was not packed.
pub(super) fn bun() -> Option<Javascript> {
    // Less memory asked for at start (design D4).
    let envp: [&[u8]; 3] = [
        b"MIMALLOC_ARENA_EAGER_COMMIT=0",
        b"BUN_JSC_structureHeapSizeInKB=8192",
        b"BUN_JSC_markedBlockCageSizeInMB=64",
    ];
    Some(javascript(
        &bun_files()?,
        &[b"/app/demo", b"wait"],
        &envp,
        COPIES,
    ))
}

/// `argv`, whose last word is `wait`, spawned cold from `files` (`ld.so`, the
/// runtime's start-up, warm-up, answer, exit), and forked from a template
/// frozen after its warm-up. Medians over 7 rounds, after a first spawn that
/// fills the page cache. Then the memory of `copies` copies.
fn javascript(files: &Fs, argv: &[&[u8]], envp: &[&[u8]], copies: u64) -> Javascript {
    const ROUNDS: usize = 7;
    let script = argv.len() - 1; // without `wait`
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    // Cold runs do not pause; the template does, after `warm`.
    let spawn = |host: &mut Host, argv: &[&[u8]]| {
        host.spawn_file(files.clone(), argv[0], argv, envp, true, false)
            .expect("spawn")
    };
    let free = memory::free_bytes();
    let id = spawn(&mut host, argv);
    warmed_up(&mut host, id);
    let cell = free - memory::free_bytes();
    assert!(host.kill(id));
    host.run(|_| false);
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for round in 0..=ROUNDS {
        host.finished.clear();
        let t0 = bench_clock();
        let id = spawn(&mut host, &argv[..script]);
        host.run(|h| h.finished(id).is_some());
        if round > 0 {
            cold.push(ns(t0, bench_clock()));
        }
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    // Counting slows system calls a little: a run of its own.
    prof::start();
    let id = spawn(&mut host, &argv[..script]);
    host.run(|h| h.finished(id).is_some());
    let flips = prof::stop().count(Count::WxFlips);
    host.finished.clear();
    // Frozen in its pause after `warm`, every thread waiting (the main one
    // in `epoll_pwait`, for the timer), not wherever the slice that printed
    // `warm` ended: the same state on every VMM (design D2 of
    // `fast-node-template`).
    let template = spawn(&mut host, argv);
    warmed_up(&mut host, template);
    assert!(host.freeze(template));
    // The pause (50 ms) ends before the first fork, as for a template made
    // long before: a fork's `epoll_pwait` has timed out, but libuv compares
    // the timer's due time with the clock and would wait for the rest. The
    // host runs meanwhile, as one in service does.
    let end = now_ns() + 50_000_000;
    host.run_until(end, |_| false);
    while now_ns() < end {}
    for _ in 0..ROUNDS {
        host.finished.clear();
        let t0 = bench_clock();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run(|h| h.finished(id).is_some());
        warm.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    prof::start();
    let id = host
        .spawn_from_template(template, true, false)
        .expect("fork");
    host.run(|h| h.finished(id).is_some());
    let looked = prof::stop().count(Count::ZeroLooks) * FRAME_SIZE;
    cold.sort_unstable();
    warm.sort_unstable();
    let mut figures = Javascript {
        cold: cold[ROUNDS / 2],
        warm: warm[ROUNDS / 2],
        flips,
        looked,
        cell,
        copies: 0,
    };
    if copies == 0 {
        return figures;
    }
    // Copies that answered and wait.
    let answer = host.finished(id).expect("ended").output.clone();
    let answer = answer.trim_ascii_end();
    host.finished.clear();
    let staying = [argv, &[b"stay"]].concat();
    let template = spawn(&mut host, &staying);
    warmed_up(&mut host, template);
    assert!(host.freeze(template));
    let free = memory::free_bytes();
    for _ in 0..copies {
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run_to_pause(id, answer, Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
    }
    figures.copies = free - memory::free_bytes();
    figures
}

/// Runs live cell `id` into its pause after `warm`.
fn warmed_up(host: &mut Host, id: u32) {
    host.run_to_pause(id, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
}

/// CPython answering one tool call (`cells/python/agent_demo.py`, design D3
/// of `add-cpython`): started cold from its executable (interpreter start,
/// imports, warm-up) with the standard library in its files, and forked from
/// a template frozen after the warm-up. Medians over 7 rounds; `None` when
/// CPython was not built.
pub(super) fn cpython() -> Option<(u64, u64)> {
    const ROUNDS: usize = 7;
    const ARGV: [&[u8]; 2] = [b"/usr/bin/python3", b"/app/agent_demo.py"];
    let image = test_image("cpython");
    let files = cpython_files()?;
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let id = host
            .spawn_with_files(image, &ARGV, files.clone(), true, false)
            .expect("spawn");
        host.run(|h| h.finished(id).is_some());
        cold.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    let template = host
        .spawn_with_files(image, &ARGV, files, true, false)
        .expect("spawn");
    host.run_to_pause(template, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        host.run(|h| h.finished(id).is_some());
        warm.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    cold.sort_unstable();
    warm.sort_unstable();
    Some((cold[ROUNDS / 2], warm[ROUNDS / 2]))
}

/// The CPython agent's figures (design D4 of `add-agent-workload`), over 3
/// pairs of runs of 8 turns: medians of a turn as the agent times it and of
/// the part of it spent on the model's answer (the first turn, which
/// connects and runs cold, left out) from runs that are not suspended, as
/// the Linux process is not; of a suspend plus eager resume after every
/// turn of the other runs; and of a fork into the branches until they run,
/// from both.
pub(super) fn agent_figures() -> Result<[u64; 4], alloc::string::String> {
    const ROUNDS: usize = 3;
    const TURNS: usize = 8;
    let mut samples: [Vec<u64>; 4] = Default::default();
    for _ in 0..ROUNDS {
        let mut host = Host::new();
        let suspended = agent(
            &mut host,
            TURNS,
            Some(Resume::Eager),
            b"fake",
            AgentOutput::Timed,
        )?;
        samples[2].extend(suspended.suspend_resume_ns);
        samples[3].push(suspended.fork_ns);
        drop(host);
        let mut host = Host::new();
        let run = agent(&mut host, TURNS, None, b"fake", AgentOutput::Timed)?;
        let text = alloc::string::String::from_utf8_lossy(&run.transcript);
        for (key, slot) in [("agent turn_ns=", 0), ("agent model_ns=", 1)] {
            let times = text
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .ok_or("the agent printed no turn times")?;
            samples[slot].extend(
                times
                    .split(',')
                    .skip(1)
                    .filter_map(|t| t.parse::<u64>().ok()),
            );
        }
        samples[3].push(run.fork_ns);
    }
    let mut out = [0; 4];
    for (o, s) in out.iter_mut().zip(&mut samples) {
        s.sort_unstable();
        *o = s.get(s.len() / 2).copied().unwrap_or(0);
    }
    Ok(out)
}

/// Memory per idle cell, from 1000 forks of a template of `idle` each run
/// into its sleep (the second of two identical rounds, so the heap has
/// grown its tables already), and the snapshot size of one idle cell
/// (design D3 of `add-memory-accounting`).
pub(super) fn density() -> (u64, u64) {
    const N: usize = 1000;
    let image = test_image("idle");
    let round = || {
        let mut host = Host::new();
        let template = host.spawn(image, &[b"idle"], true, false).expect("spawn");
        while host.output(template) != Some(b"idle\n") {
            host.step();
        }
        assert!(host.freeze(template));
        let before = memory::free_bytes();
        let ids: Vec<u32> = (0..N)
            .map(|_| {
                host.spawn_from_template(template, false, false)
                    .expect("fork")
            })
            .collect();
        for _ in 0..N {
            host.step(); // each child runs into its sleep
        }
        let per_cell = (before - memory::free_bytes()) / N as u64;
        for id in ids {
            host.kill(id);
        }
        per_cell
    };
    round();
    let idle = round();
    let mut host = Host::new();
    let id = host.spawn(image, &[b"idle"], true, false).expect("spawn");
    while host.output(id) != Some(b"idle\n") {
        host.step();
    }
    let suspended = host.suspend(id).map_or(0, |s| s.heap_bytes() as u64);
    (idle, suspended)
}

/// Memory given back to the host (design D8 of `park-idle-cells`): every
/// free block reported first, then 1000 forks of a template of `idle`,
/// each run into its sleep, then a mark
/// (`returned-live`, the host reads the VMM's memory), then every fork
/// killed and every free block reported (`balloon::report`), then a mark
/// (`returned-after`). Returns the bytes the forks took in the VM, or
/// `None` without a balloon device.
pub(super) fn returned(out: &mut impl core::fmt::Write) -> Option<Returned> {
    const N: usize = 1000;
    if !crate::balloon::present() {
        return None;
    }
    let image = test_image("idle");
    let mut host = Host::new();
    let template = host.spawn(image, &[b"idle"], true, false).expect("spawn");
    while host.output(template) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.freeze(template));
    // What earlier benchmarks freed goes back now: only what the forks
    // take is between the marks.
    crate::balloon::report();
    let before = free_kinds();
    let ids: Vec<u32> = (0..N)
        .map(|_| {
            host.spawn_from_template(template, false, false)
                .expect("fork")
        })
        .collect();
    // Each child runs into its sleep, even if preempted on the way.
    for &id in &ids {
        while !host.asleep(id) {
            host.step();
        }
    }
    let live = free_kinds();
    let reported = crate::balloon::reported();
    super::compare::mark(out, "returned-live");
    for id in ids {
        host.kill(id);
    }
    crate::balloon::report();
    super::compare::mark(out, "returned-after");
    let after = free_kinds();
    let block = (rhizo_mm::frames::BLOCK_FRAMES as u64 * rhizo_mm::FRAME_SIZE) as i64;
    let r = Returned {
        touched: before[0] - live[0],
        held: before[0] - after[0],
        heap: after[3] - before[3],
        reported: (crate::balloon::reported() - reported) as i64 * block,
        broken: (after[0] - after[1]) - (live[0] - live[1]),
        unreported: after[2],
    };
    Some(r)
}

/// Memory a busy VM keeps backed after a burst (design D3 of
/// `report-what-stays-free`): a `ballast` cell takes and gives back 8 MiB
/// every 50 ms throughout, so no CPU is idle for a whole period; a mark
/// (`busy-before`), then 1000 forks of a template of `idle`, each run into
/// its sleep, and killed; 10 s more of the busy cell, then a mark
/// (`busy-after`). `None` without a balloon device.
pub(super) fn busy_backed(out: &mut impl core::fmt::Write) -> Option<()> {
    const N: usize = 1000;
    const BUSY_NS: u64 = 10_000_000_000;
    if !crate::balloon::present() {
        return None;
    }
    let mut host = Host::new();
    let busy = host
        .spawn(
            test_image("ballast"),
            &[b"ballast", b"churn", b"8"],
            true,
            false,
        )
        .expect("spawn");
    let template = host
        .spawn(test_image("idle"), &[b"idle"], true, false)
        .expect("spawn");
    while host.output(template) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.freeze(template));
    host.run_until(crate::cell::now_ns() + BUSY_NS / 10, |_| false);
    super::compare::mark(out, "busy-before");
    let ids: Vec<u32> = (0..N)
        .map(|_| {
            host.spawn_from_template(template, false, false)
                .expect("fork")
        })
        .collect();
    for &id in &ids {
        while !host.asleep(id) {
            host.step();
        }
    }
    for id in ids {
        host.kill(id);
    }
    host.run_until(crate::cell::now_ns() + BUSY_NS, |_| false);
    super::compare::mark(out, "busy-after");
    assert!(
        host.finished(busy).is_none(),
        "the busy cell runs throughout"
    );
    assert!(host.kill(busy));
    Some(())
}

/// What [`returned`] measured, in bytes, beside the drop the host sees:
/// where the memory the forks took is once they ended and every free block
/// was reported (design D2 of `report-what-stays-free`). Each part is
/// counted on its own, and they add up to `touched` with
/// [`other`](Self::other).
pub(super) struct Returned {
    /// What the 1000 forks took.
    pub touched: i64,
    /// Not free again: kept by the kernel, or never given back.
    pub held: i64,
    /// Of `held`, pages the kernel heap kept for its next allocations.
    pub heap: i64,
    /// Reported to the host from the first mark to the second.
    pub reported: i64,
    /// Freed into blocks partly in use, which no report can take.
    pub broken: i64,
    /// In whole free blocks left unreported, the reserve a report leaves.
    pub unreported: i64,
}

impl Returned {
    /// What the parts leave out of `touched`: 0 unless something else took
    /// or gave back memory between the marks.
    pub fn other(&self) -> i64 {
        self.touched - self.held - self.reported - self.broken - self.unreported
    }
}

/// Free bytes, those in whole free blocks, those in whole blocks a report
/// would take next, and the kernel heap's pages.
fn free_kinds() -> [i64; 4] {
    let frame = rhizo_mm::FRAME_SIZE as i64;
    let heap = crate::heap::stats().pages;
    memory::with_frames(|f| {
        let blocks = f.free_blocks();
        [f.free_frames(), blocks.whole, blocks.reportable, heap].map(|n| n as i64 * frame)
    })
    .unwrap_or_default()
}

/// What [`modules`] measured (task 5.1 of `add-cell-modules`, design D8).
pub(super) struct ModuleFigures {
    /// Robust figures of an add to its first reply: `python`, `numpy`.
    pub add_ns: (u64, u64),
    /// Memory of each extra idle `python` child.
    pub extra_bytes: u64,
    /// Sizes of a `python+numpy` sub-template's file: as a delta file
    /// against its `python` base, and in full.
    pub file_bytes: (u64, u64),
}

/// The module benchmarks, on the packages' CPython: an agent
/// (`module_agent.py time`) adds modules `python` and `numpy` (the
/// `repl:python` server frozen at `warm`, importing nothing, and
/// numpy) [`ADDS`] times each, timing each add to the module's first
/// reply itself; the memory between its first and its last `python`
/// child, per extra child; and a base template (`module_agent.py base`)
/// and its sub-template that imported numpy exported, the latter as a
/// delta file against the former and in full. `None` when the packages
/// were not packed.
pub(super) fn modules() -> Option<ModuleFigures> {
    use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
    use rhizo_cap::{Egress, Label, Limits};
    use rhizo_control::cell::kernel;
    const ADDS: u64 = 6;
    const MIB: u64 = 1 << 20;
    const PATH: &[u8] = b"usr/bin/python3";
    let files = packages_files()?;
    let mut host = Host::new();
    let python = |host: &mut Host, args: &[&[u8]]| {
        let argv: Vec<&[u8]> = [PATH, b"-s"].iter().chain(args).copied().collect();
        host.spawn_file(files.clone(), PATH, &argv, &[], true, false)
            .expect("spawn")
    };
    let (crc, machine) = (crate::arch::mem::crc32c, user::MACHINE);
    let base = python(&mut host, &[b"app/module_agent.py", b"base"]);
    host.run_to_pause(base, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(base));
    let sub = host.spawn_from_template(base, true, false).expect("fork");
    host.run_to_pause(sub, b"numpy", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(sub));
    let mut export = |t| {
        host.template_snapshot(t)
            .expect("a template")
            .export(&DirectMap, crc)
    };
    let (base_file, full) = (export(base), export(sub));
    // The templates' memory back first: the delta holds both files twice.
    assert!(host.drop_template(sub) && host.drop_template(base));
    let delta = rhizo_snapshot::delta(&full, &base_file, &[0; 64], machine, crc).expect("a delta");
    let file_bytes = (delta.len() as u64, full.len() as u64);
    drop((base_file, full, delta));
    // The two modules, at the least limits `rhizo chat` loads `python` with
    // (the memory a child reserves, not what it takes: every child stays,
    // so their reservations must fit the VM).
    const LEAST: Limits = Limits {
        memory: 32 * MIB,
        cpu_ns: u64::MAX,
        sockets: 2,
        cells: 0,
    };
    for (name, version, args) in [
        (&b"python"[..], &b"3.13"[..], &[][..]),
        (b"numpy", b"2.5.4", &[&b"numpy"[..]][..]),
    ] {
        let mut argv: Vec<&[u8]> = alloc::vec![b"app/rhizo_module.py", b"serve", b"repl:python"];
        argv.extend_from_slice(args);
        let server = python(&mut host, &argv);
        host.run_to_pause(server, b"warm", Pause::Slice)
            .unwrap_or_else(|why| panic!("{why}"));
        assert!(host.freeze(server));
        host.load_module(server, name, version, &[0; 64], false, Egress::None, LEAST)
            .expect("a module");
    }
    // Every child stays: room for all of them.
    let budget = Budget {
        children: 2 * ADDS as u32,
        memory: 2 * ADDS * LEAST.memory,
        cpu_ns: u64::MAX,
        sockets: 4 * ADDS as u32,
    };
    let entry = |module: &[u8]| Entry {
        module: Label::new(module).expect("a label"),
        version: Label::new(b"").expect("a label"),
        caps: Caps::NONE,
        ask: false,
        egress_granted: false,
        unsigned: false,
    };
    let policy = Policy::new(budget, Approver::Host, &[entry(b"python"), entry(b"numpy")])
        .expect("a policy");
    let n = alloc::format!("{ADDS}");
    let agent = python(&mut host, &[b"app/module_agent.py", b"time", n.as_bytes()]);
    let limits = Quota {
        memory: budget.memory + 128 * MIB,
        sockets: budget.sockets + 16,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, budget.children));
    host.set_modules(agent, policy).expect("a module policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    host.run_to_pause(agent, b"one", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    let first = memory::free_bytes();
    host.run_to_pause(agent, b"python", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    let extra_bytes = first.saturating_sub(memory::free_bytes()) / (ADDS - 1);
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let out = host.output(agent).expect("live");
    let times = |module: &str| -> u64 {
        let mut ns: Vec<u64> = core::str::from_utf8(out)
            .expect("text")
            .lines()
            .filter_map(|l| {
                l.strip_prefix("add ")?
                    .strip_prefix(module)?
                    .strip_prefix(' ')
            })
            .map(|t| t.parse().expect("a time"))
            .collect();
        assert_eq!(ns.len() as u64, ADDS, "{module}");
        robust(&mut ns)
    };
    let add_ns = (times("python"), times("numpy"));
    Some(ModuleFigures {
        add_ns,
        extra_bytes,
        file_bytes,
    })
}
