//! `bench-cell`: shared file views (task 3.5 of `add-cell-hierarchy`,
//! design D11): granting a snapshot view, and reading through a live view
//! next to reading the cell's own files.

use super::*;

const MIB: usize = 1 << 20;

/// `cell.view_grant_us`, `cell.view_read_us` and `cell.own_read_us`, as
/// robust figures (see [`robust`]): the host granting an `idle` cell a
/// snapshot view of another's directory of 16 files of 1 MiB (each
/// receiver killed untimed); and a `viewer read` cell, woken by the host,
/// reading a 1 MiB file to its end and exiting, through a read-only live
/// view, then from its own files. Then [`view_end`].
pub(super) fn views() -> [u64; 4] {
    const RUNS: usize = 5 * ROUNDS;
    let idle = test_image("idle");
    let mut host = Host::new();
    let owner = host.spawn(idle, &[b"idle"], false, false).expect("spawn");
    let data = alloc::vec![7u8; MIB];
    for i in 0..16 {
        let path = alloc::format!("/data/f{i}");
        assert!(host.write_file(owner, path.as_bytes(), &data));
    }
    assert!(host.write_file(owner, b"/work/data", &data));
    let mut grant = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let receiver = host.spawn(idle, &[b"idle"], false, false).expect("spawn");
        let t0 = bench_clock();
        host.grant_snapshot_view(owner, b"/data", receiver, b"/s")
            .expect("granted");
        grant.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        assert!(host.kill(receiver));
    }
    let view = host.share_view(owner, b"/work", 0).expect("shared");
    let read = |host: &mut Host, live: bool| {
        let mut samples = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            host.finished.clear();
            let id = host
                .spawn(test_image("viewer"), &[b"viewer", b"read"], true, false)
                .expect("spawn");
            if live {
                host.grant_view(view, id, b"/v", false, b"bench")
                    .expect("granted");
            } else {
                assert!(host.write_file(id, b"/v/data", &data));
            }
            while !host.asleep(id) {
                host.step();
            }
            let t0 = bench_clock();
            assert!(host.wake(id));
            host.run(|h| h.finished(id).is_some());
            samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
            let done = host.finished(id).expect("ended");
            assert_eq!(done.ending, Ending::Exit(0), "{:?}", done.output);
        }
        robust(&mut samples)
    };
    let through_view = read(&mut host, true);
    let own = read(&mut host, false);
    assert!(host.kill(owner));
    drop(host);
    no_handles_left();
    [robust(&mut grant), through_view, own, view_end()]
}

/// `cell.view_end_us`: the host revoking the grant of a view's owner that
/// has 100 forks, each of them left with its own copy of a directory of
/// 1,000 files; the median of [`ROUNDS`] rounds.
fn view_end() -> u64 {
    let idle = test_image("idle");
    let mut samples = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let mut host = Host::new();
        let owner = host.spawn(idle, &[b"idle"], false, false).expect("spawn");
        for i in 0..1000 {
            assert!(host.write_file(owner, alloc::format!("/work/{i}").as_bytes(), b""));
        }
        host.share_view(owner, b"/work", 0).expect("shared");
        host.fork(owner, 100).expect("forked");
        let g = host.with_handles(|_, _, grants| grants.held_by(owner).next().map(|(g, _)| g));
        let t0 = bench_clock();
        host.revoke(rhizo_cap::Actor::Host, g.expect("its own"))
            .expect("revoked");
        samples.push(bench_ns(bench_clock() - t0).unwrap_or(0));
        drop(host);
        no_handles_left();
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}
