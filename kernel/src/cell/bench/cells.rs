//! `bench-cell`: single-CPU figures of cells: spawn, switches, system
//! calls, files, sockets, suspend and resume, fork and templates.

use super::*;

/// Medians over several rounds: forking a 50 MiB cell (frozen as a template,
/// so the child's writes copy everything), the fork plus the child writing
/// every page until it exits, the page-table frames a fork allocates, and
/// spawning `hello` from a template.
pub(super) fn fork_and_templates() -> [u64; 4] {
    const ROUNDS: usize = 7;
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let big = host
        .spawn(
            test_image("ballast"),
            &[b"ballast", b"write", b"50"],
            true,
            false,
        )
        .expect("spawn ballast");
    while host.output(big) != Some(b"filled\n") {
        host.step();
    }
    assert!(host.freeze(big));
    let (mut fork, mut touch) = (Vec::new(), Vec::new());
    let mut frames = 0;
    for _ in 0..ROUNDS {
        let before = memory::free_bytes();
        let t0 = bench_clock();
        let child = host.spawn_from_template(big, true, false).expect("fork");
        let t1 = bench_clock();
        frames = (before - memory::free_bytes()) / FRAME_SIZE;
        host.run(|h| h.finished(child).is_some());
        let t2 = bench_clock();
        assert_eq!(
            host.finished(child).map(|f| f.ending),
            Some(Ending::Exit(0))
        );
        fork.push(ns(t0, t1));
        touch.push(ns(t0, t2));
    }
    drop(host);
    let mut host = Host::new();
    let hello = host
        .spawn(test_image("hello"), &[b"hello"], true, false)
        .expect("spawn");
    assert!(host.freeze(hello));
    let mut template = Vec::new();
    for _ in 0..101 {
        let t0 = bench_clock();
        let id = host
            .spawn_from_template(hello, true, false)
            .expect("spawn from template");
        let t1 = bench_clock();
        host.run(|h| h.finished(id).is_some());
        template.push(ns(t0, t1));
    }
    let median = |v: &mut Vec<u64>| {
        v.sort_unstable();
        v[v.len() / 2]
    };
    [
        median(&mut fork),
        median(&mut touch),
        frames,
        robust(&mut template),
    ]
}

/// Memory a copy of a template holding 8 MiB in 2 MiB pages takes from
/// its spawn until it has written one byte of them, the second time (the
/// first warms the heap up): what a copy pays for a request that changes
/// a little of its memory (design D1 of `cow-small-pages`).
pub(super) fn large_write_bytes() -> u64 {
    let mut host = Host::new();
    let template = host
        .spawn(
            test_image("ballast"),
            &[b"ballast", b"first", b"8"],
            true,
            false,
        )
        .expect("spawn ballast");
    while host.output(template) != Some(b"filled\n") {
        host.step();
    }
    assert!(host.freeze(template));
    let mut bytes = 0;
    for _ in 0..2 {
        let before = memory::free_bytes();
        let id = host
            .spawn_from_template(template, true, false)
            .expect("a copy");
        while host.output(id) != Some(b"checked\n") {
            host.step();
        }
        bytes = before - memory::free_bytes();
        assert!(host.kill(id));
        host.run(|_| false);
    }
    bytes
}

/// What the `threads` cell measures in its `bench` mode (design D10 of
/// `add-threads`): creating and joining a thread, and one futex hand-off
/// between two threads.
pub(super) fn threads() -> (u64, u64) {
    let mut host = Host::new();
    let id = host
        .spawn(test_image("threads"), &[b"threads", b"bench"], true, false)
        .expect("spawn threads");
    host.run(|h| h.finished(id).is_some());
    let done = host.finished(id).expect("ended");
    assert_eq!(
        done.ending,
        Ending::Exit(0),
        "the threads cell exits with 0"
    );
    let text = core::str::from_utf8(&done.output).unwrap_or("");
    let field = |key: &str| -> u64 {
        text.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    (field("create_ns"), field("futex_wake_ns"))
}

/// How far a 10 ms wait on a secondary CPU's timer is from 10 ms by the
/// counter (change `fix-secondary-cpu-timer`): the median of five waits on
/// each secondary CPU, the worst CPU's distance.
pub(super) fn timer_error() -> u64 {
    const WAIT_NS: u64 = 10_000_000;
    (1..crate::smp::count())
        .map(|cpu| {
            let mut took: Vec<u64> = (0..5)
                .map(|_| {
                    crate::smp::post(cpu, timed_wait, WAIT_NS);
                    crate::smp::join(cpu)
                })
                .collect();
            took.sort_unstable();
            took[took.len() / 2].abs_diff(WAIT_NS)
        })
        .max()
        .unwrap_or(0)
}

/// Robust figures (see [`robust`]): `filer` creating, writing and reading
/// back 1 MiB of file data, spawn to exit; and forking a cell (frozen as a
/// template) that holds a 16 MiB file.
pub(super) fn files() -> (u64, u64) {
    const RUNS: usize = 5 * ROUNDS;
    let image = test_image("filer");
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let mut write_read = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let t0 = bench_clock();
        let id = host.spawn(image, &[b"filer"], true, false).expect("spawn");
        host.run(|h| h.finished(id).is_some());
        write_read.push(ns(t0, bench_clock()));
        let done = host.finished(id).expect("ended");
        assert_eq!(done.ending, Ending::Exit(0), "filer exits with 0");
        assert_eq!(done.output, b"files ok\n");
    }
    let holder = host
        .spawn(image, &[b"filer", b"16"], true, false)
        .expect("spawn");
    while host.output(holder) != Some(b"files ok\n") {
        host.step();
    }
    assert!(host.freeze(holder));
    let mut fork = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let t0 = bench_clock();
        let child = host.spawn_from_template(holder, true, false).expect("fork");
        fork.push(ns(t0, bench_clock()));
        assert!(host.kill(child));
    }
    (robust(&mut write_read), robust(&mut fork))
}

