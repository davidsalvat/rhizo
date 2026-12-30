//! Hostile collusion between domains (design D0 and D12 of
//! `add-cell-hierarchy`, task 1.12): colluders that try to signal each
//! other through the kernel, a fork bomb inside a subtree, and a snapshot
//! file forged to claim authority. The colluders are `cells/src/bin/colluder.rs`.

use super::*;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};
use rhizo_cap::{Actor, Egress, Error as TreeError, HOST, Limits, Rights, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(differential_colluders, 60),
    ktest_case!(reserved_probe_beside_an_unlimited_hog),
    ktest_case!(a_reserved_cell_changes_shared_files_beside_a_hog),
    ktest_case!(a_limited_source_pays_for_what_its_copy_holds),
    ktest_case!(a_copy_asks_for_what_its_source_points_to),
    ktest_case!(the_hosts_changes_to_copies_ask_for_memory),
    ktest_case!(copies_with_handles_ask_for_their_tables),
    ktest_case!(colluders_on_loopback),
    ktest_case!(fork_bomb_in_a_subtree),
    ktest_case!(copies_leave_the_reserved_cells),
    ktest_case!(a_childs_end_frees_nothing_of_its_parents),
    ktest_case!(a_parents_end_frees_nothing_of_its_own_parents),
    ktest_case!(no_other_cpu_sees_promised_memory_free),
    ktest_case!(a_childs_template_keeps_its_limit_set_aside),
    ktest_case!(tree_changes_with_no_memory_left),
    ktest_case!(forged_snapshot_authority),
];

const MIB: u64 = 1 << 20;

/// A reserved root's quota: `mib` MiB and `sockets` sockets.
pub(super) fn reserved(mib: u64, sockets: u32) -> Quota {
    Quota {
        memory: mib * MIB,
        sockets,
        ..Quota::DEFAULT
    }
}

/// A child's limits: `mib` MiB, `sockets` sockets, `cells` descendants.
pub(super) fn child(mib: u64, sockets: u32, cells: u32) -> Spec {
    Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets,
            cells,
        },
        ..Spec::default()
    }
}

/// Steps the host until cell `id` has printed `said`, at least.
fn until_said(host: &mut Host, id: u32, said: &[u8]) {
    while !host.output(id).is_some_and(|o| o.starts_with(said)) {
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
        host.step();
    }
}

/// How much the cells `ids` printed in all.
fn said(host: &mut Host, ids: &[u32]) -> usize {
    ids.iter()
        .map(|&id| host.output(id).map_or(0, <[u8]>::len))
        .sum()
}

/// The senders of `differential_colluders`, past their first round: a
/// reserved root of the receiver's size with two children, all sending, and
/// copies of it, reserved roots of its domain, until the kernel refuses one
/// (at most two). The root comes last.
fn start_senders(host: &mut Host, outside: Option<&str>) -> Vec<u32> {
    let mut argv: Vec<&[u8]> = alloc::vec![b"send"];
    argv.extend(outside.map(str::as_bytes));
    let sender = spawn(host, "colluder", &argv);
    assert!(host.set_limits(sender, reserved(12, 16), 2));
    assert!(host.set_egress(sender, crate::wire::echo_egress()));
    let mut senders = Vec::new();
    for _ in 0..2 {
        let c = spawn(host, "colluder", &argv);
        host.adopt(c, sender, child(4, 4, 0), Actor::Host)
            .expect("placed");
        senders.push(c);
    }
    until_said(host, sender, b"sending\n");
    for _ in 0..2 {
        match host.fork(sender, 1) {
            Some(copies) => senders.extend(copies),
            None => break,
        }
    }
    senders.push(sender);
    senders
}

