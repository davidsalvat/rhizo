//! What a program does to start another in its place (change
//! `add-cell-processes`).

use super::collusion::{child, reserved};
use super::handles::until_printed;
use super::*;
use crate::cell::CALL_TURN_NS;
use core::sync::atomic::Ordering;
use rhizo_cap::Actor;
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(ranges_of_descriptors_close),
    ktest_case!(exec_in_place),
    ktest_case!(exec_maps_anew),
    ktest_case!(exec_maps_anew_on_every_cpu),
    ktest_case!(exec_script),
    ktest_case!(exec_failure_goes_on),
    ktest_case!(exec_gives_the_cpu_back),
    ktest_case!(exec_across_suspend),
    ktest_case!(exec_ends_with_its_cell),
    ktest_case!(exec_starts_clean),
    ktest_case!(exec_closes),
    ktest_case!(exec_stays_exposed),
];

/// `close_range` closes a range or marks it close-on-exec, with the output
/// Linux gives (`cells/expected.rs`).
fn ranges_of_descriptors_close() {
    run_expected("exec");
}

/// `replace` with `args`, and `files` beside its own at `/replace`.
fn start(host: &mut Host, args: &[&[u8]], files: &[(&[u8], &[u8])]) -> u32 {
    let image = crate::cell::test_image("replace");
    let mut fs = rhizo_fs::Fs::new();
    fs.put_file(b"/replace", image).expect("file");
    for (path, data) in files {
        fs.put_file(path, data).expect("file");
    }
    let argv = [&[&b"/replace"[..]], args].concat();
    host.spawn_with_files(image, &argv, fs, true, false)
        .expect("spawn")
}

/// `replace` about to start `/big`, whose load takes several turns.
fn start_big(host: &mut Host) -> u32 {
    let big = crate::cell::test_image("big");
    start(host, &[b"run", b"/big"], &[(b"/big", big)])
}

/// Runs `host` until `done`, with calls that give the CPU back so soon that
/// the load of `/big` is cut on the fastest machine, and a look at each turn:
/// on this CPU alone, or another could make the whole load between two looks.
fn run_cutting(host: &mut Host, mut done: impl FnMut(&mut Host) -> bool) {
    CALL_TURN_NS.store(100_000, Ordering::Relaxed);
    host.look_every(Some(50_000));
    while !done(host) {
        host.step();
    }
    host.look_every(None);
    CALL_TURN_NS.store(rhizo_sched::SLICE_NS, Ordering::Relaxed);
}

/// Runs `host` until `id` stopped in the middle of its load.
fn until_cut(host: &mut Host, id: u32) {
    run_cutting(host, |h| h.in_a_cut_call(id) || h.finished(id).is_some());
    assert!(host.finished(id).is_none(), "never cut");
}