/// Robust figures (see [`robust`]) of the time per round trip: `piper`
/// writing one byte into a pipe and reading it back, and the two threads
/// of a `loopback pair` cell exchanging a 64-byte message over TCP on
/// 127.0.0.1 (design D7 of `add-sockets-and-poll`; cells no longer share a
/// loopback network, design D5 of `add-cell-hierarchy`, so the figure has
/// no switch between cells; it counts from the moment its server thread
/// waits in `accept` and the host wakes its client); and of the
/// time to resume a `loopback pair PORT twice` cell suspended with its
/// connection established until its client has made one more round trip
/// and it exited (design D5 of `keep-tcp-across-suspend`).
pub(super) fn net() -> (u64, u64, u64) {
    const RUNS: usize = 3 * ROUNDS;
    const PIPE_TRIPS: u64 = 2000;
    const NET_TRIPS: u64 = 200;
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let mut pipe = Vec::with_capacity(RUNS);
    let trips = b"2000";
    for _ in 0..RUNS {
        let t0 = bench_clock();
        let id = host
            .spawn(test_image("piper"), &[b"piper", trips], true, false)
            .expect("spawn piper");
        host.run(|h| h.finished(id).is_some());
        pipe.push(ns(t0, bench_clock()) / PIPE_TRIPS);
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    let image = test_image("loopback");
    let mut loopback = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let pair = host
            .spawn(
                image,
                &[b"loopback", b"pair", b"7400", b"200", b"wait"],
                true,
                false,
            )
            .expect("spawn pair");
        // Its server thread waits in `accept`, its client sleeps.
        while host.waiting() == 0 {
            host.step();
        }
        let t0 = bench_clock();
        assert!(host.wake(pair));
        host.run(|h| h.finished(pair).is_some());
        loopback.push(ns(t0, bench_clock()) / NET_TRIPS);
        assert_eq!(host.finished(pair).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    let mut resume = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let pair = host
            .spawn(
                image,
                &[b"loopback", b"pair", b"7401", b"twice"],
                true,
                false,
            )
            .expect("spawn pair");
        while host.output(pair) != Some(b"once\n") {
            host.step();
        }
        let snapshot = host.suspend(pair).expect("live");
        let t0 = bench_clock();
        let pair = host
            .resume(snapshot, Resume::Lazy, true, false)
            .expect("resume");
        host.run(|h| h.finished(pair).is_some());
        resume.push(ns(t0, bench_clock()));
        assert_eq!(host.finished(pair).map(|f| f.ending), Some(Ending::Exit(0)));
    }
    (
        robust(&mut pipe),
        robust(&mut loopback),
        robust(&mut resume),
    )
}

/// Nanoseconds of one egress check (design D7 of `add-cell-hierarchy`,
/// `net.egress_check_insns` under QEMU's instruction counting): a TCP
/// destination against a policy of 16 rules that allows it by its last,
/// behind the deny floor, as an outside `connect` makes it.
pub(super) fn egress_check() -> u64 {
    use rhizo_net::{Proto, Rule};
    let rules: Vec<Rule> = (0..16u8)
        .filter_map(|i| Rule::new(Proto::Tcp, [192, 0, 2, i], 32, 443, 443))
        .collect();
    egress_checks(&rules, [192, 0, 2, 15])
}

/// [`egress_check`] of a destination the floor holds, opened for this
/// policy's one rule (design D7 of `floor-openings-per-cell`,
/// `net.egress_opened_insns`): an agent's way to its model.
pub(super) fn egress_opened() -> u64 {
    use rhizo_net::{Proto, Rule};
    let to = [192, 168, 1, 5];
    let rule = Rule::new(Proto::Tcp, to, 32, 443, 443).and_then(Rule::opening);
    egress_checks(&[rule.expect("one endpoint")], to)
}

/// Nanoseconds of one check of TCP to `to`:443, which `rules` allow.
fn egress_checks(rules: &[rhizo_net::Rule], to: [u8; 4]) -> u64 {
    use rhizo_net::{Egress, Proto};
    const CHECKS: u64 = 10_000;
    // A network no cell has: cells' identifiers count up from 1.
    const NETWORK: u32 = u32::MAX;
    with_net(|net| {
        net.set_egress(NETWORK, Egress::rules(rules).unwrap_or_default());
        let t0 = bench_clock();
        for _ in 0..CHECKS {
            let allowed = net.allows(
                core::hint::black_box(NETWORK),
                Proto::Tcp,
                core::hint::black_box(to),
                443,
            );
            assert!(core::hint::black_box(allowed));
        }
        let ns = bench_ns(bench_clock() - t0).unwrap_or(0) / CHECKS;
        net.drop_network(NETWORK);
        ns
    })
}

/// Nanoseconds of one charge of a budgeted bucket (design D8 of
/// `add-budgets-v2`, `net.budget_check_insns` under QEMU's instruction
/// counting): the tokens left looked up, then 64 bytes taken, as a write
/// through the card does, in a table of 16 budgeted networks.
pub(super) fn budget_check() -> u64 {
    use rhizo_net::{Budget, Dir};
    const CHARGES: u64 = 10_000;
    // Networks no cell has: cells' identifiers count up from 1.
    const NETWORK: u32 = u32::MAX;
    // 1 GiB/s: a bucket 100 MiB deep that 10,000 charges never empty.
    let budget = Budget {
        bps: 1 << 30,
        conns: 16,
    };
    let rows: Vec<(u32, u32, Budget)> = (NETWORK - 15..=NETWORK).map(|n| (n, n, budget)).collect();
    with_net(|net| {
        net.set_budgets(&rows);
        let t0 = bench_clock();
        for _ in 0..CHARGES {
            let left = net.tokens(core::hint::black_box(NETWORK), Dir::Out);
            assert!(core::hint::black_box(left).is_some_and(|t| t >= 64));
            net.charge(core::hint::black_box(NETWORK), Dir::Out, 64);
        }
        let ns = bench_ns(bench_clock() - t0).unwrap_or(0) / CHARGES;
        net.set_budgets(&[]);
        ns
    })
}

/// Robust figures (see [`robust`]) of the round trip of a 64-byte message
/// between a `loopback` cell and the host's echo server, through the
/// network card (`echo=` on the command line): with egress `full`, and
/// with a policy of 16 rules allowing the echo server by its last (design
/// D7 of `add-cell-hierarchy`: a connection is checked once, when made),
/// and with egress `full` and a budget of 1 GiB/s and 16 connections that
/// never binds (design D8 of `add-budgets-v2`).
pub(super) fn wire_rtts() -> Result<(u64, u64, u64), alloc::string::String> {
    use rhizo_net::{Egress, Proto, Rule};
    let (ip, port) = crate::wire::options()
        .echo
        .ok_or("no network card and echo server on this VMM")?;
    let mut rules: Vec<Rule> = (0..15u8)
        .filter_map(|i| Rule::new(Proto::Tcp, [192, 0, 2, i], 32, 443, 443))
        .collect();
    rules.extend(Rule::new(Proto::Tcp, ip, 32, port, port));
    let sixteen = Egress::rules(&rules).map_err(|e| alloc::format!("{e:?}"))?;
    let budget = rhizo_net::Budget {
        bps: 1 << 30,
        conns: 16,
    };
    Ok((
        wire_rtt(&Egress::Full, None)?,
        wire_rtt(&sixteen, None)?,
        wire_rtt(&Egress::Full, Some(budget))?,
    ))
}

/// A robust figure (see [`robust`]) of the round trip of a 64-byte message
/// between a `loopback` cell with egress `egress` and the host's echo
/// server, through the network card; with `budget`, the cell's network
/// charges a bucket of its own. The bucket is given to the sockets
/// directly, not through `Host::set_budgets`, which would make every
/// later tree change of this boot resync the buckets and so move the
/// tree operations' counts measured after it.
fn wire_rtt(
    egress: &rhizo_net::Egress,
    budget: Option<rhizo_net::Budget>,
) -> Result<u64, alloc::string::String> {
    const RUNS: usize = 3 * ROUNDS;
    const TRIPS: u64 = 100;
    let (ip, port) = crate::wire::options()
        .echo
        .ok_or("no network card and echo server on this VMM")?;
    let mut host = Host::new();
    host.wire_address(10_000_000_000)
        .ok_or("the network card got no address")?;
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    let argv: [&[u8]; 5] = [b"loopback", b"ping", port.as_bytes(), b"100", ip.as_bytes()];
    let image = test_image("loopback");
    let mut samples = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let t0 = bench_clock();
        let id = host.spawn(image, &argv, true, false).expect("spawn");
        host.set_egress(id, egress.clone());
        if let Some(b) = budget {
            with_net(|net| net.set_budgets(&[(id, id, b)]));
        }
        // A connection that never answers must not stop the benchmarks.
        let end = now_ns().saturating_add(10_000_000_000);
        host.run_until(end, |h| h.finished(id).is_some());
        if host.finished(id).is_none() {
            let said = alloc::string::String::from_utf8_lossy(host.output(id).unwrap_or_default())
                .into_owned();
            host.kill(id);
            return Err(alloc::format!(
                "no answer from the echo server in 10 s: {}",
                said.trim().replace('\n', " | ")
            ));
        }
        match host.finished(id) {
            Some(f) if f.ending == Ending::Exit(0) => {}
            f => {
                let said =
                    f.map(|f| alloc::string::String::from_utf8_lossy(&f.output).into_owned());
                return Err(alloc::format!(
                    "the echo server did not answer: {}",
                    said.unwrap_or_default().trim().replace('\n', " | ")
                ));
            }
        }
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0) / TRIPS);
    }
    if budget.is_some() {
        with_net(|net| net.set_budgets(&[]));
    }
    Ok(robust(&mut samples))
}