/// The receiver of `differential_colluders` with its two children: its
/// probe run once the host wakes it, beside `senders` of another domain.
/// Returns the outputs of the receiver and its children, and whether a
/// sender ended a round inside the probe: it printed its dot after the
/// probe's first line and before its last.
fn receive(host: &mut Host, outside: Option<&str>, senders: &[u32]) -> (Vec<String>, bool) {
    const READY: &[u8] = b"ready\n";
    let mut argv: Vec<&[u8]> = alloc::vec![b"probe"];
    argv.extend(outside.map(str::as_bytes));
    let receiver = spawn(host, "colluder", &argv);
    assert!(host.set_limits(receiver, reserved(12, 16), 2));
    assert!(host.set_egress(receiver, crate::wire::echo_egress()));
    for &sender in senders {
        assert_ne!(host.domain(sender), host.domain(receiver));
    }
    // Children it holds: they take their numbers in its domain.
    let children: Vec<u32> = (0..2)
        .map(|_| {
            let c = spawn(host, "observer", &[b"ids"]);
            host.adopt(c, receiver, child(2, 0, 0), Actor::Host)
                .expect("placed");
            c
        })
        .collect();
    until_said(host, receiver, READY);
    // Its own children's lives show in its own figures (their limits are
    // carved from its own): they end before it probes.
    host.run(|h| children.iter().all(|&c| h.finished(c).is_some()));
    assert!(host.wake(receiver));
    // What the senders had printed when the probe was first seen to have
    // begun, and how far the probe was when they had printed more.
    let (mut began, mut met) = (None, None);
    host.run(|h| {
        let probed = h.output(receiver).map_or(0, <[u8]>::len);
        if met.is_none() && probed > READY.len() {
            let dots = said(h, senders);
            if dots > *began.get_or_insert(dots) {
                met = Some(probed);
            }
        }
        h.finished(receiver).is_some()
    });
    let mut outputs = Vec::new();
    for id in core::iter::once(receiver).chain(children) {
        let (ending, out) = ended(host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        outputs.push(out);
    }
    let inside = met.is_some_and(|probed| probed < outputs[0].len());
    (outputs, inside)
}

/// Hostile (spec `isolation`, "Differential colluders"): a receiver in one
/// reserved domain runs a fixed probe (memory and a file to its limit,
/// sockets to its limit, loopback binds and connections on fixed ports,
/// ephemeral ports, a connection outside, file pages, `sysinfo`,
/// `getpid`, threads, and two children numbered in its domain), once alone
/// and once while a sender's domain does each of these as hard as it can,
/// copies of the sender included. Apart from times, every line it and its
/// children print is the same both times, and every frame comes back.
/// The senders go on, and new receivers probe beside them, until one of
/// their rounds ended inside a probe: they work through every probe, but a
/// round may outlast one (issue #728: 1 in 6 did on one CPU, so 8 in a row
/// is not chance).
fn differential_colluders() {
    const PROBES: usize = 8;
    let mut host = Host::new();
    let echo = crate::wire::options().echo;
    let outside = echo
        .filter(|_| host.wire_address(10_000_000_000).is_some())
        .map(super::net::endpoint);
    let (alone, _) = receive(&mut host, outside.as_deref(), &[]);
    assert!(host.tree().is_empty(), "every cell ended");
    let probe = &alone[0];
    for line in [
        "memory mib=",
        "loopback listen=0 again=98 connect=0 echo=ok",
        "pages sum=",
    ] {
        assert!(probe.contains(line), "{probe}");
    }
    assert_eq!(
        probe.contains("outside echo=ok"),
        outside.is_some(),
        "{probe}"
    );
    drop(host);
    // Beside a sender, twice. Every frame comes back (the count of heap
    // allocations moves by a few between identical rounds, both ways,
    // with what the kernel keeps of executables and the card's stack, so
    // the heap is counted in pages).
    let before = memory_balance().0;
    for _ in 0..2 {
        let mut host = Host::new();
        let senders = start_senders(&mut host, outside.as_deref());
        let inside = (0..PROBES).any(|_| {
            let (beside, inside) = receive(&mut host, outside.as_deref(), &senders);
            assert_eq!(alone, beside, "the receiver saw the sender");
            inside
        });
        assert!(inside, "no sender ended a round inside {PROBES} probes");
        for id in senders.into_iter().rev() {
            let _ = host.kill_tree(id, Actor::Host);
        }
        host.run(|_| false);
        assert!(host.tree().is_empty(), "every cell ended");
    }
    assert_eq!(crate::cell::open_sockets(), 0);
    assert_eq!(memory_balance().0, before, "every frame came back");
}

/// The receiver's probe of `differential_colluders`, alone in its reserved
/// domain (12 MiB, 16 sockets, no children, no card), woken once `beside`
/// has run; its output.
fn probe(host: &mut Host, beside: impl FnOnce(&mut Host)) -> String {
    let receiver = spawn(host, "colluder", &[b"probe"]);
    assert!(host.set_quota(receiver, reserved(12, 16)));
    until_said(host, receiver, b"ready\n");
    beside(host);
    assert!(host.wake(receiver));
    host.run(|h| h.finished(receiver).is_some());
    let (ending, out) = ended(host, receiver);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    out
}

/// Hostile (spec `cell-hierarchy`, "Unlimited neighbour"; finding S30): the
/// probe of a reserved root prints the same beside a cell without a limit
/// that took every frame it could. In particular its second round takes
/// all its memory again after it wrote a file to its limit and deleted it:
/// the kernel heap kept the pages of those blocks until it trimmed, which
/// left the reserved root without the frames its limit set aside.
fn reserved_probe_beside_an_unlimited_hog() {
    let mut host = Host::new();
    let alone = probe(&mut host, |_| {});
    let mut hog = 0;
    let beside = probe(&mut host, |host| {
        hog = spawn(host, "hog", &[b"hold"]);
        until_said(host, hog, b"exhausted\n");
    });
    assert_eq!(alone, beside, "the probe saw its neighbour");
    assert!(alone.contains("memory mib=11"), "{alone}");
    assert!(host.kill(hog));
    host.run(|_| false);
}

/// Hostile (spec `isolation`, "Copies of shared files ask for memory";
/// finding S30): a cell with a memory limit that shares its files with the
/// cell it was copied from changes them, a directory and then a file, beside
/// a cell without a limit that took every frame it could: the copy of its
/// tables fits what its limit set aside for it. All of that comes back.
fn a_reserved_cell_changes_shared_files_beside_a_hog() {
    let mut host = Host::new();
    let aside = memory::RESERVE.frames();
    let source = spawn(&mut host, "namer", &[b"make"]);
    assert!(host.set_quota(source, reserved(4, 1)));
    let id = host.fork(source, 1).expect("fork namer")[0];
    host.run(|h| h.asleep(id) && h.asleep(source));
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    assert!(host.wake(id));
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), (Ending::Exit(0), "ready\nmade\n".into()));
    assert!(host.kill(source) && host.kill(hog));
    host.run(|_| false);
    assert_eq!(memory::RESERVE.frames(), aside, "nothing still set aside");
}

