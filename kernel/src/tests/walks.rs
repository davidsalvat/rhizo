//! Walks over a subtree and the cells they stop (spec `cell-hierarchy`,
//! change `tree-in-parts`).

use super::handles::{go, handles_in, output, until_printed};
use super::smp::watched_progress;
use super::*;
use crate::cell::now_ns;
use crate::prof::{self, Count};
use core::sync::atomic::Ordering;
use rhizo_cap::{Actor, Error as TreeError, HOST, Limits, OnParentEnd, Rights, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(input_to_a_stopped_cell_keeps_its_place),
    ktest_case!(a_wake_up_before_or_after_the_stop_is_kept),
    ktest_case!(overlapping_walks_never_run_a_stopped_cell),
    ktest_case!(cells_stop_one_after_another_without_a_wait),
    ktest_case!(a_gang_under_a_mark_is_left),
    ktest_case!(a_closing_gang_stops_within_a_slice),
    ktest_case!(a_promoted_cell_whose_move_lags_stays_stopped),
];

const MS: u64 = 1_000_000;

/// A host whose boot CPU looks often: a cell that stops wakes nobody.
fn looking_host() -> Host {
    let mut host = Host::new();
    host.look_every(Some(MS));
    host
}

/// Runs `host` for `ms` milliseconds.
fn run_for(host: &mut Host, ms: u64) {
    host.run_until(now_ns() + ms * MS, |_| false);
}

/// Runs `host` until `done`, for ten seconds at most.
fn run_until(host: &mut Host, what: &str, mut done: impl FnMut(&mut Host) -> bool) {
    let mut met = false;
    host.run_until(now_ns() + 10_000 * MS, |h| {
        met = met || done(h);
        met
    });
    assert!(met, "{what}");
}

/// A cell that sleeps, with `cells` as its children, of `mib` MiB each.
fn parent(host: &mut Host, cells: &[u32], mib: u64) -> u32 {
    let id = spawn(host, "idle", &[]);
    let quota = Quota {
        memory: 48 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, 64));
    for &c in cells {
        place(host, c, id, mib);
    }
    id
}