/// Medians over 7 rounds, for the `ballast` cell (8 MiB written): suspend,
/// lazy resume until runnable, eager resume, lazy resume plus touching every
/// page to the cell's exit; and the snapshot size (the bytes it holds,
/// heap and frames, change `incremental-suspend`); then the snapshot
/// exported to bytes with its checksum, and those bytes checked and decoded
/// (what saving and loading a snapshot file cost in the kernel, change
/// `fast-mem-primitives`); last, the 90th percentile of the 14 suspends,
/// the boot's first included (design D8 of `incremental-suspend`).
pub(super) fn suspend_resume() -> [u64; 8] {
    const ROUNDS: usize = 7;
    let image = test_image("ballast");
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut samples: [Vec<u64>; 6] = Default::default();
    let mut bytes = 0;
    let mut host = Host::new();
    for _ in 0..ROUNDS {
        for (eager, slot) in [(false, 1), (true, 2)] {
            let id = host
                .spawn(image, &[b"ballast"], true, false)
                .expect("spawn ballast");
            while host.output(id) != Some(b"filled\n") {
                host.step();
            }
            let t0 = bench_clock();
            let snapshot = host.suspend(id).expect("live");
            let t1 = bench_clock();
            bytes = snapshot.held_bytes();
            if eager {
                let crc = crate::arch::mem::crc32c;
                let t0 = bench_clock();
                let exported = snapshot.export(&DirectMap, crc);
                let t1 = bench_clock();
                let decoded = Snapshot::from_bytes(exported, user::MACHINE, crc).expect("valid");
                let t2 = bench_clock();
                drop(decoded);
                samples[4].push(ns(t0, t1));
                samples[5].push(ns(t1, t2));
            }
            let mode = if eager { Resume::Eager } else { Resume::Lazy };
            let t2 = bench_clock();
            let id = host.resume(snapshot, mode, true, false).expect("resume");
            let t3 = bench_clock();
            host.run(|h| h.finished(id).is_some());
            let t4 = bench_clock();
            assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
            samples[0].push(ns(t0, t1));
            samples[slot].push(ns(t2, t3));
            if !eager {
                samples[3].push(ns(t2, t4));
            }
        }
    }
    let mut out = [0u64; 8];
    for (o, s) in out.iter_mut().zip(&mut samples) {
        s.sort_unstable();
        *o = s[s.len() / 2];
    }
    out.copy_within(4..6, 5);
    out[4] = bytes;
    // Nearest rank, as the host summarizes samples.
    let suspends = &samples[0];
    out[7] = suspends[(suspends.len() * 9).div_ceil(10) - 1];
    out
}

/// Median over 7 rounds of the second suspend of the comparison's agent
/// with 8 MiB of state, suspended, resumed, sent one request and
/// suspended again, and that snapshot's diff size: its heap bytes, the
/// pages it copied among them (design D4 of `incremental-suspend`).
pub(super) fn suspend_diff() -> [u64; 2] {
    const ROUNDS: usize = 7;
    let argv: [&[u8]; 2] = [b"agent_state", b"8"];
    let mut host = Host::new();
    let mut id = super::compare::agent(&mut host, &argv, "agent-ready 8");
    let digest = super::compare::answer(&mut host, id);
    let (mut samples, mut bytes) = (Vec::with_capacity(ROUNDS), 0);
    for _ in 0..ROUNDS {
        let snapshot = host.suspend(id).expect("suspend");
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
        assert_eq!(super::compare::answer(&mut host, id), digest);
        let t0 = bench_clock();
        let snapshot = host.suspend(id).expect("suspend");
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        bytes = snapshot.heap_bytes() as u64;
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
    }
    assert!(host.kill(id));
    host.run(|_| false);
    samples.sort_unstable();
    [samples[ROUNDS / 2], bytes]
}

/// Task 4.1 of `diff-save`: the comparison's agent with 8 MiB of state,
/// saved with tracking, then 7 rounds of a resume, one request, a suspend
/// and a save as a diff of the save before: the median diff save's time
/// and the last diff's file bytes; then [`track_fault`].
pub(super) fn save_diff() -> [u64; 3] {
    const ROUNDS: u64 = 7;
    let crc = crate::arch::mem::crc32c;
    let argv: [&[u8]; 2] = [b"agent_state", b"8"];
    let mut host = Host::new();
    let id = super::compare::agent(&mut host, &argv, "agent-ready 8");
    let digest = super::compare::answer(&mut host, id);
    let mut snapshot = host.suspend(id).expect("suspend");
    drop(snapshot.export_tracked(&DirectMap, crc, Some(1), None));
    let (mut samples, mut bytes) = (Vec::with_capacity(ROUNDS as usize), 0);
    for round in 1..=ROUNDS {
        let id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
        assert_eq!(super::compare::answer(&mut host, id), digest);
        snapshot = host.suspend(id).expect("suspend");
        let t0 = bench_clock();
        let diff = snapshot.export_tracked(&DirectMap, crc, Some(round + 1), Some(round));
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        bytes = diff.len() as u64;
    }
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    assert!(host.kill(id));
    host.run(|_| false);
    samples.sort_unstable();
    [samples[samples.len() / 2], bytes, track_fault()]
}

