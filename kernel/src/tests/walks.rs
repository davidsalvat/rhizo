//! Walks over a subtree and the cells they stop (spec `cell-hierarchy`,
//! change `tree-in-parts`).

use super::handles::{go, handles_in, output, until_printed};
use super::smp::watched_progress;
use super::*;
use crate::cell::{PART_CELLS, REFUSED_TABLES, WALK_NS, now_ns};
use crate::memory;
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
    ktest_case!(other_domains_keep_their_slices_during_a_kill),
    ktest_case!(a_forking_cell_under_a_killed_top),
    ktest_case!(a_kill_gives_back_what_its_cells_had),
    ktest_case!(a_cell_that_ends_above_two_kills_keeps_what_they_give_back),
    ktest_case!(a_kill_reaches_a_cell_that_just_ended),
    ktest_case!(a_kill_without_memory_for_its_table_goes_on),
    ktest_case!(kills_take_turns),
    ktest_case!(a_part_ends_a_cell_whatever_its_time),
    ktest_case!(a_cell_that_ends_above_a_kill_goes_after_it),
    ktest_case!(a_cell_exiting_above_thousands_ends_them_by_parts),
    ktest_case!(cells_below_an_ended_one_run_until_they_are_counted),
    ktest_case!(an_end_that_promotes_a_cell_is_applied_whole),
    ktest_case!(cpu_time_of_what_ends_with_a_cell_is_its_parents),
    ktest_case!(a_kill_beside_a_stream_of_small_ends),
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

/// A family of `cells` sleeping cells below a sleeping one: all of them,
/// the top first.
fn family(host: &mut Host, cells: usize) -> Vec<u32> {
    let below: Vec<u32> = (0..cells).map(|_| spawn(host, "idle", &[])).collect();
    let top = spawn(host, "idle", &[]);
    let quota = Quota {
        memory: (8 + cells as u64) << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 64));
    for &id in &below {
        place(host, id, top, 1);
    }
    let all: Vec<u32> = [top].into_iter().chain(below).collect();
    run_until(host, "they sleep", |h| all.iter().all(|&id| h.waits(id)));
    all
}

/// A root of 56 MiB, and [`family`] below it in 44 of them, once nothing
/// else than the root's own was carved (`carve` is told the root).
fn family_below(
    host: &mut Host,
    cells: usize,
    carve: impl FnOnce(&mut Host, u32),
) -> (u32, Vec<u32>) {
    let [root, top] = [(); 2].map(|()| spawn(host, "idle", &[]));
    let quota = Quota {
        memory: 56 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 128));
    let below: Vec<u32> = (0..cells).map(|_| spawn(host, "idle", &[])).collect();
    let all: Vec<u32> = [top].into_iter().chain(below).collect();
    run_until(host, "they sleep", |h| {
        all.iter().chain([&root]).all(|&id| h.waits(id))
    });
    carve(host, root);
    let limits = Limits {
        memory: 44 << 20,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells: 64,
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(top, root, spec, Actor::Host).expect("placed");
    for &id in &all[1..] {
        place(host, id, top, 1);
    }
    (root, all)
}

/// How many of `cells` still have a node in the tree.
fn left(host: &Host, cells: &[u32]) -> usize {
    let tree = host.tree();
    cells.iter().filter(|&&id| tree.get(id).is_some()).count()
}

/// The next part of the open walks at once: no cell runs meanwhile.
fn part(host: &mut Host) -> bool {
    loop {
        let before = host.tree().iter().count();
        let due = host.go_on_walks();
        if host.tree().iter().count() != before {
            return true;
        }
        if due.is_none() {
            return false;
        }
    }
}