fn place(host: &mut Host, id: u32, parent: u32, mib: u64) {
    let limits = Limits {
        memory: mib << 20,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells: 0,
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(id, parent, spec, Actor::Host).expect("placed");
}

/// Input for a stopped cell reaches it where it lies, more often than its
/// walk's table has places, and it answers none of it before it goes on;
/// then it answers all.
fn input_to_a_stopped_cell_keeps_its_place() {
    const LINES: usize = 9;
    let mut host = looking_host();
    let mut files = rhizo_fs::Fs::new();
    files.host_input().expect("standard input");
    let image = crate::cell::test_image("agent_state");
    let argv: &[&[u8]] = &[b"agent_state", b"1"];
    let agent = host.spawn_with_files(image, argv, files, true, false);
    let agent = agent.expect("spawn");
    let top = parent(&mut host, &[agent], 4);
    let ready = "agent-ready 1\n";
    until_printed(&mut host, agent, ready);
    run_until(&mut host, "both wait", |h| h.waits(top) && h.waits(agent));
    let live = host.live();
    host.stop_tree(top).expect("stopped");
    for n in 0..LINES {
        assert_eq!(host.input(agent, Some(b"x\n")), Some(Ok(())), "line {n}");
        run_until(&mut host, "it stops again", |h| h.cells_stopped() == (1, 1));
        assert_eq!(host.live(), live, "line {n}");
        assert_eq!(host.output(agent), Some(ready.as_bytes()), "it ran");
        assert_eq!(host.cells_stopped(), (1, 1), "read where it lies");
    }
    host.let_go_on(top);
    assert_eq!(host.cells_stopped(), (0, 0));
    run_until(&mut host, "every line is answered", |h| {
        let out = h.output(agent).expect("live");
        out.iter().filter(|&&b| b == b'\n').count() == 1 + LINES
    });
    for id in [agent, top] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// A thread waits for input while another of its cell spins, and the cell
/// is stopped before, or just after, another cell sends that input: the
/// thread has it once the cell goes on, though the runs in between ended.
fn a_wake_up_before_or_after_the_stop_is_kept() {
    // How far the two get before the mark: which runs first varies.
    for steps in 0..4 {
        let mut host = looking_host();
        let agent = handles_in(&mut host, &[b"echo", b"beside"]);
        let writer = handles_in(&mut host, &[b"input", b"agent", b"hello", b"late"]);
        host.grant(Actor::Host, writer, agent, Rights::INPUT, b"agent")
            .expect("input right");
        until_printed(&mut host, writer, "open\n");
        run_for(&mut host, 20); // the agent's thread waits by then
        go(&mut host, writer);
        for _ in 0..steps {
            host.step();
        }
        if host.finished(agent).is_some() {
            continue; // it had its input before the mark
        }
        host.stop_tree(agent).expect("stopped");
        while host.output(writer) != Some(b"open\nsent\n") || host.cells_stopped().0 == 0 {
            host.step();
        }
        run_for(&mut host, 5);
        assert_eq!(host.cells_stopped(), (1, 1), "{steps} steps");
        assert_eq!(host.output(agent), Some(&b""[..]), "it ran");
        host.let_go_on(agent);
        run_until(&mut host, "the input is lost", |h| {
            h.finished(agent).is_some()
        });
        assert_eq!(output(&host, agent), "echo hello\n", "{steps} steps");
        assert!(host.kill(writer));
    }
}

/// One stop held open beside others that come and go in the same domain,
/// over more cells than twice any table holds: no stopped cell runs, those
/// let go on do, and the walks that would overlap are refused.
fn overlapping_walks_never_run_a_stopped_cell() {
    walks_overlap(); // its executables stay loaded
    let before = free_or_in_heap();
    walks_overlap();
    assert_eq!(free_or_in_heap(), before, "every table freed");
}

fn walks_overlap() {
    let mut host = looking_host();
    let mut held = None;
    let mut others = alloc::vec::Vec::new();
    let top = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 48 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 32));
    let branch = |host: &mut Host| {
        let id = spawn(host, "idle", &[]);
        let limits = Limits {
            memory: 16 << 20,
            cpu_ns: u64::MAX,
            sockets: 12,
            cells: 3,
        };
        let spec = Spec {
            limits,
            ..Spec::default()
        };
        host.adopt(id, top, spec, Actor::Host).expect("a branch");
        id
    };
    let (a, b) = (branch(&mut host), branch(&mut host));
    run_until(&mut host, "all sleep", |h| {
        [top, a, b].into_iter().all(|id| h.waits(id))
    });
    for round in 0..8 {
        let on = if round == 0 { a } else { b };
        let cells = [(); 3].map(|()| {
            let (id, seen) = watched_progress(&mut host);
            place(&mut host, id, on, 4);
            (id, seen)
        });
        let rounds = || {
            let of = |i: usize| cells[i].1.word(0).load(Ordering::Relaxed);
            [of(0), of(1), of(2)]
        };
        host.stop_tree(on).expect("stopped");
        run_until(&mut host, "every cell stops", |h| {
            h.cells_stopped().0 == if round == 0 { 3 } else { 6 }
        });
        let stopped = rounds();
        for (id, why) in [(top, "above"), (on, "at"), (cells[0].0, "below")] {
            assert_eq!(host.stop_tree(id), Err(TreeError::Closing), "{why}");
        }
        let moved = host.reparent(top, HOST, Actor::Host);
        assert_eq!(moved, Err(TreeError::Closing), "moved with its walks");
        run_for(&mut host, 5);
        assert_eq!(rounds(), stopped, "round {round}: a stopped cell ran");
        if round == 0 {
            held = Some((cells, stopped));
            continue;
        }
        host.let_go_on(b);
        assert_eq!(host.cells_stopped(), (3, 1), "round {round}");
        run_until(&mut host, "they go on", |_| {
            rounds().iter().zip(&stopped).all(|(now, then)| now > then)
        });
        for (id, _) in &cells {
            assert!(host.kill(*id));
        }
        others.extend(cells.map(|(id, _)| id));
    }
    assert!(others.len() > 2 * 4, "more cells than a table's places");
    let (cells, stopped) = held.expect("the first round");
    let ran = |i: usize| cells[i].1.word(0).load(Ordering::Relaxed) - stopped[i];
    assert_eq!([ran(0), ran(1), ran(2)], [0; 3], "a stopped cell ran");
    host.let_go_on(a);
    assert_eq!(host.cells_stopped(), (0, 0));
    run_until(&mut host, "the first go on", |_| (0..3).all(|i| ran(i) > 0));
    for id in cells.map(|(id, _)| id).into_iter().chain([a, b, top]) {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Many runnable cells under a mark, none of which ran before: all stop
/// without running, no CPU waits with more to file, and all run once let go
/// on.
fn cells_stop_one_after_another_without_a_wait() {
    const CELLS: usize = 40;
    let mut host = looking_host();
    let cells = [(); CELLS].map(|()| spawn(&mut host, "idle", &[]));
    let top = parent(&mut host, &cells, 1);
    host.stop_tree(top).expect("stopped");
    let waits = prof::get(Count::IdleLooks);
    run_until(&mut host, "every cell stops", |h| {
        let done = h.cells_stopped() == (1 + CELLS, 1);
        let waited = prof::get(Count::IdleLooks) - waits;
        // On several, the others may have waited for the first.
        let one = crate::smp::count() == 1;
        assert!(done || !one || waited == 0, "waited with cells left");
        done
    });
    let all = || cells.iter().copied().chain([top]);
    for id in all() {
        assert_eq!(host.output(id), Some(&b""[..]), "it ran");
    }
    // While the other CPUs look for cells.
    let mut stopped = true;
    run_until(&mut host, "all go on", |h| {
        if core::mem::take(&mut stopped) {
            h.let_go_on(top);
        }
        all().all(|id| h.waits(id))
    });
    assert_eq!(host.cells_stopped(), (0, 0));
    for id in all() {
        assert_eq!(host.output(id), Some(&b"idle\n"[..]));
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// The CPUs that run the threads of one cell leave it once it is under a
/// mark and none joins it again, so that it stops; let go on, it runs.
fn a_gang_under_a_mark_is_left() {
    let mut host = looking_host();
    let gang = spawn(&mut host, "threads", &[b"gang", b"0"]);
    let quota = Quota {
        cpu_ns: 1 << 60, // its CPU time is counted
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(gang, quota));
    let mut marked = false;
    run_until(&mut host, "the gang stops", |h| {
        if !marked && h.cpu_ns(gang).expect("live") > 20 * MS {
            h.stop_tree(gang).expect("stopped");
            marked = true;
        }
        h.cells_stopped().0 == 1
    });
    let used = host.cpu_ns(gang).expect("live");
    run_for(&mut host, 20);
    assert_eq!(host.cells_stopped(), (1, 1));
    assert_eq!(host.cpu_ns(gang), Some(used), "it ran");
    host.let_go_on(gang);
    run_until(&mut host, "the gang goes on", |h| {
        h.cpu_ns(gang).expect("live") > used + 20 * MS
    });
    assert!(host.kill(gang));
}

/// The CPUs that run a cell as it comes under a mark leave it at once, not
/// at the end of their slices: here those would never end.
fn a_closing_gang_stops_within_a_slice() {
    use crate::cost::TICKS;
    let mut host = looking_host();
    // The boot CPU, which asks, runs none of them.
    let others = crate::smp::count() as u32 - 1;
    for (name, args, cpus) in [
        ("threads", &[&b"gang"[..], b"0"][..], 2),
        ("spin", &[][..], 1),
    ] {
        let cpus = others.min(cpus);
        let mut id = spawn(&mut host, name, args);
        // Alone, the boot CPU could take it again after each look, which
        // wakes no other CPU: with one more to run, it wakes one, and the
        // walk is over the one of the two that runs there.
        let mut beside = (cpus == 1).then(|| spawn(&mut host, "spin", &[]));
        let (mut marked, mut left) = (false, false);
        host.run_until(now_ns() + 10_000 * MS, |h| {
            if let Some(beside) = &mut beside
                && h.cpus_on(*beside) != 0
            {
                core::mem::swap(&mut id, beside);
            }
            if !marked && h.cpus_on(id) >= cpus {
                if let Some(beside) = beside.take() {
                    assert!(h.kill(beside));
                }
                // The CPU whose slice just ended takes it again.
                while cpus != 0 && h.cpus_on(id) == 0 {
                    core::hint::spin_loop();
                }
                TICKS.store(u32::MAX, Ordering::Relaxed);
                h.stop_tree(id).expect("stopped");
                marked = true;
            }
            left = marked && h.cells_stopped().0 == 1;
            left
        });
        assert!(marked, "{name} never ran on {cpus} other CPUs");
        assert!(left, "every CPU leaves {name}");
        TICKS.store(2, Ordering::Relaxed);
        host.let_go_on(id);
        assert_eq!(host.cells_stopped(), (0, 0));
        assert!(host.kill(id));
    }
}

/// A subtree promoted out of its domain by a walk's end stays stopped while
/// its cells still have the domain they left in their own records, and goes
/// on in the new one (design D2 and D3 of `tree-in-parts`).
fn a_promoted_cell_whose_move_lags_stays_stopped() {
    // Once with the tree's bookkeeping done at the promotion, once left.
    for lagging in [false, true] {
        promoted_cell_stays_stopped(lagging);
    }
}

fn promoted_cell_stays_stopped(lagging: bool) {
    let mut host = looking_host();
    let limits = |mib: u64, cells| Limits {
        memory: mib << 20,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells,
    };
    let [root, parent, top] = [(); 3].map(|()| spawn(&mut host, "idle", &[]));
    let (below, seen) = watched_progress(&mut host);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 8));
    for (id, under, limits, on_parent_end) in [
        (parent, root, limits(24, 4), OnParentEnd::Cascade),
        (top, parent, limits(16, 2), OnParentEnd::Promote),
        (below, top, limits(4, 0), OnParentEnd::Cascade),
    ] {
        let spec = Spec {
            limits,
            on_parent_end,
            ..Spec::default()
        };
        host.adopt(id, under, spec, Actor::Host).expect("placed");
    }
    run_until(&mut host, "the others sleep", |h| {
        [root, parent, top].into_iter().all(|id| h.waits(id))
    });
    let old = host.tree().domain(below);
    host.end_promoting(parent, top, lagging);
    assert_ne!(host.tree().domain(below), old, "moved in the tree");
    let ran = || seen.word(0).load(Ordering::Relaxed);
    let before = ran();
    assert!(host.finished(below).is_none(), "promoted with its top");
    run_until(&mut host, "it stops", |h| h.cells_stopped() == (1, 1));
    run_for(&mut host, 5);
    assert_eq!(ran(), before, "it ran under a mark");
    host.end_promotion(top, lagging);
    assert_eq!(host.cells_stopped(), (0, 0));
    run_until(&mut host, "it goes on", |_| ran() > before);
    for id in [below, top, root] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}