/// What a cell's first write to a clean page costs (`cell.track_fault`).
/// `ballast` with 1 MiB is suspended once it filled it, resumed eagerly
/// and run until it checked its pages, after a tracked save and after a
/// plain suspend: writing every page (`write`) and only the first
/// (`first`). After a tracked save its stack page is clean too, so a
/// tracked run takes its fault as well (counted once on x86_64: 2 faults
/// for `first`, 257 for `write`); the difference between the two modes'
/// extra costs leaves the faults of the 255 pages `write` writes beyond
/// `first`, with no other work of the cell. Medians
/// over 7 rounds. Its trap is counted with the fault, as a cell pays both.
fn track_fault() -> u64 {
    const ROUNDS: usize = 7;
    const PAGES: u64 = 256;
    let mut host = Host::new();
    let mut extra = |mode: &[u8]| {
        let mut samples = [Vec::with_capacity(ROUNDS), Vec::with_capacity(ROUNDS)];
        for _ in 0..ROUNDS {
            for (tracked, out) in samples.iter_mut().enumerate() {
                out.push(ballast_after_resume(&mut host, mode, tracked == 1));
            }
        }
        let [plain, tracked] = samples.map(|mut s| {
            s.sort_unstable();
            s[ROUNDS / 2]
        });
        assert!(
            tracked > plain,
            "clean pages cost nothing: {tracked} <= {plain}"
        );
        tracked - plain
    };
    let (every, first) = (extra(b"write"), extra(b"first"));
    assert!(every > first, "{every} <= {first}");
    (every - first) / (PAGES - 1)
}

/// The time `ballast <mode> 1`, suspended once it filled its memory (and
/// saved with tracking if `tracked`) and resumed eagerly, takes to check
/// its pages.
fn ballast_after_resume(host: &mut Host, mode: &[u8], tracked: bool) -> u64 {
    let crc = crate::arch::mem::crc32c;
    let id = host
        .spawn(
            test_image("ballast"),
            &[b"ballast", mode, b"1"],
            true,
            false,
        )
        .expect("spawn ballast");
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let mut snapshot = host.suspend(id).expect("suspend");
    if tracked {
        drop(snapshot.export_tracked(&DirectMap, crc, Some(1), None));
    }
    let id = host
        .resume(snapshot, Resume::Eager, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    let t0 = bench_clock();
    while host.output(id) != Some(b"checked\n") {
        host.step();
    }
    let ns = bench_ns(bench_clock() - t0).unwrap_or(0);
    host.run(|h| h.finished(id).is_some());
    assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
    host.finished.clear();
    ns
}

/// Spawns and runs the hello cell 101 times: robust spawn and spawn-to-end
/// times (see [`robust`]), and its page-table frames.
pub(super) fn hello_runs() -> (u64, u64, usize) {
    const RUNS: usize = 101;
    let image = test_image("hello");
    let mut spawn_ns = Vec::with_capacity(RUNS);
    let mut run_ns = Vec::with_capacity(RUNS);
    let mut tables = 0;
    let mut host = Host::new();
    for _ in 0..RUNS {
        host.finished.clear();
        let t0 = bench_clock();
        let id = host
            .spawn(image, &[b"hello"], true, false)
            .expect("the hello cell spawns");
        let t1 = bench_clock();
        tables = host.table_frames(id).unwrap_or(0);
        host.run(|_| false);
        let t2 = bench_clock();
        let done = host.finished(id).expect("the hello cell ended");
        assert_eq!(done.ending, Ending::Exit(0), "the hello cell exits with 0");
        assert_eq!(done.output, b"hello from a cell\n");
        spawn_ns.push(bench_ns(t1 - t0).unwrap_or(0));
        run_ns.push(bench_ns(t2 - t0).unwrap_or(0));
    }
    (robust(&mut spawn_ns), robust(&mut run_ns), tables)
}

/// Median over 5 rounds of the time per switch between two cells that
/// yield to each other 2000 times each (system call in, scheduler, system
/// call out to the other cell). They are two roots, so of two domains, or
/// with `same_domain` a root and its fork.
pub(super) fn switch_ns(host: Host, same_domain: bool) -> u64 {
    yields_ns(host, &[b"yielder"], same_domain)
}

/// [`switch_ns`] between cells with the same thread pointer, not 0, as
/// copies of one template and two runs of one program have: on x86_64 it is
/// written on every switch (design D3 of `cheaper-register-reset`).
pub(super) fn switch_same_pointer_ns() -> u64 {
    yields_ns(Host::new(), &[b"yielder", b"pointer"], false)
}

/// The time of a switch between two `yielder` cells started with `args`, the
/// second a fork of the first with `same_domain`.
fn yields_ns(mut host: Host, args: &[&[u8]], same_domain: bool) -> u64 {
    const YIELDS: u64 = 2000;
    let image = test_image("yielder");
    let mut rounds = [0u64; 5];
    for round in &mut rounds {
        let a = host
            .spawn(image, args, false, false)
            .expect("spawn yielder");
        let b = if same_domain {
            host.fork(a, 1).expect("fork yielder")[0]
        } else {
            host.spawn(image, args, false, false)
                .expect("spawn yielder")
        };
        let t0 = bench_clock();
        host.run(|h| h.finished(a).is_some() && h.finished(b).is_some());
        let t1 = bench_clock();
        *round = bench_ns(t1 - t0).unwrap_or(0) / (2 * YIELDS);
    }
    rounds.sort_unstable();
    rounds[2]
}

/// Limits that let cell `id` hold `cells` descendants, with CPU time
/// counted (a quota never reached).
fn bounded(host: &mut Host, id: u32, cells: u32) {
    let quota = Quota {
        memory: 20 << 20,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, cells));
}

/// A child's spec: 1 MiB, one socket, CPU time counted.
fn child_spec() -> rhizo_cap::Spec {
    rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory: 1 << 20,
            cpu_ns: 1 << 56,
            sockets: 1,
            cells: 0,
        },
        ..rhizo_cap::Spec::default()
    }
}

/// [`switch_ns`] with the two cells in two domains while cells share the
/// CPUs by weight (design D23 of `add-cell-hierarchy`): an `idle` cell
/// placed under the first one makes the host pick a domain, then a cell of
/// it, by virtual time. What the domain pick costs a switch: the first
/// cell has a memory limit only, so no CPU quota is checked or counted.
pub(super) fn switch_domains_ns() -> u64 {
    const YIELDS: u64 = 2000;
    let mut host = Host::new();
    let mut rounds = [0u64; 5];
    for round in &mut rounds {
        let mut spawn = |name: &'static str| {
            host.spawn(test_image(name), &[name.as_bytes()], false, false)
                .expect("spawn")
        };
        let (a, b, idle) = (spawn("yielder"), spawn("yielder"), spawn("idle"));
        let quota = Quota {
            memory: 20 << 20,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(a, quota, 1));
        let spec = rhizo_cap::Spec {
            limits: rhizo_cap::Limits {
                cpu_ns: u64::MAX,
                ..child_spec().limits
            },
            ..rhizo_cap::Spec::default()
        };
        host.adopt(idle, a, spec, rhizo_cap::Actor::Host)
            .expect("placed");
        let t0 = bench_clock();
        host.run(|h| h.finished(a).is_some() && h.finished(b).is_some());
        let t1 = bench_clock();
        *round = bench_ns(t1 - t0).unwrap_or(0) / (2 * YIELDS);
    }
    rounds.sort_unstable();
    rounds[2]
}