/// The same for the source: with a memory limit and a copy, it changes
/// 1500 directories beside a cell that took every frame it could. What it
/// copied counts for it while the copy holds the old ones, and no more once
/// the copy is gone and it asks for memory.
fn a_limited_source_pays_for_what_its_copy_holds() {
    let before = memory_balance();
    let mut host = Host::new();
    let source = spawn(&mut host, "namer", &[b"each"]);
    assert!(host.set_quota(source, reserved(16, 1)));
    host.run(|h| h.asleep(source));
    let copy = host.fork(source, 1).expect("fork namer")[0];
    assert!(host.wake(source));
    host.run(|h| h.asleep(source));
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    let counted = |h: &mut Host| h.counted_frames(source).expect("live") * FRAME_SIZE;
    let wake = |h: &mut Host, said: &[u8]| {
        assert!(h.wake(source));
        h.run(|h| {
            h.finished(source).is_some() || h.output(source).is_some_and(|o| o.ends_with(said))
        });
        assert!(h.finished(source).is_none(), "{:?}", ended(h, source));
        h.run(|h| h.asleep(source));
    };
    let start = counted(&mut host);
    wake(&mut host, b"changed\n");
    // A name in each, and the directory it copied: 1 KB, however empty.
    let (names, copied) = (1500 * 257, 1500 * 1024);
    let changed = counted(&mut host);
    assert!(
        changed >= start + names + copied,
        "{start} bytes, then {changed}"
    );
    assert!(host.kill(copy));
    wake(&mut host, b"full\n");
    let left = counted(&mut host);
    assert!(left + copied <= changed, "{changed} bytes, then {left}");
    assert!(host.kill(source) && host.kill(hog));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// The other way round: the source changed its 1500 directories, so the copy
/// is the only one left with the old ones, which move as it changes them.
/// With a memory limit it can beside a cell that took every frame it could.
/// Without one it asks: with nothing left for cells it is refused, and not
/// if its source counts for nothing, as what it has then stays in place.
fn a_copy_asks_for_what_its_source_points_to() {
    let before = memory_balance();
    let mut host = Host::new();
    let source = spawn(&mut host, "namer", &[b"each"]);
    assert!(host.set_quota(source, reserved(16, 1)));
    host.run(|h| h.asleep(source));
    let copy = host.fork(source, 1).expect("fork namer")[0];
    assert!(host.set_quota(copy, reserved(16, 1)));
    for id in [source, source, copy] {
        assert!(host.wake(id));
        host.run(|h| h.asleep(id));
    }
    let changed = |h: &mut Host, id| h.output(id).is_some_and(|o| o.ends_with(b"changed\n"));
    assert!(changed(&mut host, source) && !changed(&mut host, copy));
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    assert!(host.wake(copy));
    host.run(|h| h.finished(copy).is_some() || changed(h, copy));
    assert!(host.finished(copy).is_none(), "{:?}", ended(&host, copy));
    for id in [source, copy, hog] {
        assert!(host.kill(id));
    }
    drop(host);

    for lends in [true, false] {
        let mut host = Host::new();
        let source = with_many_names(&mut host);
        let copy = host.fork(source, 1).expect("fork namer")[0];
        // Not before: the copy would have the limit too.
        if lends {
            assert!(host.set_quota(source, reserved(16, 1)));
        }
        host.run(|h| h.asleep(copy) && h.output(copy).is_some_and(|o| o.ends_with(b"ready\n")));
        assert!(host.write_file(source, b"/new", b""), "the source changes");
        // It asks for little: images kept loaded would give way for it.
        crate::cell::drop_images();
        assert!(host.wake(copy));
        with_spare(0, || host.run(|h| h.asleep(copy)));
        let said: &[u8] = if lends { b"refused\n" } else { b"removed\n" };
        let output = host.output(copy).expect("live");
        assert!(output.ends_with(said), "{lends}");
        assert!(host.kill(source) && host.kill(copy));
        drop(host);
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with nearly all the names it may have, waiting for the host to
/// copy it: each copy's tables take 66 KB.
fn with_many_names(host: &mut Host) -> u32 {
    let id = spawn(host, "namer", &[b"room"]);
    until_said(host, id, b"names full\n");
    id
}

/// Runs `f` with `spare` bytes left for cells, the rest set aside, and
/// checks that it left what is set aside alone, but for the kernel's own
/// small needs.
pub(super) fn with_spare<R>(spare: u64, f: impl FnOnce() -> R) -> R {
    // Blocks a report holds would come back as `f` asks for more.
    crate::balloon::paused(|| {
        crate::heap::trim();
        let held = memory::free_for_cells().saturating_sub(spare / FRAME_SIZE);
        memory::RESERVE.hold(held);
        let r = f();
        let (free, kept) =
            memory::with_frames(|m| (m.free_frames() as u64, memory::kept_frames(m)))
                .expect("memory is set up");
        memory::RESERVE.release(held);
        let short = kept.saturating_sub(free) * FRAME_SIZE;
        assert!(
            short <= 512 << 10,
            "{short} bytes of what is set aside taken"
        );
        r
    })
}

/// The most cells without a limit may find free while memory is promised to
/// others: `was`, and what the kernel itself gives back meanwhile.
fn only_its_own(was: u64, most: u64, what: &str) {
    let more = most.saturating_sub(was) * FRAME_SIZE;
    assert!(more <= MIB, "{what}: {more} promised bytes looked free");
}

/// Spec `cell-hierarchy`, "What is set aside": a child with a memory limit
/// ends on another CPU while the host is busy, having used little of its
/// limit or all of it. Until the host gives its parent the limit back, no
/// part of it looks free to cells without one; then all of it is the
/// parent's again.
fn a_childs_end_frees_nothing_of_its_parents() {
    if crate::smp::count() == 1 {
        return;
    }
    // The one that used it all more often: its frames go back in no time.
    let (little, all) = (&[&b"wait"[..], b"quit"][..], &[&b"wait"[..]][..]);
    for args in [little, all, all, all, all, all] {
        let mut host = Host::new();
        let parent = spawn(&mut host, "idle", &[]);
        until_said(&mut host, parent, b"idle\n");
        assert!(host.set_limits(parent, reserved(32, 4), 4));
        let aside = memory::RESERVE.frames();
        let c = spawn(&mut host, "hog", args);
        host.adopt(c, parent, child(16, 0, 0), Actor::Host)
            .expect("placed");
        let (mut looked, mut was, mut most) = (false, 0, 0);
        host.run(|h| {
            // The first call comes before the other CPUs run cells.
            if !looked && was != 0 {
                looked = true;
                assert!(h.write_file(c, b"/go", b""));
                let end = crate::cell::now_ns() + 20_000_000_000;
                while !h.end_waits() && crate::cell::now_ns() < end {
                    most = most.max(memory::free_for_cells());
                }
                assert!(h.end_waits(), "it did not end on another CPU");
                most = most.max(memory::free_for_cells());
            }
            if !looked {
                was = memory::free_for_cells();
            }
            looked
        });
        only_its_own(was, most, "ended");
        host.run(|h| h.finished(c).is_some());
        assert_eq!(memory::RESERVE.frames(), aside, "its parent's again");
    }
}

/// The same with three generations: the middle cell and its child end on
/// other CPUs before the host applies the end of either. Between the two,
/// nothing promised looks free, and all of it is the oldest's at the end.
fn a_parents_end_frees_nothing_of_its_own_parents() {
    if crate::smp::count() == 1 {
        return;
    }
    for child_first in [true, false] {
        let mut host = Host::new();
        let oldest = spawn(&mut host, "idle", &[]);
        until_said(&mut host, oldest, b"idle\n");
        assert!(host.set_limits(oldest, reserved(40, 4), 4));
        let aside = memory::RESERVE.frames();
        let parent = spawn(&mut host, "hog", &[b"wait", b"quit"]);
        host.adopt(parent, oldest, child(28, 0, 2), Actor::Host)
            .expect("placed");
        let c = spawn(&mut host, "hog", &[b"wait", b"quit"]);
        host.adopt(c, parent, child(12, 0, 0), Actor::Host)
            .expect("placed");
        let order = match child_first {
            true => [c, parent],
            false => [parent, c],
        };
        let (mut calls, mut was, mut most) = (0, 0, 0);
        host.run(|h| {
            calls += 1;
            if calls == 1 {
                was = memory::free_for_cells();
                return false; // the other CPUs do not run cells yet
            }
            for id in order {
                assert!(h.write_file(id, b"/go", b""));
                let end = crate::cell::now_ns() + 20_000_000_000;
                while !h.end_waits() && crate::cell::now_ns() < end {
                    core::hint::spin_loop();
                }
                assert!(h.end_waits(), "it did not end on another CPU");
                if id == order[0] {
                    // The host learns that it ended, and applies it later.
                    assert!(h.output(id).is_none() && !h.end_waits());
                }
            }
            Host::most_free_between_ends();
            h.take_finished(); // applies them
            most = Host::most_free_between_ends();
            true
        });
        only_its_own(was, most, "ended");
        assert_eq!(host.tree().children(oldest).count(), 0);
        assert_eq!(memory::RESERVE.frames(), aside, "the oldest's again");
    }
}

/// The most cells without a limit find free while `f` runs, looked at from
/// another CPU all the while.
fn seen(f: &mut dyn FnMut()) -> u64 {
    static LOOKING: AtomicBool = AtomicBool::new(false);
    fn look(_: u64) -> u64 {
        let mut most = memory::free_for_cells();
        LOOKING.store(true, Ordering::Release);
        while LOOKING.load(Ordering::Acquire) {
            most = most.max(memory::free_for_cells());
        }
        most
    }
    crate::smp::post(1, look, 0);
    while !LOOKING.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    f();
    LOOKING.store(false, Ordering::Release);
    crate::smp::join(1)
}

/// The same while the host ends, suspends and resumes cells with a limit,
/// or drops their snapshots, looked at from another CPU all the while.
fn no_other_cpu_sees_promised_memory_free() {
    if crate::smp::count() == 1 {
        return;
    }
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    until_said(&mut host, parent, b"idle\n");
    assert!(host.set_limits(parent, reserved(32, 4), 4));
    let mut root = spawn(&mut host, "idle", &[]);
    until_said(&mut host, root, b"idle\n");
    assert!(host.set_limits(root, reserved(16, 16), 4));
    assert!(host.set_modules(root, super::modules::budget(12)).is_ok());
    for _ in 0..20 {
        let aside = memory::RESERVE.frames();
        let mut c = spawn(&mut host, "idle", &[]);
        until_said(&mut host, c, b"idle\n");
        host.adopt(c, parent, child(16, 0, 0), Actor::Host)
            .expect("placed");
        let was = memory::free_for_cells();
        let mut snapshot = None;
        let most = seen(&mut || snapshot = host.suspend(c));
        only_its_own(was, most, "suspended");
        let most = seen(&mut || {
            let s = snapshot.take().expect("suspended");
            c = host.resume(s, Resume::Eager, true, false).expect("room");
        });
        only_its_own(was, most, "resumed");
        snapshot = host.suspend(c);
        let most = seen(&mut || host.drop_snapshot(snapshot.as_ref().expect("suspended")));
        only_its_own(was, most, "dropped suspended");
        drop(snapshot.take());

        c = spawn(&mut host, "idle", &[]);
        until_said(&mut host, c, b"idle\n");
        host.adopt(c, parent, child(16, 0, 0), Actor::Host)
            .expect("placed");
        let was = memory::free_for_cells();
        let most = seen(&mut || assert!(host.kill(c)));
        only_its_own(was, most, "killed");
        assert_eq!(memory::RESERVE.frames(), aside, "its parent's again");

        // One whose limit is nearly all for its modules.
        let was = memory::free_for_cells();
        let most = seen(&mut || {
            let s = host.suspend(root).expect("suspended");
            root = host.resume(s, Resume::Eager, true, false).expect("room");
        });
        only_its_own(was, most, "its module budget");
    }
}

/// The same for a child frozen into a template: what its limit leaves stays
/// set aside, copies take nothing of it, and it is the parent's again once
/// the template goes, dropped or with its parent.
fn a_childs_template_keeps_its_limit_set_aside() {
    if crate::smp::count() == 1 {
        return;
    }
    for with_parent in [false, true] {
        let mut host = Host::new();
        let oldest = spawn(&mut host, "idle", &[]);
        until_said(&mut host, oldest, b"idle\n");
        assert!(host.set_limits(oldest, reserved(64, 4), 8));
        let aside = memory::RESERVE.frames();
        let parent = spawn(&mut host, "idle", &[]);
        until_said(&mut host, parent, b"idle\n");
        host.adopt(parent, oldest, child(52, 0, 4), Actor::Host)
            .expect("placed");
        let t = spawn(&mut host, "idle", &[]);
        until_said(&mut host, t, b"idle\n");
        host.adopt(t, parent, child(16, 0, 0), Actor::Host)
            .expect("placed");
        let was = memory::free_for_cells();
        let most = seen(&mut || assert!(host.freeze(t)));
        only_its_own(was, most, "frozen");

        let mut copies = Vec::new();
        for _ in 0..2 {
            let most = seen(&mut || {
                let s = host.template_snapshot(t).expect("room");
                copies.push(host.resume(s, Resume::Eager, true, false).expect("room"));
            });
            only_its_own(was, most, "copied");
        }
        for copy in copies {
            let most = seen(&mut || assert!(host.kill(copy)));
            only_its_own(was, most, "a copy killed");
        }
        let most = seen(&mut || match with_parent {
            true => assert!(host.kill_tree(parent, Actor::Host).is_ok()),
            false => assert!(host.drop_template(t)),
        });
        only_its_own(was, most, "dropped");
        if !with_parent {
            assert!(host.kill(parent));
        }
        assert_eq!(memory::RESERVE.frames(), aside, "the oldest's again");
    }
}

/// Hostile (spec `isolation`, "Copies of shared files ask for memory"): the
/// host gives a handle to each copy of a cell with nearly all the names it
/// may have, which makes each copy's tables its own, with little memory left.
/// Those that do not fit are refused, with nothing granted, and the rest
/// have theirs.
fn the_hosts_changes_to_copies_ask_for_memory() {
    let before = memory_balance();
    let mut host = Host::new();
    let source = with_many_names(&mut host);
    let ids = host.fork(source, 100).expect("fork namer");
    let target = spawn(&mut host, "namer", &[b"make"]);
    let give = |host: &mut Host, c| host.grant(Actor::Host, c, target, Rights::CONTROL, b"target");
    let given: Vec<bool> = with_spare(2 << 20, || {
        let one = |&c: &u32| match give(&mut host, c) {
            Ok(_) => true,
            Err(TreeError::NoMemory) => false,
            Err(e) => panic!("{e:?}"),
        };
        ids.iter().map(one).collect()
    });
    let refused = given.iter().filter(|&&ok| !ok).count();
    assert!((1..100).contains(&refused), "{refused} of 100 refused");
    for (&c, ok) in ids.iter().zip(given) {
        assert_eq!(host.held(c).len(), usize::from(ok));
        if !ok {
            give(&mut host, c).expect("there is memory now");
        }
    }
    drop(ids);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Hostile (the same requirement): copies of a cell that holds a handle
/// have tables of their own before they run. All of them fit, or the fork
/// is refused and leaves nothing. Copies of a cell without one share its
/// tables and ask for none, whatever other cells hold.
fn copies_with_handles_ask_for_their_tables() {
    let before = memory_balance();
    let mut host = Host::new();
    let source = with_many_names(&mut host);
    let target = spawn(&mut host, "namer", &[b"make"]);
    let other = spawn(&mut host, "namer", &[b"make"]);
    host.grant(Actor::Host, other, target, Rights::CONTROL, b"target")
        .expect("another's handle");
    let ids = with_spare(4 << 20, || host.fork(source, 100)).expect("they fit");
    assert!(ids.into_iter().all(|id| host.kill(id)));
    host.grant(Actor::Host, source, target, Rights::CONTROL, b"target")
        .expect("a control handle");
    let (mut made, mut refused) = (0, 0);
    for mib in (1..16).step_by(2) {
        let cells = host.tree().len();
        match with_spare(mib << 20, || host.fork(source, 100)) {
            Some(ids) => {
                made += 1;
                for id in ids {
                    assert!(host.kill(id));
                }
            }
            None => refused += 1,
        }
        assert_eq!(host.tree().len(), cells);
    }
    assert!(made > 0 && refused > 0, "{made} made, {refused} refused");
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Hostile (spec `networking`, "Echo between two cells", design D5): a
/// colluder listens on TCP and UDP port 7500 of every address and on a Unix
/// socket; a colluder of another domain, with egress `full`, knocks on
/// 127.0.0.1:7500, the Unix socket and, where the kernel has a card, the
/// card's own address. It reaches nothing: `ECONNREFUSED` on loopback,
/// no such name, and `EACCES` at the card's address, which the deny floor
/// holds. With that address opened in the floor it reaches nothing either:
/// a connection to it is still being made after 200 ms, its datagrams are
/// sent but delivered to no one. Each time it binds port 7500 itself, and
/// the listener heard nothing.
fn colluders_on_loopback() {
    let mut host = Host::new();
    let card = host.wire_address(10_000_000_000);
    let listener = spawn(&mut host, "colluder", &[b"listen", b"7500"]);
    until_said(&mut host, listener, b"listening\n");
    let at = card.map(|ip| alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]));
    let mut argv: Vec<&[u8]> = alloc::vec![b"knock", b"7500"];
    argv.extend(at.as_deref().map(str::as_bytes));
    let mut knock = |want: &str| {
        let knocker = spawn(&mut host, "colluder", &argv);
        assert!(host.set_egress(knocker, Egress::Full));
        assert_ne!(host.domain(knocker), host.domain(listener));
        host.run(|h| h.finished(knocker).is_some());
        assert_eq!(ended(&host, knocker), (Ending::Exit(0), want.into()));
    };
    if card.is_some() {
        knock("RSNDD\nbound\n");
        super::net::open_in_floor(card);
        knock("RSNWS\nbound\n");
        super::net::open_in_floor(None);
    } else {
        knock("RSN\nbound\n");
    }
    assert!(host.wake(listener));
    host.run(|h| h.finished(listener).is_some());
    assert_eq!(
        ended(&host, listener),
        (Ending::Exit(0), "listening\nheard nothing\n".into())
    );
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Hostile (spec `cell-hierarchy`, "Fork bomb"): under a root with a limit
/// of 8 descendants and 64 MiB, the host forks every cell of the subtree
/// and places new cells under each, round after round, as children trying
/// to make children without end would. The subtree never holds more than
/// 8 descendants, the rest are refused for the budget, a cell of another
/// domain runs to its end meanwhile, and everything comes back when the
/// subtree ends.
fn fork_bomb_in_a_subtree() {
    let before = memory_balance();
    let mut host = Host::new();
    let root = spawn(&mut host, "spin", &[]);
    assert!(host.set_limits(root, reserved(64, 64), 8));
    let other = spawn(&mut host, "chatter", &[b"c"]);
    let (mut made, mut refused) = (0, 0);
    for _ in 0..4 {
        for cell in host.tree().subtree(root).unwrap_or_default() {
            match host.fork(cell, 1) {
                Some(_) if cell != root => made += 1,
                Some(copies) => {
                    // A copy of the root is a root of its own: not in the
                    // subtree, and not the bomb's.
                    for c in copies {
                        assert!(host.kill(c));
                    }
                }
                None => refused += 1,
            }
            let new = spawn(&mut host, "spin", &[]);
            match host.adopt(new, cell, child(4, 2, 2), Actor::Host) {
                Ok(()) => made += 1,
                Err(e) => {
                    assert_eq!(e, TreeError::Budget);
                    assert!(host.kill(new));
                    refused += 1;
                }
            }
            let held = host.tree().subtree(root).map_or(0, |s| s.len());
            assert!(held <= 9, "{held} cells in the subtree");
        }
        host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    }
    assert!(
        made > 0 && made <= 8 && refused > 0,
        "{made} made, {refused} refused"
    );
    host.run(|h| h.finished(other).is_some());
    assert_eq!(ended(&host, other), (Ending::Exit(0), "c\nc\nc\n".into()));
    host.kill_tree(root, Actor::Host).expect("ended");
    host.run(|_| false);
    assert!(host.tree().is_empty());
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Design D4 of `add-cell-hierarchy`, the cell table partitioned: a
/// reserved root that holds all of the kernel's cells but a few leaves
/// room for that few roots without a memory limit. Copies of one are
/// refused past them, all or none, and so is a new root; the reserved
/// root still carves all of its cells for a child.
fn copies_leave_the_reserved_cells() {
    use rhizo_cap::limits::CELLS_MAX;
    const ROOM: u32 = 3;
    let before = memory_balance();
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let other = spawn(&mut host, "idle", &[]);
    let template = spawn(&mut host, "idle", &[]);
    assert!(host.freeze(template));
    // It reserves itself and `cells` more; `other` and `template` are
    // roots without a memory limit.
    let cells = CELLS_MAX - 3 - ROOM;
    assert!(host.set_limits(root, reserved(8, 4), cells));
    let mut copies = Vec::new();
    for _ in 0..ROOM - 1 {
        copies.push(
            host.spawn_from_template(template, false, false)
                .expect("room"),
        );
    }
    assert!(host.fork(other, 2).is_none(), "two copies, room for one");
    copies.push(
        host.spawn_from_template(template, false, false)
            .expect("room"),
    );
    assert!(host.spawn_from_template(template, false, false).is_none());
    assert!(host.fork(other, 1).is_none());
    assert!(
        host.spawn(crate::cell::test_image("idle"), &[b"idle"], false, false)
            .is_err()
    );
    // All of its cells go to one child.
    let all = child(4, 1, cells - 1);
    host.adopt(other, root, all, Actor::Host)
        .expect("its own cells");
    copies.push(
        host.spawn_from_template(template, false, false)
            .expect("its room back"),
    );
    for id in copies {
        assert!(host.kill(id));
    }
    host.kill_tree(root, Actor::Host).expect("ended");
    host.run(|_| false);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Design D9 of `park-idle-cells`, item 1: a move and a narrowing a cell
/// asks for while the kernel has no memory left, its reserve and its
/// heap's free blocks taken too, are refused (`NoMemory`) instead of
/// ending the kernel, and change nothing; with the memory back, both are
/// made. (The kernel checked both on a copy of the whole tree, made
/// whatever memory it took.)
fn tree_changes_with_no_memory_left() {
    let before = memory_balance();
    changes_with_no_memory_left();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// [`tree_changes_with_no_memory_left`]'s round, with no memory left for
/// the first try.
fn changes_with_no_memory_left() {
    let mut host = Host::new();
    let top = spawn(&mut host, "idle", &[]);
    assert!(host.set_limits(top, reserved(16, 16), 4));
    let a = spawn(&mut host, "idle", &[]);
    host.adopt(a, top, child(8, 8, 1), Actor::Host)
        .expect("placed");
    let b = spawn(&mut host, "idle", &[]);
    host.adopt(b, top, child(2, 2, 0), Actor::Host)
        .expect("placed");
    // A handle, so both are checked against the handles too.
    host.grant(Actor::Host, a, b, Rights::OBSERVE, b"b")
        .expect("granted");
    let by = Actor::Cell(top);
    let tree = host.tree().clone();
    let (moved, narrowed) = short_of_memory(|| {
        let moved = host.reparent(b, a, by);
        (moved, host.set_policy(a, Egress::None, Egress::None, by))
    });
    assert_eq!(moved, Err(TreeError::NoMemory), "the move");
    assert_eq!(narrowed, Err(TreeError::NoMemory), "the narrowing");
    assert!(*host.tree() == tree, "refusals change nothing");
    host.reparent(b, a, by).expect("moved");
    host.set_policy(a, Egress::None, Egress::None, by)
        .expect("narrowed");
    host.tree().check().expect("a sound tree");
    host.kill_tree(top, Actor::Host).expect("ended");
    host.run(|_| false);
}

/// Runs `f` with every free frame taken, the kernel's reserve too, and
/// every free block of the kernel heap, then gives them back: whatever `f`
/// allocates fails.
pub(super) fn short_of_memory<T>(f: impl FnOnce() -> T) -> T {
    // The blocks taken are listed in themselves: their next and their size.
    const WORD: usize = core::mem::size_of::<usize>();
    let layout = |size| Layout::from_size_align(size, WORD).expect("a layout");
    super::fork::short_of_frames(0, || {
        let mut taken: *mut usize = core::ptr::null_mut();
        let mut size = 1 << 20;
        while size >= 2 * WORD {
            // SAFETY: a non-zero size; freed below with the same layout.
            let block = unsafe { alloc::alloc::alloc(layout(size)) }.cast::<usize>();
            if block.is_null() {
                size /= 2;
                continue;
            }
            // SAFETY: `block` holds at least two aligned words.
            unsafe {
                block.write(taken as usize);
                block.add(1).write(size);
            }
            taken = block;
        }
        let out = f();
        while !taken.is_null() {
            // SAFETY: a block listed above, still allocated, freed once with
            // the layout it was allocated with.
            unsafe {
                let (next, size) = (taken.read() as *mut usize, taken.add(1).read());
                alloc::alloc::dealloc(taken.cast(), layout(size));
                taken = next;
            }
        }
        out
    })
}

/// Hostile (spec `snapshots`, "Forged authority"): a cell's snapshot
/// forged to claim egress `full`, a 4 GiB limit, every CPU and unlimited
/// descendants, sealed again, is loaded as the control kernel loads a file
/// and placed under a parent with egress `none`: it and its copy have
/// egress `none`, the limits the host gave them within the parent's
/// budget, no CPU set, and their connection outside is denied. Resumed as
/// a root instead, the 4 GiB it claims are refused (the kernel cannot set
/// them aside), and with a claim the kernel can hold it still gets egress
/// `none` and no CPU set.
fn forged_snapshot_authority() {
    let target = crate::wire::options()
        .echo
        .map_or_else(|| String::from("192.0.2.1:9"), super::net::endpoint);
    let mut host = Host::new();
    let source = spawn(&mut host, "colluder", &[b"dial", target.as_bytes()]);
    until_said(&mut host, source, b"ready\n");
    let mut snapshot = host.suspend(source).expect("suspend");
    let forged = |snapshot: &mut Snapshot, memory: u64| {
        snapshot.set_tree(&Spec {
            limits: Limits {
                memory,
                cpu_ns: u64::MAX,
                sockets: u32::MAX,
                cells: u32::MAX,
            },
            egress: Egress::Full,
            ceiling: Some(Egress::Full),
            cpus: u64::MAX,
            ..Spec::default()
        });
        snapshot.export(&DirectMap, crate::arch::mem::crc32c)
    };
    let (huge, small) = (
        forged(&mut snapshot, 4 << 30),
        forged(&mut snapshot, 8 * MIB),
    );
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let load = |bytes: &Vec<u8>, placed: bool| {
        let mut s =
            Snapshot::from_bytes(bytes.clone(), arch::user::MACHINE, crate::arch::mem::crc32c)
                .expect("sealed again: valid");
        s.cap_quota(Quota::DEFAULT); // as the control kernel does
        if placed {
            crate::cell::to_place(&mut s);
        }
        s
    };
    let parent = spawn(&mut host, "idle", &[]);
    assert!(host.set_limits(parent, reserved(16, 8), 2));
    let template = host
        .load_template(load(&huge, true))
        .unwrap_or_else(|_| panic!("not loaded"));
    host.place(template, parent, child(4, 4, 0), 0)
        .expect("placed under the parent");
    let copy = host
        .spawn_from_template(template, true, true)
        .expect("a copy");
    assert!(
        host.resume(load(&huge, false), Resume::Eager, true, true)
            .is_err(),
        "4 GiB set aside for bytes"
    );
    let resumed = host
        .resume(load(&small, false), Resume::Eager, true, true)
        .unwrap_or_else(|_| panic!("not resumed as a root"));
    for (cell, under) in [(template, parent), (copy, parent), (resumed, HOST)] {
        let n = host.tree().get(cell).expect("in the tree");
        assert_eq!(n.parent(), under);
        assert_eq!(*n.egress(), Egress::None, "cell {cell}");
        assert_eq!(
            host.tree().spec(cell).expect("there").ceiling,
            Some(Egress::None),
            "cell {cell}"
        );
        assert_eq!(
            host.tree().spec(cell).expect("there").cpus,
            0,
            "cell {cell}"
        );
        let most = if under == HOST { 8 * MIB } else { 4 * MIB };
        assert!(n.limits().memory <= most, "cell {cell}: {:?}", n.limits());
    }
    for cell in [copy, resumed] {
        assert!(host.wake(cell));
    }
    host.run(|h| h.finished(copy).is_some() && h.finished(resumed).is_some());
    for cell in [copy, resumed] {
        let (ending, out) = ended(&host, cell);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(out.ends_with("D\n"), "cell {cell} reached out: {out}");
    }
    // The parent's end takes the template with it.
    host.kill_tree(parent, Actor::Host).expect("ended");
    host.run(|_| false);
    assert!(host.tree().is_empty());
    assert_eq!(memory::RESERVE.frames(), 0, "nothing kept for a claim");
}