/// Runs `test` and checks that every frame comes back.
fn balanced(test: impl FnOnce()) {
    let before = memory_balance();
    test();
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A program starts another in its own place, and fails to, with what Linux
/// keeps and drops of the old one; then 20 times over.
fn exec_in_place() {
    balanced(|| {
        let mut host = Host::new();
        let cell = start(&mut host, &[], &[]);
        host.run(|_| false);
        let output = threads::expected_output("replace").into();
        assert_eq!(ended(&host, cell), (Ending::Exit(7), output));
    });
}

/// The same with and without KPTI: each program reads its own bytes at the
/// addresses where the one before had just read others.
fn exec_maps_anew() {
    for kpti in [false, true] {
        crate::arch::user::set_kpti(kpti);
        exec_in_place();
    }
}

/// So it is on every CPU, for cells that move between them before and after
/// they start the next program (spec `linux-abi`, "Same address, other
/// bytes").
fn exec_maps_anew_on_every_cpu() {
    for kpti in [false, true] {
        crate::arch::user::set_kpti(kpti);
        balanced(|| {
            let mut host = Host::new();
            let cells: Vec<u32> = (0..2 * crate::smp::count() + 1)
                .map(|_| start(&mut host, &[b"hop", b"12"], &[]))
                .collect();
            host.run(|_| false);
            for id in cells {
                assert_eq!(ended(&host, id), (Ending::Exit(0), "own bytes\n".into()));
                let cpus = host.finished(id).expect("ended").cpus.count_ones();
                assert!(cpus > 1 || crate::smp::count() == 1, "it never moved");
            }
        });
    }
}

/// A script starts its interpreter, with its argument and the script's path.
fn exec_script() {
    let mut host = Host::new();
    // The interpreter takes the path for the number of times it goes on: 0.
    let script = (&b"/s"[..], &b"#! /replace again\n"[..]);
    let cell = start(&mut host, &[b"run", b"/s"], &[script]);
    host.run(|_| false);
    assert_eq!(
        ended(&host, cell),
        (Ending::Exit(7), "the last one\n".into())
    );
}

/// Short of memory at any piece of the load, the old program goes on; and a
/// load goes on with the file as it was when it began.
fn exec_failure_goes_on() {
    balanced(|| {
        for limit in [6, 9, 16, 23, 30] {
            let mut host = Host::new();
            let cell = start_big(&mut host);
            let quota = Quota {
                memory: limit << 20,
                ..Quota::NONE
            };
            assert!(host.set_quota(cell, quota));
            host.run(|_| false);
            let refused = (Ending::Exit(9), "execve: errno 12\n".into());
            assert_eq!(ended(&host, cell), refused, "{limit} MiB");
        }
        let mut host = Host::new();
        let cell = start_big(&mut host);
        until_cut(&mut host, cell);
        assert!(host.write_file(cell, b"/big", b"another"));
        host.run(|_| false);
        assert_eq!(ended(&host, cell), (Ending::Exit(0), "big 0\n".into()));
    });
}

/// A load that takes long gives the CPU back between its pieces.
fn exec_gives_the_cpu_back() {
    let mut host = Host::new();
    let cell = start_big(&mut host);
    let mut cut = 0;
    run_cutting(&mut host, |h| {
        cut += u32::from(h.in_a_cut_call(cell));
        h.finished(cell).is_some()
    });
    assert!(cut > 1, "{cut} turns");
    assert_eq!(ended(&host, cell), (Ending::Exit(0), "big 0\n".into()));
}

/// Suspended, or copied, in the middle of a load: the call is made again.
fn exec_across_suspend() {
    balanced(|| {
        let mut host = Host::new();
        let mut cell = start_big(&mut host);
        for mode in [Resume::Eager, Resume::Lazy] {
            until_cut(&mut host, cell);
            let snapshot = host.suspend(cell).expect("suspended");
            let resumed = host.resume(snapshot, mode, true, false);
            cell = resumed.expect("resumed");
        }
        until_cut(&mut host, cell);
        let copy = host.fork(cell, 1).expect("forked")[0];
        host.run(|_| false);
        for id in [cell, copy] {
            assert_eq!(ended(&host, id), (Ending::Exit(0), "big 0\n".into()));
        }
    });
}

/// A cell killed in the middle of a load gives back what it had loaded, and
/// its parent has its whole budget again.
fn exec_ends_with_its_cell() {
    balanced(|| {
        let mut host = Host::new();
        let parent = spawn(&mut host, "idle", &[]);
        until_printed(&mut host, parent, "idle\n");
        assert!(host.set_limits(parent, reserved(64, 1), 1));
        let aside = memory::RESERVE.frames();
        // Twice: the second has the room of the first.
        for _ in 0..2 {
            let cell = start_big(&mut host);
            host.adopt(cell, parent, child(48, 0, 0), Actor::Host)
                .expect("placed");
            until_cut(&mut host, cell);
            assert!(host.kill(cell));
            assert_eq!(ended(&host, cell).0, Ending::Killed);
            assert_eq!(memory::RESERVE.frames(), aside, "its parent's again");
        }
        assert!(host.kill(parent));
    });
}

/// The new program finds none of the values the old one left in its vector
/// and x87 registers and its segment selectors.
fn exec_starts_clean() {
    let mut host = Host::new();
    for (name, args, says) in [
        ("fp_peek", &[&b"3"[..]][..], "fp clean\n"),
        ("registers", &[b"look", b"3"], "registers clean\n"),
    ] {
        let run = [&[&b"run"[..], b"/next"], args].concat();
        let next = crate::cell::test_image(name);
        let cell = start(&mut host, &run, &[(b"/next", next)]);
        host.run(|_| false);
        assert_eq!(ended(&host, cell), (Ending::Exit(0), says.into()));
    }
}

/// Descriptors of each kind marked close-on-exec close, in a cell and in a
/// copy that shares its tables: the reader of a pipe gets its end, a port is
/// free again.
fn exec_closes() {
    let closes = || {
        let mut host = Host::new();
        let cell = start(&mut host, &[b"close", b"/go"], &[]);
        until_printed(&mut host, cell, "ready\n");
        let mut cells = host.fork(cell, 1).expect("forked");
        cells.push(cell);
        for id in &cells {
            assert!(host.write_file(*id, b"/go", b""));
        }
        host.run(|_| false);
        for id in cells {
            let (ending, output) = ended(&host, id);
            assert_eq!(ending, Ending::Exit(0), "{output}");
            let left = "left: 1 1 0 0 0 0\nready: 1, 21, end 1\nthe port again: 1\n";
            assert!(output.ends_with(left), "{output}");
        }
    };
    closes(); // what the kernel makes once, at the first use, is there
    balanced(closes);
}

/// What a cell may have learnt stays with it whatever it starts.
fn exec_stays_exposed() {
    let mut host = Host::new();
    let owner = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, owner, "idle\n");
    let idle = (&b"/idle"[..], crate::cell::test_image("idle"));
    let cell = start(&mut host, &[b"when", b"/go", b"/idle"], &[idle]);
    assert!(host.write_file(owner, b"/data/d", b"D"));
    host.grant_snapshot_view(owner, b"/data", cell, b"/snap")
        .expect("a view");
    assert!(host.write_file(cell, b"/go", b""));
    until_printed(&mut host, cell, "idle\n");
    let snapshot = host.suspend(cell).expect("suspended");
    assert!(snapshot.tree().exposed);
    assert!(host.kill(owner));
}