/// The share of one CPU a domain of one spinning cell gets next to a
/// domain of 16, with equal weights, over 1 s, in percent (design D23 of
/// `add-cell-hierarchy`): 50 when domains share by weight, 6 by round
/// robin per cell.
pub(super) fn domain_share_pct() -> u64 {
    let mut host = Host::new();
    let spin = |host: &mut Host| {
        host.spawn(test_image("spin"), &[b"spin"], false, false)
            .expect("spawn spin")
    };
    let root = spin(&mut host);
    bounded(&mut host, root, 15);
    let mut cells = alloc::vec![root];
    for _ in 0..15 {
        let id = spin(&mut host);
        host.adopt(id, root, child_spec(), rhizo_cap::Actor::Host)
            .expect("placed");
        cells.push(id);
    }
    let one = spin(&mut host);
    bounded(&mut host, one, 0);
    cells.push(one);
    let t0 = now_ns();
    while now_ns() - t0 < 1_000_000_000 {
        host.step();
    }
    let used: Vec<u64> = cells.iter().map(|&c| host.cpu_ns(c).unwrap_or(0)).collect();
    for &c in cells.iter().rev() {
        host.kill(c);
    }
    let all: u64 = used.iter().sum();
    100 * used[16] / all.max(1)
}

/// Median over 5 rounds of the time per switch between two `fp_regs`
/// cells that yield to each other 2000 times each with values in every
/// FP/SIMD register (change `lazy-fp-switch`): the run of both to their
/// exit, minus the same run with no yields, over the 4000 switches.
pub(super) fn switch_fp_ns() -> u64 {
    const YIELDS: u64 = 2000;
    let image = test_image("fp_regs");
    let mut host = Host::new();
    let mut pair = |rounds: &[u8]| {
        let a = host
            .spawn(image, &[b"fp_regs", b"1", rounds], true, false)
            .expect("spawn fp_regs");
        let b = host
            .spawn(image, &[b"fp_regs", b"2", rounds], true, false)
            .expect("spawn fp_regs");
        let t0 = bench_clock();
        host.run(|h| h.finished(a).is_some() && h.finished(b).is_some());
        let t1 = bench_clock();
        for id in [a, b] {
            let done = host.finished(id).expect("fp_regs ended");
            assert_eq!(done.output, b"fp regs ok\n", "fp_regs keeps its values");
        }
        t1 - t0
    };
    let mut rounds = [0u64; 5];
    for round in &mut rounds {
        let empty = pair(b"0");
        *round = pair(b"2000").saturating_sub(empty);
    }
    rounds.sort_unstable();
    bench_ns(rounds[2]).unwrap_or(0) / (2 * YIELDS)
}

/// Counter ticks of one `getpid` round trip (cell to kernel and back):
/// `yielder getpid 20000` run to its exit, minus `yielder getpid 0` (robust
/// over rounds, see [`robust`]).
pub(super) fn syscall_ticks() -> u64 {
    const CALLS: u64 = 20_000;
    let mut host = Host::new();
    let mut run = |n: &[u8]| {
        let argv: [&[u8]; 3] = [b"yielder", b"getpid", n];
        let id = host
            .spawn(test_image("yielder"), &argv, false, false)
            .expect("spawn yielder");
        let t0 = bench_clock();
        host.run(|h| h.finished(id).is_some());
        bench_clock() - t0
    };
    let mut samples: Vec<u64> = (0..3 * ROUNDS)
        .map(|_| {
            let empty = run(b"0");
            run(b"20000").saturating_sub(empty)
        })
        .collect();
    robust(&mut samples) / CALLS
}

/// Endpoint rights of a channel that sends and receives, and one that
/// also carries handles.
const TALK: rhizo_cap::Rights = rhizo_cap::Rights::SEND.union(rhizo_cap::Rights::RECEIVE);
const CARRY: rhizo_cap::Rights = TALK.union(rhizo_cap::Rights::CARRY);

/// The figures of channels and handles (task 2.9 of `add-cell-hierarchy`,
/// design D9 and D10): robust figures (see [`robust`]) of a 64-byte round
/// trip over a channel between two cells, and of the same round trip with
/// a handle carried to the other cell, which takes it and closes it; the
/// median time of the host revoking a grant with 100 derived, held by
/// another cell; and the robust time of a host grant with its exposure
/// check in a domain of 64 cells. Each ends with its host and every
/// handle gone, so the figures after these measure what they did before
/// (see `no_handles_left`). Then [`handle_pass`] in a tree with
/// policies, where the exposure check walks (`handle_pass_policed`).
pub(super) fn channels() -> [u64; 5] {
    [
        channel_rtt(),
        handle_pass(),
        revoke(),
        grant(),
        handle_pass_policed(),
    ]
}

/// The two cells of a round-trip measure, `handles` with arguments
/// `waker` (it sleeps until woken) and `waiter` (it waits on its channel
/// `label`, made by the host with `rights`; with `pass`, a second channel
/// of that label joins them), each pair run `3 * ROUNDS` times: robust
/// time per round trip of the [`TRIPS`] the woken cell makes, counted from
/// the moment the other waits for its first message and the host wakes
/// it, to the end of both.
fn round_trips(
    waker: &[&[u8]],
    waiter: &[&[u8]],
    label: &[u8],
    rights: rhizo_cap::Rights,
    pass: Option<&[u8]>,
    policed: bool,
) -> u64 {
    const RUNS: usize = 3 * ROUNDS;
    let image = test_image("handles");
    let mut host = Host::new();
    // A cell that sends anywhere and holds everything, connected to
    // nothing: the tree has policies, so the check walks, and it finds
    // nothing (design D10 of `park-idle-cells`, the fast path).
    let policed = policed.then(|| {
        let c = host
            .spawn(test_image("idle"), &[b"idle"], false, false)
            .expect("spawn");
        let full = rhizo_cap::Egress::Full;
        host.set_policy(c, full.clone(), full, rhizo_cap::Actor::Host)
            .expect("a policy");
        // It sleeps from here on.
        while !host.waits(c) {
            host.step();
        }
        c
    });
    let base = host.waiting();
    let mut samples = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        host.finished.clear();
        let a = host.spawn(image, waker, true, false).expect("spawn");
        let b = host.spawn(image, waiter, true, false).expect("spawn");
        host.grant_channel(a, b, rights, label).expect("a channel");
        if let Some(other) = pass {
            host.grant_channel(a, b, TALK, other).expect("a channel");
        }
        // The waiter waits for its first message; the waker sleeps.
        while host.waiting() <= base {
            host.step();
        }
        let t0 = bench_clock();
        assert!(host.wake(a));
        // The waiter ends once the waker's end closed with its exit.
        host.run(|h| h.finished(b).is_some());
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0) / TRIPS);
        for id in [a, b] {
            assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Exit(0)));
        }
    }
    if let Some(c) = policed {
        host.kill(c);
    }
    drop(host);
    no_handles_left();
    robust(&mut samples)
}

