//! `bench-cell`: children a cell makes through its kernel endpoint (task
//! 4.4 of `add-cell-hierarchy`, design D10 and D13).

use super::*;

/// `cell.child_spawn_us`, as a robust figure (see [`robust`]): an `asker
/// child` cell, woken by the host, forking a child of 8 MiB through its
/// kernel endpoint, to the child's exit (the request, the copy entering
/// the tree with its control handle, and the child's first run). The
/// figure `control.fork_us` is measured against: the host's fork of a cell
/// through the control protocol.
pub(super) fn child_spawn() -> u64 {
    const RUNS: usize = 5 * ROUNDS;
    let mut host = Host::new();
    let parent = host
        .spawn(test_image("asker"), &[b"asker", b"child"], false, false)
        .expect("spawn");
    let budget = Quota {
        memory: 32 << 20,
        sockets: 32,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, budget, 1), "room for a child");
    host.grant_kernel(parent, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    let mut samples = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        while !host.asleep(parent) {
            host.step();
        }
        host.finished.clear();
        let t0 = bench_clock();
        assert!(host.wake(parent));
        host.run(|h| !h.finished.is_empty());
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        let done = &host.finished[0];
        assert_eq!(done.ending, Ending::Exit(0), "the child exits");
    }
    assert!(host.kill(parent));
    host.run(|_| false);
    drop(host);
    no_handles_left();
    robust(&mut samples)
}