/// Spec `cell-hierarchy`, "Other domains keep their time": the kill goes by
/// parts, each of a bounded number of cells, none before cells had as long
/// as the last one took, and a cell of another domain goes on meanwhile.
fn other_domains_keep_their_slices_during_a_kill() {
    let mut host = looking_host();
    let (other, seen) = watched_progress(&mut host);
    let cells = family(&mut host, 5 * PART_CELLS);
    let ran = || seen.word(0).load(Ordering::Relaxed);
    assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    assert_eq!(left(&host, &cells), cells.len(), "nothing ended yet");
    let (mut parts, mut before) = (0, cells.len());
    let mut last = ran();
    run_until(&mut host, "the kill ends", |h| {
        // Every part waits here for the other cell to have run.
        if ran() == last {
            return false;
        }
        let due = h.go_on_walks();
        let now = left(h, &cells);
        assert!(before - now <= PART_CELLS, "a part of {}", before - now);
        if now != before {
            (parts, last) = (parts + 1, ran());
        }
        before = now;
        if let Some(due) = due {
            if now_ns() < due {
                h.go_on_walks();
                // Unless its time has come since.
                assert!(now_ns() >= due || left(h, &cells) == now, "too soon");
                before = left(h, &cells);
            }
            h.ask_by(due);
        }
        due.is_none()
    });
    assert_eq!(left(&host, &cells), 0);
    assert!(parts >= 5, "{parts} parts");
    for id in cells {
        assert!(host.finished(id).is_some(), "{id} is reported ended");
    }
    assert!(host.kill(other));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "A cell forking in a loop under a killed top":
/// nothing is made below the top once the kill began, and the kill ends
/// with none of the subtree left.
fn a_forking_cell_under_a_killed_top() {
    let mut host = looking_host();
    let asker = spawn(&mut host, "asker", &[b"child"]);
    let cells: Vec<u32> = (0..2 * PART_CELLS)
        .map(|_| spawn(&mut host, "idle", &[]))
        .collect();
    let top = parent(&mut host, &cells, 1);
    let limits = Limits {
        memory: 16 << 20,
        cpu_ns: u64::MAX,
        sockets: 16, // its kernel endpoint, and its child's 8
        cells: 4,
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(asker, top, spec, Actor::Host).expect("placed");
    host.grant_kernel(asker, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    run_until(&mut host, "it sleeps", |h| h.asleep(asker));
    assert!(host.wake(asker));
    // The child it is given exits.
    let mut made = false;
    run_until(&mut host, "it made a child", |h| {
        made |= (h.take_finished().iter()).any(|f| f.ending == Ending::Exit(0));
        made
    });
    run_until(&mut host, "it sleeps again", |h| h.asleep(asker));
    let nodes = host.tree().iter().count();
    assert_eq!(host.begin_kill(top, Actor::Host), Ok(false));
    // Sealed, its cells still run: it asks again, is refused and exits.
    assert!(host.wake(asker));
    run_until(&mut host, "it is refused", |h| h.finished(asker).is_some());
    assert_eq!(host.finished(asker).unwrap().ending, Ending::Exit(1));
    assert_eq!(host.tree().iter().count(), nodes, "dead nodes stay");
    run_until(&mut host, "the kill ends", |h| h.go_on_walks().is_none());
    assert!(host.tree().is_empty());
}

/// A kill leaves its top's parent all it had carved for the subtree, and
/// what was set aside for its cells, those that ended by themselves
/// meanwhile and those suspended included.
fn a_kill_gives_back_what_its_cells_had() {
    let mut host = looking_host();
    let mut had = None;
    let (root, cells) = family_below(&mut host, 3 * PART_CELLS, |h, root| {
        had = Some((h.tree().own(root), memory::RESERVE.frames()));
    });
    let (own, aside) = had.expect("before it was carved");
    assert_ne!(host.tree().own(root), own);
    let snapshot = host.suspend(cells[1]).expect("suspended");
    assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    for id in [cells[0], cells[9], cells[20]] {
        assert!(host.kill(id));
    }
    assert_eq!(left(&host, &cells), cells.len(), "dead nodes stay");
    // Nothing of the subtree runs from here on: each cell that ends leaves
    // all it was given set aside, until its top's parent gets it.
    let ns = WALK_NS.swap(u64::MAX, Ordering::Relaxed);
    let mut held = memory::RESERVE.frames();
    while part(&mut host) {
        host.tree().check().expect("consistent");
        let now = memory::RESERVE.frames();
        assert!(now >= held, "{} frames given away", held - now);
        held = now;
        if left(&host, &cells) == 1 {
            assert_eq!(now, aside, "what the top keeps for its parent");
        }
    }
    WALK_NS.store(ns, Ordering::Relaxed);
    assert_eq!(left(&host, &cells), 0);
    assert_eq!(host.tree().own(root), own, "its budget");
    assert_eq!(memory::RESERVE.frames(), aside, "what was set aside");
    drop(snapshot);
    assert!(host.kill(root));
}

/// A cell ends above two kills: until both are over, what the first one
/// gives back stays set aside for the cell's own parent, which lives.
fn a_cell_that_ends_above_two_kills_keeps_what_they_give_back() {
    let mut host = looking_host();
    let [parent, ends] = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    let quota = Quota {
        memory: 72 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 128));
    let tops: [Vec<u32>; 2] = [2, 4].map(|parts| {
        let cells = 0..=parts * PART_CELLS;
        cells.map(|_| spawn(&mut host, "idle", &[])).collect()
    });
    let all: Vec<u32> = tops.iter().flatten().copied().chain([ends]).collect();
    run_until(&mut host, "they sleep", |h| {
        all.iter().chain([&parent]).all(|&id| h.waits(id))
    });
    let (own, aside) = (host.tree().own(parent), memory::RESERVE.frames());
    let mut below = |id, parent, mib: u64, cells| {
        let limits = Limits {
            memory: mib << 20,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells,
        };
        let spec = Spec {
            limits,
            ..Spec::default()
        };
        host.adopt(id, parent, spec, Actor::Host).expect("placed");
    };
    below(ends, parent, 64, 100);
    for cells in &tops {
        below(cells[0], ends, cells.len() as u64 + 4, 40);
        for &id in &cells[1..] {
            below(id, cells[0], 1, 0);
        }
    }
    for cells in &tops {
        assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    }
    assert!(host.kill(ends));
    let ns = WALK_NS.swap(u64::MAX, Ordering::Relaxed);
    let mut held = memory::RESERVE.frames();
    let mut one_over = false;
    while part(&mut host) {
        host.tree().check().expect("consistent");
        let now = memory::RESERVE.frames();
        assert!(now >= held, "{} frames given away", held - now);
        held = now;
        one_over |= left(&host, &[tops[0][0], tops[1][0]]) == 1;
    }
    WALK_NS.store(ns, Ordering::Relaxed);
    assert!(one_over, "parts between the ends of the two");
    assert_eq!(left(&host, &all), 0);
    assert_eq!(host.tree().own(parent), own, "its budget");
    assert_eq!(memory::RESERVE.frames(), aside, "what was set aside");
    assert!(host.kill(parent));
}

/// A walk comes to a cell that ended on another CPU, which the host was not
/// told of yet: it is reported ended by itself, once.
fn a_kill_reaches_a_cell_that_just_ended() {
    if crate::smp::count() == 1 {
        return; // nothing ends there behind the host
    }
    let mut host = looking_host();
    let cells = family(&mut host, 2 * PART_CELLS);
    let ends = spawn(&mut host, "sleeper", &[b"3600000"]);
    run_until(&mut host, "it sleeps", |h| h.asleep(ends));
    let room = Limits {
        memory: 1 << 20,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells: 0,
    };
    let spec = Spec {
        limits: room,
        ..Spec::default()
    };
    host.adopt(ends, cells[0], spec, Actor::Host)
        .expect("placed");
    assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    run_until(&mut host, "the kill is over", |h| {
        if !h.others_idle() {
            return false; // the first look comes before the others start
        }
        assert!(h.wake(ends)); // an idle one takes it
        while !h.ends_unseen() {
            core::hint::spin_loop();
        }
        while part(h) {}
        true
    });
    let records = host.take_finished();
    let of = |id| records.iter().filter(move |f| f.id == id);
    assert_eq!(of(ends).count(), 1);
    assert_ne!(of(ends).next().unwrap().ending, Ending::Killed);
    assert!(cells.iter().all(|&id| of(id).count() == 1));
    assert!(host.tree().is_empty());
}

/// Without memory for its table a kill is not refused: its cells run until
/// it reaches them, in one turn of the host, which goes by parts again
/// once the table is there.
fn a_kill_without_memory_for_its_table_goes_on() {
    let mut host = looking_host();
    let cells = family(&mut host, 5 * PART_CELLS);
    let all = cells.len();
    assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    REFUSED_TABLES.store(3, Ordering::Relaxed);
    assert!(part(&mut host));
    assert_eq!(REFUSED_TABLES.load(Ordering::Relaxed), 0);
    let ended = all - left(&host, &cells);
    assert!((3 * PART_CELLS..=3 * PART_CELLS + 1).contains(&ended));
    assert_eq!(host.cells_stopped().1, 1, "marked now");
    while part(&mut host) {}
    assert_eq!(host.cells_stopped(), (0, 0));
    assert!(host.tree().is_empty());
}

/// Two kills take turns, one part each, and the part in which one ends
/// goes on with the other (design D5 of `tree-in-parts`). A small one ends
/// at once.
fn kills_take_turns() {
    let mut host = looking_host();
    let [a, b] = [3 * PART_CELLS - 4, 4 * PART_CELLS].map(|n| family(&mut host, n - 1));
    let small = family(&mut host, 2);
    assert_eq!(host.begin_kill(a[0], Actor::Host), Ok(false));
    assert_eq!(host.begin_kill(b[0], Actor::Host), Ok(false));
    assert_eq!(host.begin_kill(small[0], Actor::Host), Ok(true));
    assert_eq!(left(&host, &small), 0);
    for (id, why) in [(a[0], "at its top"), (a[1], "below it")] {
        let again = host.begin_kill(id, Actor::Host);
        assert_eq!(again, Err(TreeError::Closing), "{why}");
    }
    let ns = WALK_NS.swap(u64::MAX, Ordering::Relaxed);
    let mut seen = Vec::new();
    while part(&mut host) {
        seen.push((left(&host, &a), left(&host, &b)));
    }
    let p = PART_CELLS;
    assert_eq!(
        seen,
        [
            (2 * p - 4, 4 * p),
            (2 * p - 4, 3 * p),
            (p - 4, 3 * p),
            (p - 4, 2 * p),
            (0, 2 * p - 4),
            (0, p - 4),
            (0, 0),
        ]
    );
    WALK_NS.store(ns, Ordering::Relaxed);
    assert!(host.tree().is_empty());
}

/// A part goes on to no other cell once its time is over, and ends one
/// however little it has.
fn a_part_ends_a_cell_whatever_its_time() {
    let mut host = looking_host();
    let cells = family(&mut host, 2 * PART_CELLS);
    assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    let ns = WALK_NS.swap(0, Ordering::Relaxed);
    for gone in 1..=cells.len() {
        assert!(part(&mut host));
        assert_eq!(left(&host, &cells), cells.len() - gone);
    }
    WALK_NS.store(ns, Ordering::Relaxed);
    assert!(host.tree().is_empty());
    // Its last part did not look further.
    assert!(!part(&mut host));
}

/// A cell that ends above an open kill is reported ended at once and
/// leaves the tree once the kill is done, with its policy applied then.
fn a_cell_that_ends_above_a_kill_goes_after_it() {
    let mut host = looking_host();
    let (root, cells) = family_below(&mut host, 2 * PART_CELLS, |_, _| {});
    let beside = spawn(&mut host, "idle", &[]);
    place(&mut host, beside, root, 4);
    assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
    assert!(host.kill(root));
    assert!(host.finished(root).is_some(), "reported at once");
    assert!(host.finished(beside).is_none(), "its policy waits");
    assert!(host.tree().get(root).is_some());
    while part(&mut host) {}
    assert!(host.finished(beside).is_some(), "it cascades");
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`: what ends with a cell above many goes by parts,
/// each of a bounded number of cells, and every one is reported once. Its
/// parent gets back what an end with no walk gives back, and until then
/// nobody else what was set aside. Above a few, they end at once.
fn a_cell_exiting_above_thousands_ends_them_by_parts() {
    let mut host = looking_host();
    host.end_by_parts();
    let few = family(&mut host, PART_CELLS - 1);
    assert!(host.kill(few[0]));
    assert_eq!(left(&host, &few), 0, "a part's worth at once");
    assert_eq!(host.go_on_walks(), None);

    let mut had = None;
    let (root, cells) = family_below(&mut host, 3 * PART_CELLS, |h, root| {
        had = Some((h.tree().own(root), memory::RESERVE.frames()));
    });
    let (own, aside) = had.expect("before it was carved");
    let snapshot = host.suspend(cells[1]).expect("suspended");
    host.take_finished();
    assert!(host.kill(cells[0]));
    assert!(host.finished(cells[0]).is_some(), "reported at once");
    assert!(host.kill(cells[9]), "it runs until its turn");
    assert_eq!(left(&host, &cells), cells.len());
    let ns = WALK_NS.swap(u64::MAX, Ordering::Relaxed);
    let (mut held, mut before) = (memory::RESERVE.frames(), cells.len());
    while part(&mut host) {
        host.tree().check().expect("consistent");
        let (now, nodes) = (memory::RESERVE.frames(), left(&host, &cells));
        assert!(now >= held, "{} frames given away", held - now);
        assert!(before - nodes <= PART_CELLS, "{} at once", before - nodes);
        (held, before) = (now, nodes);
    }
    WALK_NS.store(ns, Ordering::Relaxed);
    assert_eq!(before, 0);
    assert_eq!(host.tree().own(root), own, "its budget");
    assert_eq!(memory::RESERVE.frames(), aside, "what was set aside");
    let records = host.take_finished();
    for id in cells {
        let of = records.iter().filter(|f| f.id == id);
        assert_eq!(of.count(), 1, "{id} reported once");
    }
    drop(snapshot);
    assert!(host.kill(root));
    assert!(host.tree().is_empty());
}

/// Between a cell's end and the count of those that end with it they go on
/// running, but nothing is made or moved below it, nor moved out; once
/// counted they stop.
fn cells_below_an_ended_one_run_until_they_are_counted() {
    let mut host = looking_host();
    host.end_by_parts();
    let (runs, seen) = watched_progress(&mut host);
    // The first child placed is the last one a walk comes to.
    let top = parent(&mut host, &[runs], 2);
    let below = spawn(&mut host, "idle", &[]);
    place(&mut host, below, top, 1);
    for _ in 0..PART_CELLS {
        let id = spawn(&mut host, "idle", &[]);
        place(&mut host, id, top, 1);
    }
    let late = spawn(&mut host, "idle", &[]);
    let ran = || seen.word(0).load(Ordering::Relaxed);
    assert!(host.kill(top));
    let before = ran();
    run_until(&mut host, "it goes on", |_| ran() > before + 1);
    for parent in [top, below] {
        let placed = host.adopt(late, parent, Spec::default(), Actor::Host);
        assert_eq!(placed, Err(TreeError::Closing), "made below");
        let moved = host.reparent(late, parent, Actor::Host);
        assert_eq!(moved, Err(TreeError::Closing), "moved below");
    }
    let out = host.reparent(below, HOST, Actor::Host);
    assert_eq!(out, Err(TreeError::Closing), "moved out");
    let ns = WALK_NS.swap(0, Ordering::Relaxed);
    assert!(part(&mut host));
    assert!(host.tree().get(runs).is_some(), "not ended yet");
    run_for(&mut host, 20); // it leaves its CPU
    let stopped = ran();
    run_for(&mut host, 50);
    assert_eq!(ran(), stopped, "it stopped");
    WALK_NS.store(ns, Ordering::Relaxed);
    while part(&mut host) {}
    assert!(host.kill(late));
    assert!(host.tree().is_empty());
}

/// An end that promotes a cell, found last, is applied whole and leaves no
/// seal: cells that ended meanwhile, below the promoted one too, take
/// their own children with them, and the promoted one, refused a child
/// until then, gets one.
fn an_end_that_promotes_a_cell_is_applied_whole() {
    let mut host = looking_host();
    host.end_by_parts();
    let promoted = spawn(&mut host, "asker", &[b"child", b"goes-on"]);
    let top = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 64 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 64));
    let limits = |mib: u64, sockets, cells| Limits {
        memory: mib << 20,
        cpu_ns: u64::MAX,
        sockets,
        cells,
    };
    // The first child placed is the last one a walk comes to.
    let spec = Spec {
        limits: limits(24, 16, 4),
        on_parent_end: OnParentEnd::Promote,
        ..Spec::default()
    };
    host.adopt(promoted, top, spec, Actor::Host)
        .expect("placed");
    host.grant_kernel(promoted, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    // One cell with a child below the top, one below the promoted cell.
    let [(ends, under), (inside, below)] = [top, promoted].map(|parent| {
        let [id, child] = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
        let spec = Spec {
            limits: limits(4, 0, 1),
            ..Spec::default()
        };
        host.adopt(id, parent, spec, Actor::Host).expect("placed");
        place(&mut host, child, id, 1);
        (id, child)
    });
    let cells: Vec<u32> = (0..PART_CELLS)
        .map(|_| {
            let id = spawn(&mut host, "idle", &[]);
            place(&mut host, id, top, 1);
            id
        })
        .collect();
    run_until(&mut host, "it sleeps", |h| h.asleep(promoted));
    assert!(host.kill(top));
    assert!(host.wake(promoted));
    let refused = |h: &mut Host| h.output(promoted) == Some(&b"refused 11\n"[..]);
    run_until(&mut host, "refused", |h| refused(h) && h.asleep(promoted));
    for (id, child) in [(ends, under), (inside, below)] {
        assert!(host.kill(id));
        assert!(host.finished(id).is_some());
        assert!(host.finished(child).is_none(), "its end waits");
    }

    assert_eq!(host.go_on_walks(), None, "whole, and no walk left");
    host.tree().check().expect("consistent");
    assert_eq!(host.tree().iter().count(), 1);
    assert!(host.tree().get(promoted).is_some_and(|n| n.is_root()));
    let records = host.take_finished();
    for id in cells.into_iter().chain([top, ends, under, inside, below]) {
        let of = records.iter().filter(|f| f.id == id);
        assert_eq!(of.count(), 1, "{id} reported once");
    }
    assert!(host.wake(promoted));
    run_until(&mut host, "it made a child", |h| {
        (h.take_finished().iter()).any(|f| f.ending == Ending::Exit(0))
    });
    assert!(host.kill(promoted));
    assert!(host.tree().is_empty());
}

/// The parent of a cell that ended pays the CPU time of all that ended with
/// it, by parts or whole, of one that ended while it was counted too.
fn cpu_time_of_what_ends_with_a_cell_is_its_parents() {
    const S: u64 = 1_000 * MS;
    for on_parent_end in [OnParentEnd::Cascade, OnParentEnd::Promote] {
        let mut host = looking_host();
        host.end_by_parts();
        let root = spawn(&mut host, "idle", &[]);
        let quota = Quota {
            memory: 48 << 20,
            cpu_ns: 100 * S,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(root, quota, 64));
        let own = host.tree().own(root).expect("a cell").cpu_ns;
        let mut below = |parent, mib: u64, cpu_ns, cells, on_parent_end| {
            let id = spawn(&mut host, "idle", &[]);
            let limits = Limits {
                memory: mib << 20,
                cpu_ns,
                sockets: 0,
                cells,
            };
            let spec = Spec {
                limits,
                on_parent_end,
                ..Spec::default()
            };
            host.adopt(id, parent, spec, Actor::Host).expect("placed");
            id
        };
        let top = below(root, 40, 90 * S, 32, OnParentEnd::Cascade);
        let kept = below(top, 1, S, 0, on_parent_end);
        let cells: Vec<u32> = (0..2 * PART_CELLS)
            .map(|_| below(top, 1, S, 0, OnParentEnd::Cascade))
            .collect();
        let all: Vec<u32> = cells.iter().copied().chain([kept, top]).collect();
        run_until(&mut host, "they sleep", |h| {
            all.iter().all(|&id| h.waits(id))
        });
        assert!(host.kill(top));
        assert!(host.kill(cells[3]));
        while part(&mut host) {}
        let records = host.take_finished();
        let used: u64 = (records.iter().filter(|f| all.contains(&f.id)))
            .map(|f| f.cpu_ns)
            .sum();
        let gone = match on_parent_end {
            OnParentEnd::Cascade => 0,
            OnParentEnd::Promote => S, // its limit went with it
        };
        assert!(used != 0);
        let left = host.tree().own(root).expect("a cell").cpu_ns;
        assert_eq!(left, own - gone - used, "{on_parent_end:?}");
    }
}

/// Design D5 of `tree-in-parts`, "Turns": cells that keep ending above a
/// few others open no walk, so a kill beside them takes as many parts as
/// alone.
fn a_kill_beside_a_stream_of_small_ends() {
    let mut host = looking_host();
    host.end_by_parts();
    let ns = WALK_NS.swap(u64::MAX, Ordering::Relaxed);
    let [alone, beside] = [false, true].map(|stream| {
        let cells = family(&mut host, 4 * PART_CELLS);
        assert_eq!(host.begin_kill(cells[0], Actor::Host), Ok(false));
        let mut parts = 0;
        loop {
            if stream {
                let small = family(&mut host, 1);
                assert!(host.kill(small[0]));
                assert_eq!(left(&host, &small), 0, "at once");
            }
            if !part(&mut host) {
                return parts;
            }
            parts += 1;
        }
    });
    WALK_NS.store(ns, Ordering::Relaxed);
    assert_eq!(beside, alone);
    assert!(host.tree().is_empty());
}