/// Round trips of [`round_trips`].
const TRIPS: u64 = 200;

/// `cell.channel_rtt_us`: two cells exchanging a 64-byte message over a
/// channel the host made between them.
fn channel_rtt() -> u64 {
    round_trips(
        &[b"handles", b"rtt", b"peer", b"200"],
        &[b"handles", b"echoes", b"peer"],
        b"peer",
        TALK,
        None,
        false,
    )
}

/// `cell.handle_pass_us`: the same round trip, each message carrying a
/// handle (a descriptor of the sender's end of a second channel) that the
/// receiver takes and closes.
fn handle_pass() -> u64 {
    handle_passes(false)
}

/// `cell.handle_pass_policed_us`: [`handle_pass`] with a third cell, connected
/// to neither, whose egress and ceiling are `Full`: the exposure check
/// cannot take its fast path, and walks.
fn handle_pass_policed() -> u64 {
    handle_passes(true)
}

fn handle_passes(policed: bool) -> u64 {
    round_trips(
        &[b"handles", b"hand", b"carry", b"data", b"200"],
        &[b"handles", b"takes", b"carry"],
        b"carry",
        CARRY,
        Some(b"data"),
        policed,
    )
}

/// `cell.revoke_us`: the host revoking a cell's grant on its end of a
/// channel after it passed that end 100 times to another cell, which
/// keeps the 100 grants derived from it; the median of [`ROUNDS`] rounds.
fn revoke() -> u64 {
    let image = test_image("handles");
    let mut host = Host::new();
    let mut samples = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let a = host
            .spawn(
                image,
                &[b"handles", b"passes", b"carry", b"data", b"100"],
                true,
                false,
            )
            .expect("spawn");
        let b = host
            .spawn(
                image,
                &[b"handles", b"keeps", b"carry", b"100"],
                true,
                false,
            )
            .expect("spawn");
        host.grant_channel(a, b, CARRY, b"carry")
            .expect("a channel");
        let [data, _] = host.grant_channel(a, b, TALK, b"data").expect("a channel");
        host.run(|h| h.output(b) == Some(&b"kept\n"[..]) || h.finished(b).is_some());
        assert_eq!(host.output(b), Some(&b"kept\n"[..]), "100 handles kept");
        let t0 = bench_clock();
        host.revoke(rhizo_cap::Actor::Host, data).expect("revoked");
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        assert!(host.kill(a) && host.kill(b));
    }
    drop(host);
    no_handles_left();
    samples.sort_unstable();
    samples[samples.len() / 2]
}

/// `cell.grant_us`: the host granting a cell of a domain of 64 (a root and
/// 63 children) a handle with the message right on another of them, which
/// the exposure check of the domain admits; each grant revoked untimed.
fn grant() -> u64 {
    const GRANTS: usize = 20 * ROUNDS;
    const KIDS: usize = 63;
    let image = test_image("idle");
    let mut host = Host::new();
    let spawn = |host: &mut Host| host.spawn(image, &[b"idle"], false, false).expect("spawn");
    let root = spawn(&mut host);
    let quota = Quota {
        memory: (KIDS as u64 + 1) << 20,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, KIDS as u32));
    let kids: Vec<u32> = (0..KIDS)
        .map(|_| {
            let id = spawn(&mut host);
            host.adopt(id, root, child_spec(), rhizo_cap::Actor::Host)
                .expect("placed");
            id
        })
        .collect();
    let target = kids[KIDS - 1];
    let mut samples = Vec::with_capacity(GRANTS);
    for i in 0..GRANTS {
        let label = alloc::format!("g{i}");
        let holder = kids[i % (KIDS - 1)];
        let t0 = bench_clock();
        let g = host
            .grant(
                rhizo_cap::Actor::Host,
                holder,
                target,
                rhizo_cap::Rights::MESSAGE,
                label.as_bytes(),
            )
            .expect("granted");
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        host.revoke(rhizo_cap::Actor::Host, g).expect("revoked");
    }
    for &id in kids.iter().rev() {
        host.kill(id);
    }
    host.kill(root);
    drop(host);
    no_handles_left();
    robust(&mut samples)
}

/// `cell.exposure_check_us`: the grant table alone (no cell runs) giving a
/// cell its handle in a tree of managers six deep, of 1,000 cells with
/// egress and ceiling `none` under a root with network, each with a
/// channel to its manager: the shape of design D10 of `park-idle-cells`
/// nearest its bound of work. The grant is the last worker's end of its
/// channel, revoked untimed after each. Robust time, and the units of work
/// the check counts: their quotient is the cost of a unit.
pub(super) fn exposure() -> [u64; 2] {
    use rhizo_cap::{Actor, Ask, Channels, Egress, Grants, Limits, Object, Rights, Spec, Tree};
    const CELLS: u32 = 1000;
    const DEPTH: u32 = 6;
    const FAN: u32 = 3; // 3 + 9 + ... + 729: 1,092 cells, the first 1,000 made
    let none: &dyn Fn(u32) -> Limits = &|_| Limits::ZERO;
    let spec = |egress: Egress, ceiling: Egress, cells: u32| Spec {
        limits: Limits {
            memory: u64::from(cells + 1) << 19,
            cpu_ns: u64::MAX,
            sockets: cells + 1,
            cells,
        },
        egress,
        ceiling: Some(ceiling),
        ..Spec::default()
    };
    let mut tree = Tree::new();
    tree.add_root(1, spec(Egress::Full, Egress::Full, 2 * CELLS), 0)
        .expect("a root");
    let mut channels = Channels::new();
    let mut grants = Grants::new();
    let talk = Rights::SEND.union(Rights::RECEIVE);
    let give = |tree: &Tree, channels: &Channels, grants: &mut Grants, holder: u32, end: u32| {
        let ask = Ask {
            rights: talk,
            holder,
            ..Ask::default()
        };
        let end = Object::Endpoint(end);
        grants
            .grant(tree, channels, Actor::Cell(1), end, ask)
            .expect("granted")
    };
    // Built with ceilings `full`, which no walk checks, then narrowed to
    // `none` from the top: the measure, not the building, is the point.
    let (mut level, mut next, mut last) = (alloc::vec![1u32], 10, (0, 0, 0));
    for d in 1..=DEPTH {
        let below: u32 = (1..=DEPTH - d).map(|k| FAN.pow(k)).sum();
        let mut made = Vec::new();
        for &m in &level {
            for _ in 0..FAN {
                if next >= 10 + CELLS {
                    break;
                }
                let s = spec(Egress::None, Egress::Full, below);
                tree.add_child(next, m, s, Actor::Host, none)
                    .expect("a cell");
                if m != 1 {
                    let c = channels
                        .create(&tree, Actor::Cell(1), none)
                        .expect("a channel");
                    let [mine, theirs] = Channels::endpoints(c);
                    give(&tree, &channels, &mut grants, m, theirs);
                    let g = give(&tree, &channels, &mut grants, next, mine);
                    last = (g, next, mine);
                }
                made.push(next);
                next += 1;
            }
        }
        level = made;
    }
    for top in 10..10 + FAN {
        tree.set_egress(top, Egress::None, Egress::None, Actor::Host)
            .expect("narrowed");
    }
    let (mut g, holder, end) = last;
    let mut samples = Vec::with_capacity(20 * ROUNDS);
    let mut units = 0;
    for _ in 0..20 * ROUNDS {
        grants
            .revoke(&tree, Actor::Host, g, &mut |_, _| {})
            .expect("revoked");
        let t0 = bench_clock();
        g = give(&tree, &channels, &mut grants, holder, end);
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        units = grants.work_spent();
    }
    [robust(&mut samples), u64::from(units)]
}

/// Host operations on a cell among 4,000 grants it has nothing to do with,
/// as many as the server load holds at 10,000 cells (change
/// `index-grants-per-cell`): 16 `idle` cells each holding 200 handles on
/// the next, and 400 channels between them, each end held by one. An `idle`
/// cell holding a handle on the first and a channel to it is then forked,
/// its fork killed, and it is suspended and resumed lazily, 21 times: the
/// median of each, which costs what that cell holds, not the table. Then
/// (change `grant-gone-index`), among the same grants and the crowd's 800
/// endpoint sockets, the median of killing a cell holding a channel end
/// that another cell holds a handle on, 21 times, and of moving a child
/// with one handle between two parents, 42 times.
pub(super) fn crowd() -> [u64; 6] {
    use rhizo_cap::{Actor, Rights};
    const ROUNDS: usize = 21;
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let label = |p: u8, i: u32| {
        [
            p,
            b'0' + (i / 100) as u8,
            b'0' + (i / 10 % 10) as u8,
            b'0' + (i % 10) as u8,
        ]
    };
    let talk = Rights::SEND | Rights::RECEIVE;
    let mut host = Host::new();
    let idle = |host: &mut Host| {
        let id = host
            .spawn(test_image("idle"), &[b"idle"], false, false)
            .expect("spawn idle");
        while !host.waits(id) {
            host.step();
        }
        id
    };
    let crowd: Vec<u32> = (0..16).map(|_| idle(&mut host)).collect();
    for (k, &c) in crowd.iter().enumerate() {
        let next = crowd[(k + 1) % crowd.len()];
        for i in 0..200 {
            host.grant(Actor::Host, c, next, Rights::MESSAGE, &label(b'h', i))
                .expect("a handle");
        }
        if k % 2 == 1 {
            for i in 0..50 {
                host.grant_channel(crowd[k - 1], c, talk, &label(b'c', i))
                    .expect("a channel");
            }
        }
    }
    let mut id = idle(&mut host);
    host.grant(Actor::Host, id, crowd[0], Rights::MESSAGE, b"peer")
        .expect("its handle");
    host.grant_channel(id, crowd[0], talk, b"talk")
        .expect("its channel");
    let mut samples: [Vec<u64>; 4] = Default::default();
    for _ in 0..ROUNDS {
        let t0 = bench_clock();
        let copies = host.fork(id, 1).expect("fork");
        let t1 = bench_clock();
        assert!(host.kill(copies[0]));
        let t2 = bench_clock();
        let snapshot = host.suspend(id).expect("live");
        let t3 = bench_clock();
        id = host
            .resume(snapshot, Resume::Lazy, false, false)
            .expect("resume");
        let t4 = bench_clock();
        for (s, (a, b)) in samples
            .iter_mut()
            .zip([(t0, t1), (t1, t2), (t2, t3), (t3, t4)])
        {
            s.push(ns(a, b));
        }
    }
    // The end of a cell holding a channel end to a cell of its own, which
    // also holds a handle on it: the handle is revoked, and its sockets
    // read as closed (`Net::grant_gone`).
    let peer = idle(&mut host);
    let mut ends = Vec::with_capacity(ROUNDS);
    for i in 0..ROUNDS as u32 {
        let end = idle(&mut host);
        host.grant_channel(end, peer, talk, &label(b'e', i))
            .expect("its channel");
        host.grant(Actor::Host, peer, end, Rights::MESSAGE, &label(b'h', i))
            .expect("a handle on it");
        let t0 = bench_clock();
        assert!(host.kill(end));
        ends.push(ns(t0, bench_clock()));
    }
    // A child holding a handle on a cell outside the crowd, moved between
    // two parents of its domain: the move's handle check.
    let root = idle(&mut host);
    let quota = Quota {
        memory: 24 << 20,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 4));
    let parent = rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory: 8 << 20,
            sockets: 4,
            cells: 1,
            ..child_spec().limits
        },
        ..child_spec()
    };
    let [a, b, moved] = [(); 3].map(|()| idle(&mut host));
    for (id, under, spec) in [
        (a, root, &parent),
        (b, root, &parent),
        (moved, a, &child_spec()),
    ] {
        host.adopt(id, under, spec.clone(), Actor::Host)
            .expect("placed");
    }
    host.grant(Actor::Host, moved, peer, Rights::MESSAGE, b"peer")
        .expect("its handle");
    let mut moves = Vec::with_capacity(2 * ROUNDS);
    for _ in 0..ROUNDS {
        for to in [b, a] {
            let t0 = bench_clock();
            host.reparent(moved, to, Actor::Host).expect("moved");
            moves.push(ns(t0, bench_clock()));
        }
    }
    drop(host);
    no_handles_left();
    let [fork, kill, suspend, resume] = samples;
    [fork, kill, suspend, resume, ends, moves].map(|mut s| {
        s.sort_unstable();
        s[s.len() / 2]
    })
}

/// Probe only, never merged (task 1.0 of `tree-in-parts`): `idle` cells,
/// each run into its sleep, [`MIDS`] children of one parent with
/// [`LEAVES`] each below (65,024 cells in all, as no node has more than
/// 1,024 children): one parent's end with every cell cascading, with the
/// 64 children promoted, with 1,024 single-cell children promoted, and with
/// one child promoted that has all of them below, then a `kill_tree` of
/// that child; and the suspend of a cell holding [`TREE_BIG_MIB`]
/// written. Each cell gets the memory an idle fork takes, measured first,
/// and a page more.
pub(super) fn tree_probe(out: &mut impl core::fmt::Write) {
    use core::fmt::Write as _;
    use rhizo_cap::{Actor, Limits, OnParentEnd, Spec};
    const MIDS: u32 = 64;
    const LEAVES: u32 = 1_015;
    const TREE_N: u32 = MIDS * (LEAVES + 1);
    const TREE_BIG_MIB: u64 = 900;
    let ns = |t0: u64, t1: u64| bench_ns(t1 - t0).unwrap_or(0);
    let mut host = Host::new();
    let template = host
        .spawn(test_image("idle"), &[b"idle"], true, false)
        .expect("spawn");
    while host.output(template) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.freeze(template));
    let before = memory::free_bytes();
    let some: Vec<u32> = (0..100)
        .map(|_| {
            host.spawn_from_template(template, false, false)
                .expect("fork")
        })
        .collect();
    for _ in 0..100 {
        host.step();
    }
    let per = (before - memory::free_bytes()) / 100;
    for id in some {
        host.kill(id);
    }
    let each = (per + 4096).next_multiple_of(4096);
    let _ = writeln!(
        out,
        "rhizo-probe-tree n={TREE_N} per_cell={per} limit={each} free={}",
        memory::free_bytes()
    );
    let room = core::cell::Cell::new(each);
    let spec = |policy, cells: u32| Spec {
        limits: Limits {
            memory: room.get() * u64::from(cells + 1),
            cpu_ns: (1 << 30) * u64::from(cells + 1),
            sockets: 0,
            cells,
        },
        on_parent_end: policy,
        ..Spec::default()
    };
    let quota = |memory| Quota {
        memory,
        cpu_ns: u64::MAX,
        ..Quota::DEFAULT
    };
    let all = each * u64::from(TREE_N + 2) + (64 << 20);
    let log = core::cell::RefCell::new(alloc::string::String::new());
    let fork = |host: &mut Host, under: u32, s: Spec| -> Option<u32> {
        let Some(id) = host.spawn_from_template(template, false, false) else {
            let _ = writeln!(
                &mut *log.borrow_mut(),
                "rhizo-probe-tree fork refused, free={}",
                memory::free_bytes()
            );
            return None;
        };
        if let Err(e) = host.adopt(id, under, s, Actor::Host) {
            let _ = writeln!(
                &mut *log.borrow_mut(),
                "rhizo-probe-tree adopt under {under} refused: {e:?}"
            );
            host.kill(id);
            return None;
        }
        Some(id)
    };
    // `mids` children of `under` with `policy`, `leaves` below each.
    let crowd = |host: &mut Host, under: u32, policy, mids: u32, leaves: u32| -> bool {
        for _ in 0..mids {
            let Some(mid) = fork(host, under, spec(policy, leaves)) else {
                return false;
            };
            for _ in 0..leaves {
                if fork(host, mid, spec(OnParentEnd::Cascade, 0)).is_none() {
                    return false;
                }
            }
        }
        for _ in 0..mids * (leaves + 1) {
            host.step(); // each cell runs into its sleep
        }
        true
    };
    let clear = |host: &mut Host| {
        let roots: Vec<u32> = host
            .tree()
            .iter()
            .filter(|n| n.is_root())
            .map(|n| n.id())
            .filter(|&id| id != template)
            .collect();
        for id in roots {
            let _ = host.kill_tree(id, Actor::Host);
        }
    };
    let root = |host: &mut Host, out: &mut dyn core::fmt::Write| {
        let parent = host
            .spawn_from_template(template, false, false)
            .expect("parent");
        let all = all.max(room.get() * u64::from(TREE_N + 2) / 8 + (64 << 20));
        if !host.set_limits(parent, quota(all), TREE_N + 2) {
            let _ = writeln!(out, "rhizo-probe-tree limits of {all} refused");
            return None;
        }
        Some(parent)
    };
    // One child, promoted, with `mids * (leaves + 1)` below: settle's
    // parts, summed over the cells (profile asked by the coordinator).
    // Room per cell: the probe's tight limit (unshare fails, every cell
    // ends), then 256 KiB, for the copies of what it shares (kept).
    for (mids, leaves, publish, per) in [(8u32, 124u32, false, each), (MIDS, LEAVES, false, each)] {
        room.set(per);
        let n = mids * (leaves + 1);
        if publish && !host.is_published(template) {
            let ok = host.publish(template, true).is_ok();
            let _ = writeln!(out, "rhizo-probe-tree published={ok}");
        }
        let Some(parent) = root(&mut host, out) else {
            continue;
        };
        let child = fork(&mut host, parent, spec(OnParentEnd::Promote, n));
        if let Some(child) = child
            && crowd(&mut host, child, OnParentEnd::Cascade, mids, leaves)
        {
            for c in &crate::cell::PROBE {
                c.store(0, core::sync::atomic::Ordering::Relaxed);
            }
            let t0 = bench_clock();
            assert!(host.kill(parent));
            let t1 = bench_clock();
            let kept = host.tree().subtree(child).map_or(0, |s| s.len());
            let live = host.tree().subtree(child).map_or(0, |s| {
                s.iter().filter(|&&c| host.output(c).is_some()).count()
            });
            let v: Vec<u64> = crate::cell::PROBE
                .iter()
                .map(|c| c.load(core::sync::atomic::Ordering::Relaxed))
                .collect();
            let _ = writeln!(
                out,
                "rhizo-probe-tree promote n={n} published={publish} room={per} end_ns={} kept={kept} live={live} cells={} ended={} \
                 tree_end_ns={} admit_ns={} subtree_ns={} sync_ns={} public_ns={} take_ns={} \
                 unshare_live_ns={} requeue_ns={} end_node_ns={} refused={} unshare_failed={} \
                 later_tree_end_ns={} retain_ns={} sync_up_ns={} most_ends={} gone_loop_ns={} later_iters_ns={} tail_ns={} \
                 later_pre_ns={} later_mid_ns={} later_count={} first_iter_ns={}",
                ns(t0, t1),
                v[9],
                v[10],
                v[0],
                v[1],
                v[2],
                v[3],
                v[4],
                v[5],
                v[6],
                v[7],
                v[8],
                v[11],
                v[12],
                v[13],
                v[14],
                v[15],
                v[16],
                v[17],
                v[18],
                v[19],
                v[20],
                v[21],
                v[22],
                v[23]
            );
        } else {
            let _ = writeln!(out, "rhizo-probe-tree promote n={n} refused");
            let _ = write!(out, "{}", log.borrow());
        }
        clear(&mut host);
    }
    if TREE_N > 0 {
        return;
    }
    // The largest cell.
    let mib = [
        b'0' + (TREE_BIG_MIB / 100) as u8,
        b'0' + (TREE_BIG_MIB / 10 % 10) as u8,
        b'0' + (TREE_BIG_MIB % 10) as u8,
    ];
    let big = host
        .spawn(
            test_image("ballast"),
            &[b"ballast", b"write", &mib, b"hold"],
            true,
            false,
        )
        .expect("spawn ballast");
    assert!(host.set_limits(big, quota((TREE_BIG_MIB + 64) << 20), 0));
    for _ in 0..1_000_000 {
        if host.output(big).is_some_and(|o| o.ends_with(b"filled\n")) {
            break;
        }
        host.step();
    }
    let held = memory::free_bytes();
    let said = host.output(big).map(|o| o.len()).unwrap_or(0);
    let _ = writeln!(
        out,
        "rhizo-probe-tree big free_before={held} output_bytes={said} filled={}",
        host.output(big).is_some_and(|o| o.ends_with(b"filled\n"))
    );
    let t0 = bench_clock();
    let snapshot = host.suspend(big);
    let t1 = bench_clock();
    let _ = writeln!(
        out,
        "rhizo-probe-tree big_mib={TREE_BIG_MIB} suspend_ns={} bytes={}",
        ns(t0, t1),
        snapshot.as_ref().map_or(0, |s| s.heap_bytes())
    );
    drop(snapshot);
    drop(host);
}
