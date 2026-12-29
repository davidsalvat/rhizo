//! The cell hierarchy (spec `cell-hierarchy`, change `add-cell-hierarchy`).

use super::*;
use rhizo_cap::{Actor, Egress, Error as TreeError, HOST, Limits, OnParentEnd, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(identifiers_are_per_domain),
    ktest_case!(identifiers_are_never_used_twice),
    ktest_case!(a_number_no_cell_has_finds_no_cell),
    ktest_case!(a_cell_leaves_the_host_identifiers),
    ktest_case!(a_domain_leaves_identifiers_to_the_others),
    ktest_case!(a_domain_out_of_numbers_keeps_its_cells),
    ktest_case!(a_limit_refused_after_its_admission_sets_nothing_aside),
    ktest_case!(a_placed_cell_keeps_its_thread),
    ktest_case!(a_restored_cell_keeps_its_thread),
    ktest_case!(tree_operations),
    ktest_case!(policies_narrowed_without_memory_stay),
    ktest_case!(cascade_and_promote),
    ktest_case!(a_child_that_ends_during_its_move),
    ktest_case!(an_end_told_to_the_host_leaves_its_room),
    ktest_case!(children_promoted_as_they_end),
    ktest_case!(a_child_told_gone_leaves_its_room),
    ktest_case!(files_count_in_the_memory_limit),
    ktest_case!(a_reserved_root_keeps_its_memory),
    ktest_case!(files_count_after_a_resume),
    ktest_case!(tables_count_once_after_a_resume),
    ktest_case!(pages_no_longer_shared_count_as_they_come_back),
    ktest_case!(memory_lowered_while_suspended_holds),
    ktest_case!(memory_raised_while_suspended_holds),
    ktest_case!(sockets_limited_while_suspended_hold),
    ktest_case!(cpu_time_limited_while_suspended_holds),
    ktest_case!(a_limited_root_restored_elsewhere_copies_within_its_limit),
    ktest_case!(a_cell_past_its_limit_comes_back_whole),
    ktest_case!(copies_of_a_root_without_room_leave_nothing),
    ktest_case!(what_is_set_aside_is_what_a_family_leaves),
    ktest_case!(channels_count_for_the_parent_of_their_maker),
    ktest_case!(channels_of_a_root_that_ended_take_no_more),
    ktest_case!(a_suspended_cell_keeps_what_it_holds),
    ktest_case!(a_reserved_root_copies_file_pages),
    ktest_case!(a_copy_wipes_pages_within_its_limit),
    ktest_case!(a_copy_never_shows_wiped_pages),
    ktest_case!(kernel_endpoint_requests),
    ktest_case!(endless_requests_do_not_hold_the_host),
    ktest_case!(children_from_inside),
    ktest_case!(a_cell_without_a_memory_limit_cannot_multiply),
    ktest_case!(a_revoked_handle_reaches_no_other_cell),
    ktest_case!(fork_bomb_from_inside),
    ktest_case!(child_cannot_escape),
    ktest_case!(image_cache_untouched_by_cells),
    ktest_case!(a_list_goes_in_small_parts_when_memory_is_short),
];

const MIB: u64 = 1 << 20;

/// A root's quota of `mib` MiB.
pub(super) fn quota(mib: u64) -> Quota {
    Quota {
        memory: mib * MIB,
        ..Quota::DEFAULT
    }
}

/// A child's limits: `mib` MiB, 16 sockets, `cells` descendants.
pub(super) fn child(mib: u64, cells: u32) -> Spec {
    Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        ..Spec::default()
    }
}

/// A cell that sleeps until it is ended.
fn idle(host: &mut Host) -> u32 {
    spawn(host, "idle", &[])
}

/// Spec `cells`, "Identifiers are never used twice": past the last one no
/// cell is made in any way or moved, and cells still end, their children
/// promoted into domains of their own.
fn identifiers_are_never_used_twice() {
    // The four made below, then none.
    let next = crate::cell::set_next_id(u32::MAX - 2 * rhizo_cap::limits::CELLS_MAX - 4);
    let mut host = Host::new();
    let [parent, a, b, asleep] = [(); 4].map(|()| idle(&mut host));
    assert!(host.set_limits(parent, quota(64), 8));
    let spec = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(16, 0)
    };
    for id in [a, b] {
        host.adopt(id, parent, spec.clone(), Actor::Host)
            .expect("placed");
    }
    let snapshot = host.suspend(asleep).expect("suspended");

    let image = crate::cell::test_image("idle");
    let refused = Err(rhizo_cell::elf::ElfError::OutOfMemory);
    assert_eq!(host.spawn(image, &[b"idle"], true, true), refused);
    assert_eq!(host.fork(a, 2).unwrap_or_default(), []);
    let resumed = host.resume(snapshot, Resume::Eager, true, true);
    assert!(resumed.is_err(), "resumed with an identifier used before");
    let moved = host.reparent(a, HOST, Actor::Host);
    assert_eq!(moved, Err(TreeError::NoMemory));

    assert!(host.kill(parent));
    let domain = |id| host.tree().domain(id).expect("promoted");
    let mut ids = [parent, a, b, asleep, domain(a), domain(b)];
    ids.sort_unstable();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?} has one twice");
    assert!(ids[0] != 0);
    for id in [a, b] {
        assert!(host.kill(id));
    }
    drop(host);
    crate::cell::set_next_id(next);
}

/// A host operation on a number that no cell has finds no cell: 0, which is
/// never one's, and one not given out yet.
fn a_number_no_cell_has_finds_no_cell() {
    let mut host = Host::new();
    let id = idle(&mut host);
    for none in [0, id + 1] {
        assert_eq!(host.cpus_on(none), 0, "no CPU runs cell {none}");
        assert_eq!(host.charged_frames(none), None);
        assert!(host.suspend(none).is_none());
        assert!(!host.kill(none));
        host.charge_moved(none, 1);
    }
    assert!(host.kill(id), "the cell there is");
}

/// Hostile, spec `cells`, "A cell leaves the host identifiers": a cell gets
/// the one child that is a sixteenth of what is left, and once half are given
/// none and moves none, and the host still makes, forks, resumes and moves
/// cells.
fn a_cell_leaves_the_host_identifiers() {
    const HALF: u32 = 1 << 31;
    // The four made below leave 16: one child, then none.
    const FIRST: u32 = HALF - 20;
    let next = crate::cell::set_next_id(FIRST);
    let mut host = Host::new();
    let asker = spawn(&mut host, "asker", &[b"child"]);
    let [parent, moved, asleep] = [(); 3].map(|()| idle(&mut host));
    assert!(host.set_limits(asker, quota(32), 1), "room for a child");
    host.grant_kernel(asker, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    assert!(host.set_limits(parent, quota(64), 8));
    host.adopt(moved, parent, child(16, 0), Actor::Host)
        .expect("placed");
    let mut children = 0;
    while host.finished(asker).is_none() {
        if host.asleep(asker) && host.tree().children(asker).next().is_none() {
            children += host.take_finished().len();
            assert!(children < 2, "a second child was made");
            assert!(host.wake(asker));
        }
        host.step();
    }
    assert_eq!(children, 1, "one child was made and ended");
    let refused = (Ending::Exit(1), "FAIL a child\n".into());
    assert_eq!(ended(&host, asker), refused, "the second child");
    crate::cell::set_next_id(HALF);
    let by_cell = host.reparent(moved, HOST, Actor::Cell(parent));
    assert_eq!(by_cell, Err(TreeError::Budget));

    let snapshot = host.suspend(asleep).expect("suspended");
    let resumed = host.resume(snapshot, Resume::Eager, true, true);
    let resumed = resumed.unwrap_or_else(|_| panic!("not resumed"));
    let made = idle(&mut host);
    let forks = host.fork(made, 1).expect("forked by the host");
    assert_eq!(host.reparent(moved, HOST, Actor::Host), Ok(()));
    for id in [parent, moved, resumed, made, forks[0]] {
        assert!(id >= FIRST && host.kill(id));
    }
    drop(host);
    crate::cell::set_next_id(next);
}

/// Hostile, spec `cells`, "A domain leaves identifiers to the others" and
/// "Identifiers running out are told in time": a domain asks for a sixteenth
/// of what is left, with those promoted out of it and after a resume; other
/// roots, one loaded from its bytes and the host still get theirs. A refusal
/// is recorded, and so is, once, who asked for most when three quarters are
/// used.
fn a_domain_leaves_identifiers_to_the_others() {
    const HALF: u32 = 1 << 31;
    const THREE_QUARTERS: u32 = HALF / 4 * 3;
    // The cells of the records whose text has `what`, since the last call.
    let records = |what: &[u8]| {
        let mut cells = Vec::new();
        while let Some(r) = crate::audit::take() {
            if r.detail.windows(what.len()).any(|w| w == what) {
                cells.push(r.cell);
            }
        }
        cells
    };
    const USED: &[u8] = b"on its count, 2;";
    const REFUSED: &[u8] = b"part of the identifiers left";
    let next = crate::cell::set_next_id(THREE_QUARTERS - 64);
    let mut host = Host::new();
    let kid = |host: &mut Host, under: u32, mib: u64, cells: u32| {
        let mut spec = child(mib, cells);
        spec.limits.sockets = mib as u32;
        let id = idle(host);
        host.adopt(id, under, spec, Actor::Host).expect("placed");
        id
    };
    let [a, b] = [(); 2].map(|()| idle(&mut host));
    for (root, mib) in [(a, 32), (b, 16)] {
        assert!(host.set_limits(root, quota(mib), 12));
    }
    let promoted = kid(&mut host, a, 12, 3);
    let below = [(); 2].map(|()| kid(&mut host, promoted, 4, 0));
    let [last, other] = [(); 2].map(|()| kid(&mut host, a, 4, 0));
    let group = kid(&mut host, a, 8, 1);
    let of_b = [(); 3].map(|()| kid(&mut host, b, 4, 0));
    let leave = |host: &mut Host, id, by| host.reparent(id, HOST, Actor::Cell(by));

    assert_eq!(leave(&mut host, promoted, a), Ok(()));
    assert_eq!(leave(&mut host, below[0], promoted), Ok(()));
    assert_eq!(records(USED), [], "too early");
    crate::cell::set_next_id(THREE_QUARTERS);
    assert_eq!(leave(&mut host, of_b[0], b), Ok(()));
    let told = records(USED);
    assert!(told.len() == 1, "one record, not {}", told.len());
    assert!(
        [a, promoted, below[0]].contains(&told[0]),
        "who asked for most"
    );
    assert_eq!(leave(&mut host, of_b[1], b), Ok(()));
    assert_eq!(records(b"three quarters"), [], "told twice");

    // From 48 to 63 left, three for each: one more for `a`, one for `b`.
    crate::cell::set_next_id(HALF - 60);
    assert_eq!(leave(&mut host, last, a), Ok(()));
    let refused = Err(TreeError::Budget);
    // Those of one second fold, and their count comes out as one more record
    // once it is over: again until all are made and read within one second.
    let second = || crate::cell::now_ns() / 1_000_000_000;
    let told = (0..100).find_map(|_| {
        crate::audit::forget();
        let start = second();
        for _ in 0..3 {
            assert_eq!(leave(&mut host, other, a), refused);
        }
        let told = records(REFUSED);
        (second() == start).then_some(told)
    });
    let told = told.expect("three refusals within a second");
    assert_eq!(told, [a], "recorded, and folded");
    assert_eq!(leave(&mut host, below[1], promoted), refused, "promoted");
    assert_eq!(
        host.reparent(other, group, Actor::Cell(a)),
        Ok(()),
        "within"
    );
    let to_b = host.reparent(other, b, Actor::Cell(a));
    assert_eq!(to_b, Err(TreeError::Denied), "another family's");
    let snapshot = host.suspend(a).expect("suspended");
    let a = host.resume(snapshot, Resume::Eager, true, false);
    let a = a.unwrap_or_else(|_| panic!("not resumed"));
    assert_eq!(leave(&mut host, group, a), refused, "resumed");
    assert_eq!(leave(&mut host, of_b[2], b), Ok(()), "another root");

    // The host goes on: a copy there, a move, and a root from bytes, which
    // has a count of its own.
    let copy = host.fork(a, 1).expect("a copy by the host")[0];
    assert_eq!(host.reparent(group, HOST, Actor::Host), Ok(()));
    let snapshot = host.suspend(copy).expect("suspended");
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let loaded = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    let loaded = host.resume(loaded, Resume::Eager, true, false);
    let loaded = loaded.unwrap_or_else(|_| panic!("not loaded"));
    assert!(host.set_limits(loaded, quota(16), 4));
    let its = kid(&mut host, loaded, 4, 0);
    assert_eq!(leave(&mut host, its, loaded), Ok(()), "loaded from bytes");
    let cells: Vec<u32> = host.tree().iter().map(|n| n.id()).collect();
    for id in cells {
        host.kill(id); // or it ended with its parent
    }
    drop(host);
    crate::cell::set_next_id(next);
}

/// Spec `linux-abi`, "A domain out of numbers": it takes no child, copy or
/// moved cell, each refusal recorded, and loses none it has. A suspended
/// one resumes under its number, also after a resume into the domain that
/// memory could not hold; a copy whose placement is refused goes back where
/// it was.
fn a_domain_out_of_numbers_keeps_its_cells() {
    const LAST: u32 = i32::MAX as u32;
    // Records of this refusal since the last call.
    let records = || {
        let why = |r: &rhizo_control::audit::Record| r.detail.ends_with(b"last cell number");
        core::iter::from_fn(crate::audit::take).filter(why).count()
    };
    let mut host = Host::new();
    let asker = spawn(&mut host, "asker", &[b"spawn"]);
    assert!(host.set_limits(asker, quota(64), 4), "room for a child");
    host.grant_kernel(asker, rhizo_control::cell::kernel::ALL)
        .expect("kernel endpoint");
    host.set_next_number(asker, LAST + 1);
    crate::audit::forget();
    host.run(|h| h.finished(asker).is_some());
    let enomem = (Ending::Exit(1), "kernel 0\nfork 12\n".into());
    assert_eq!(ended(&host, asker), enomem, "a child");
    assert_eq!(records(), 1, "why, for the operator");

    // The program sees the number it keeps, resume after resume.
    let ids = spawn(&mut host, "observer", &[b"ids"]);
    while host.output(ids) != Some(b"pid 1 tid 1\n") {
        host.step();
    }
    host.set_next_number(ids, LAST);
    assert!(host.fork(ids, 2).is_none(), "two copies for one number");
    assert_eq!(records(), 1, "why a copy was refused");
    let copy = host.fork(ids, 1).expect("the last number")[0];
    assert_eq!(host.tree().pid(copy), Some(LAST));
    assert!(host.fork(ids, 1).is_none(), "a copy");
    let mut resumed = ids;
    for _ in 0..2 {
        let snapshot = host.suspend(resumed).expect("suspended");
        let back = host.resume(snapshot, Resume::Eager, true, false);
        resumed = back.unwrap_or_else(|_| panic!("a suspended cell is lost"));
    }
    assert!(host.kill(copy));
    host.run(|h| h.finished(resumed).is_some());
    assert_eq!(
        ended(&host, resumed),
        (Ending::Exit(0), "pid 1 tid 1\n".into())
    );

    // The same of a copy while roots share the CPUs by weight, which first
    // gets their shares ready.
    let heavy = idle(&mut host);
    let spec = Spec {
        weight: 200,
        ..Spec::default()
    };
    host.place(heavy, HOST, spec, 0).expect("a heavier root");
    host.set_next_number(heavy, LAST + 1);
    crate::audit::forget();
    assert!(host.fork(heavy, 1).is_none(), "a copy by weight");
    assert_eq!(records(), 1, "why it was refused");
    assert!(host.kill(heavy));

    // A child suspended, then moved into a domain that gave it its last
    // number; its pages are shared with its source, in another domain.
    let source = idle(&mut host);
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(64), 8));
    let moved = host.fork(source, 1).expect("fork")[0];
    let snapshot = host.suspend(moved).expect("suspended");
    host.set_next_number(parent, LAST);
    host.adopt(moved, parent, child(16, 0), Actor::Host)
        .expect("the last number");
    let other = idle(&mut host);
    let adopted = host.adopt(other, parent, child(16, 0), Actor::Host);
    assert_eq!(adopted, Err(TreeError::NoNumber));
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    while host.output(hog) != Some(b"exhausted\n") {
        host.step();
    }
    let snapshot = match host.resume(snapshot, Resume::Lazy, true, false) {
        Err(snapshot) => snapshot,
        Ok(_) => panic!("resumed with no memory for its pages"),
    };
    assert_eq!(snapshot.origin(), moved);
    let at = |host: &Host, id| {
        let t = host.tree();
        t.get(id)
            .map(|n| (n.parent(), t.pid(id).expect("numbered")))
    };
    assert_eq!(
        at(&host, moved),
        Some((parent, LAST)),
        "suspended as before"
    );
    assert!(host.kill(hog));
    let back = host.resume(snapshot, Resume::Lazy, true, false);
    let back = back.unwrap_or_else(|_| panic!("a suspended cell is lost"));
    assert_eq!(at(&host, back), Some((parent, LAST)));

    // Refused elsewhere (more memory than that parent has), it stays.
    let full = idle(&mut host);
    assert!(host.set_limits(full, quota(8), 1));
    let placed = host.place(back, full, child(16, 0), 0);
    assert_eq!(placed, Err(TreeError::Budget));
    assert_eq!(at(&host, back), Some((parent, LAST)));
    for id in [back, full, other, parent, source] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty(), "every node went with its cell");
}

/// Spec `linux-abi`, "Identifiers per domain": `getpid` and the first
/// thread's `gettid` count from 1 in each domain, whatever other domains
/// made and ended meanwhile (they counted every cell ever made, finding O6).
/// A copy of a root is a root in its source's domain (the same tenant,
/// design D13) and takes another number than its source there, and so does
/// a resumed cell (a resume is a copy, design D22).
fn identifiers_are_per_domain() {
    let mut host = Host::new();
    let first = spawn(&mut host, "observer", &[b"ids"]);
    host.run(|_| false);
    for _ in 0..500 {
        let busy = spawn(&mut host, "observer", &[b"ids"]);
        assert!(host.kill(busy));
    }
    let second = spawn(&mut host, "observer", &[b"ids"]);
    host.run(|_| false);
    for id in [first, second] {
        let out = "pid 1 tid 1\npid 1 tid 1\n";
        assert_eq!(ended(&host, id), (Ending::Exit(0), out.into()));
    }
    let source = spawn(&mut host, "observer", &[b"ids"]);
    while host.output(source) != Some(b"pid 1 tid 1\n") {
        host.step();
    }
    let copy = host.fork(source, 1).expect("fork")[0];
    let domains = [host.domain(source), host.domain(copy)];
    assert!(domains[0].is_some_and(|d| d != 0), "{domains:?}");
    assert_eq!(domains[0], domains[1], "a copy keeps its source's domain");
    assert!(host.tree().get(copy).is_some_and(|n| n.is_root()));
    let snapshot = host.suspend(source).expect("suspend");
    let resumed = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    assert_eq!(host.domain(resumed), domains[0], "the domain stays");
    host.run(|_| false);
    // The copy keeps its threads' identifiers: its program may hold them.
    assert_eq!(
        ended(&host, copy),
        (Ending::Exit(0), "pid 2 tid 1\n".into())
    );
    let out = "pid 3 tid 1\n";
    assert_eq!(ended(&host, resumed), (Ending::Exit(0), out.into()));
    assert!(host.tree().is_empty(), "every node went with its cell");
}

/// A cell that ran is placed under another: it takes its number there,
/// but its thread keeps its identifier, which its program may hold, and
/// what the kernel keeps by it (a blocked signal, pending). Its CPU time
/// is no sign that it ran: without a quota none is counted.
fn a_placed_cell_keeps_its_thread() {
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(32), 1), "a budget");
    let cell = spawn(&mut host, "peers", &[b"kept"]);
    while host.output(cell) != Some(b"ready\n") {
        host.step();
    }
    host.place(cell, parent, child(8, 0), 0).expect("placed");
    assert!(host.write_file(cell, b"/go", b""));
    host.run(|h| h.finished(cell).is_some());
    let out = "ready\npid 2 tid 1 blocked 1 pending 1\n";
    assert_eq!(ended(&host, cell), (Ending::Exit(0), out.into()));
    assert!(host.kill(parent));
}

/// A resumed cell, and a copy of a template's snapshot, that have not run
/// here yet ran before their snapshot: their program saw its thread's
/// identifier, which stays when the host places them, even where the
/// identifier and the number they leave are the same (as a root of its
/// own, number 1, thread 1). Neither CPU time nor the CPUs a cell ran on
/// here tell that it ran.
fn a_restored_cell_keeps_its_thread() {
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(32), 2), "a budget");
    let source = spawn(&mut host, "observer", &[b"ids"]);
    while host.output(source) != Some(b"pid 1 tid 1\n") {
        host.step();
    }
    let snapshot = host.suspend(source).expect("suspend");
    let resumed = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    host.place(resumed, HOST, Spec::default(), 0)
        .expect("a root");
    host.place(resumed, parent, child(8, 0), 0).expect("placed");
    host.run(|h| h.finished(resumed).is_some());
    let out = "pid 2 tid 1\n";
    assert_eq!(ended(&host, resumed), (Ending::Exit(0), out.into()));

    let template = spawn(&mut host, "observer", &[b"ids"]);
    while host.output(template) != Some(b"pid 1 tid 1\n") {
        host.step();
    }
    assert!(host.freeze(template));
    let snapshot = host.template_snapshot(template).expect("a snapshot");
    let copy = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("a copy");
    host.place(copy, HOST, Spec::default(), 0).expect("a root");
    host.place(copy, parent, child(8, 0), 0).expect("placed");
    let pid = host.tree().pid(copy).expect("placed");
    assert_ne!(pid, 1, "a new number");
    host.run(|h| h.finished(copy).is_some());
    let out = alloc::format!("pid {pid} tid 1\n");
    assert_eq!(ended(&host, copy), (Ending::Exit(0), out));
    assert!(host.drop_template(template) && host.kill(parent));
}

/// Spec `cell-hierarchy`: the host places cells under others ("Children
/// of a cell"), suspending a parent leaves its children running, a cell
/// never acts on itself, its parent, a sibling or another domain ("A child
/// turns on its parent", "Moves that are refused"), refused operations
/// change nothing, and a parent promoting its child gives up the child's
/// reservation ("Parent promotes a child").
fn tree_operations() {
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(64), 8));
    let first = spawn(&mut host, "observer", &[b"ids"]);
    host.adopt(first, parent, child(16, 2), Actor::Host)
        .expect("placed");
    let second = idle(&mut host);
    host.adopt(second, parent, child(8, 0), Actor::Host)
        .expect("placed");
    let other = idle(&mut host);
    let spare = idle(&mut host);
    assert_eq!(host.tree().get(first).map(|n| n.parent()), Some(parent));
    assert_eq!(host.domain(first), host.domain(parent));
    assert_ne!(host.domain(other), host.domain(parent));

    // Ownership is not scheduling: the child runs on while its parent is
    // suspended, numbered in its parent's domain.
    let snapshot = host.suspend(parent).expect("suspend");
    host.run(|h| h.finished(first).is_some());
    let out = "pid 2 tid 2\npid 2 tid 2\n";
    assert_eq!(ended(&host, first), (Ending::Exit(0), out.into()));
    let parent = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    assert_eq!(host.tree().get(second).map(|n| n.parent()), Some(parent));

    let before = host.tree().clone();
    let refused = [
        host.reparent(parent, second, Actor::Host),
        host.reparent(second, HOST, Actor::Cell(second)),
        host.kill_tree(parent, Actor::Cell(second)),
        host.suspend_tree(parent, Actor::Cell(second)).map(|_| ()),
        host.reparent(second, other, Actor::Cell(parent)),
        host.adopt(spare, parent, child(1, 0), Actor::Cell(parent)),
        host.adopt(spare, parent, child(64, 0), Actor::Host),
        host.adopt(
            spare,
            parent,
            Spec {
                egress: Egress::Full,
                ..child(1, 0)
            },
            Actor::Host,
        ),
    ];
    use TreeError::*;
    let reasons = [
        Cycle, Denied, Denied, Denied, Denied, Denied, Budget, Denied,
    ];
    assert_eq!(refused, reasons.map(Err));
    assert_eq!(*host.tree(), before, "a refused operation changes nothing");
    assert_eq!(host.live(), 4, "and every cell runs on");

    // The 16 MiB child ended; promoting the 8 MiB one leaves 56 MiB.
    host.reparent(second, HOST, Actor::Cell(parent))
        .expect("promoted");
    let (p, c) = (host.tree().get(parent), host.tree().get(second));
    assert_eq!(p.map(|n| n.limits().memory), Some(56 * MIB));
    assert_eq!(
        c.map(|n| (n.is_root(), n.limits().memory, host.tree().pid(second))),
        Some((true, 8 * MIB, Some(1)))
    );
    assert_ne!(host.domain(second), host.domain(parent));

    for cell in [parent, second, other, spare] {
        host.kill_tree(cell, Actor::Host).expect("ended");
    }
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Cascade" and "Promote": a parent with a running
/// child (with a child of its own), a suspended one and a frozen one ends,
/// and so do they, their template gone; its child with the policy
/// `promote` runs on as a root of its own domain. Every frame comes back.
fn cascade_and_promote() {
    fn round() {
        let mut host = Host::new();
        let parent = idle(&mut host);
        assert!(host.set_limits(parent, quota(64), 8));
        let place = |host: &mut Host, under, spec| {
            let cell = idle(host);
            host.adopt(cell, under, spec, Actor::Host).expect("placed");
            cell
        };
        let running = place(&mut host, parent, child(8, 1));
        let grandchild = place(&mut host, running, child(2, 0));
        let suspended = place(&mut host, parent, child(8, 0));
        let frozen = place(&mut host, parent, child(8, 0));
        let keep = Spec {
            on_parent_end: OnParentEnd::Promote,
            ..child(8, 0)
        };
        let kept = place(&mut host, parent, keep);
        host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
        let snapshot = host.suspend(suspended).expect("suspend");
        assert!(host.freeze(frozen));
        assert!(host.kill(parent));
        let ends = host.take_finished();
        for cell in [running, grandchild, suspended] {
            let killed = ends
                .iter()
                .any(|f| f.id == cell && f.ending == Ending::Killed);
            assert!(killed, "cell {cell} ended with its parent");
        }
        assert_eq!(host.spawn_from_template(frozen, false, false), None);
        let k = host.tree().get(kept).expect("promoted");
        assert!(
            k.is_root() && host.tree().pid(kept) == Some(1),
            "a root numbered 1 in its domain"
        );
        assert_eq!(host.live(), 1, "the promoted cell runs on");
        drop(snapshot);
        assert!(host.kill(kept));
        assert!(host.tree().is_empty());
    }
    round();
    let before = free_or_in_heap();
    round();
    assert_eq!(free_or_in_heap(), before, "every frame came back");
}

/// A child ends on another CPU before the host looks, and the host moves it
/// out of its domain: the move and the end are one after the other, never
/// one inside the other (spec `cell-hierarchy`, re-parenting).
fn a_child_that_ends_during_its_move() {
    if crate::smp::count() == 1 {
        return;
    }
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(64), 8));
    let cell = super::handles::handles_in(&mut host, &[b"echo"]);
    host.adopt(cell, parent, child(8, 0), Actor::Host)
        .expect("placed");
    let mut looks = 0;
    host.run(|h| {
        looks += 1;
        if looks == 2 {
            // The other CPUs run; it ends at a line of input, and this one
            // looks away until it has.
            super::handles::go(h, cell);
            let until = crate::cell::now_ns() + 200_000_000;
            while crate::cell::now_ns() < until {
                core::hint::spin_loop();
            }
            h.reparent(cell, HOST, Actor::Host).expect("still there");
        }
        looks > 1 && h.finished(cell).is_some()
    });
    assert_eq!(ended(&host, cell), (Ending::Exit(0), "echo go\n".into()));
    assert_eq!(host.tree().get(cell).map(|n| n.id()), None, "gone");
    assert!(host.kill(parent));
    assert!(host.tree().is_empty());
}

/// The host finds that a child ended in the middle of one operation, and is
/// told of it: the next one, before another look, has the child's budget.
fn an_end_told_to_the_host_leaves_its_room() {
    if crate::smp::count() == 1 {
        return;
    }
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(64), 1));
    let cell = super::handles::handles_in(&mut host, &[b"echo"]);
    host.adopt(cell, parent, child(8, 0), Actor::Host)
        .expect("placed");
    let next = idle(&mut host);
    let mut looks = 0;
    host.run(|h| {
        looks += 1;
        if looks == 2 {
            super::handles::go(h, cell);
            let until = crate::cell::now_ns() + 200_000_000;
            while crate::cell::now_ns() < until {
                core::hint::spin_loop();
            }
            assert!(h.suspend(cell).is_none(), "it ended");
            assert!(h.take_finished().iter().any(|f| f.id == cell), "told");
            h.adopt(next, parent, child(8, 0), Actor::Host)
                .expect("room for one child");
        }
        looks > 1
    });
    assert!(host.kill(parent));
    assert!(host.tree().is_empty());
}

/// Hostile (spec `cell-hierarchy`, promotion): cells that promote their
/// children as these end, on every CPU, leave a tree without them. Both
/// budgets twice over fit in memory: a copy holds its maker's whole limit
/// for a moment.
fn children_promoted_as_they_end() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    for _ in 0..4 {
        let askers = [(); 2].map(|()| {
            let asker = spawn(&mut host, "asker", &[b"promoter"]);
            assert!(host.set_limits(asker, quota(26), 26), "a budget");
            let rights = kernel::SPAWN | kernel::NARROW;
            host.grant_kernel(asker, rights).expect("kernel endpoint");
            asker
        });
        host.run(|_| false);
        for asker in askers {
            assert_eq!(ended(&host, asker), (Ending::Exit(0), "done\n".into()));
        }
        assert!(host.tree().is_empty());
        host.take_finished();
    }
    // Each of these ends once promoted, so all 24 are, and each takes its MiB
    // from the budget for good: with the 276 KiB of the asker itself, the most
    // it is asked for.
    let asker = spawn(&mut host, "asker", &[b"keeper"]);
    assert!(host.set_limits(asker, quota(26), 26), "a budget");
    host.grant_kernel(asker, kernel::SPAWN | kernel::NARROW)
        .expect("kernel endpoint");
    host.run(|_| false);
    assert_eq!(
        ended(&host, asker),
        (Ending::Exit(0), "promoted 24\n".into())
    );
    assert!(host.tree().is_empty());
}

/// A cell told that a child is gone gets another in its room by a request it
/// sent already: the budget is back with the answer (spec `cell-hierarchy`,
/// budgets). At every look each live cell is in the tree, whose children fit
/// their parent's limits; once the children ended, the asker's whole budget
/// is free again, less what went with those promoted. On one CPU no child can
/// end while requests are served, so only more CPUs can show a room missing.
fn a_child_told_gone_leaves_its_room() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    for _ in 0..12 {
        let asker = spawn(&mut host, "asker", &[b"refill"]);
        assert!(host.set_limits(asker, quota(4), 2), "a budget");
        host.grant_kernel(asker, kernel::SPAWN | kernel::NARROW)
            .expect("kernel endpoint");
        host.run(|h| {
            let live = h.live();
            assert!(live <= h.tree().len(), "a live cell out of the tree");
            assert_eq!(h.tree().check(), Ok(()));
            // Looks away, so that what the cell asks in one go is there in
            // one go.
            let until = crate::cell::now_ns() + 1_000_000;
            while crate::cell::now_ns() < until {
                core::hint::spin_loop();
            }
            live == 1 && h.has_output(asker) // it waits, its children ended
        });
        let promoted = match host.output(asker) {
            Some(b"promoted 0\n") => 0u8,
            Some(b"promoted 1\n") => 1,
            Some(b"promoted 2\n") => 2,
            _ => panic!("refused: {:?}", ended(&host, asker)),
        };
        assert_eq!((host.live(), host.tree().len()), (1, 1));
        let limits = host.tree().get(asker).expect("in the tree").limits();
        let free = host.tree().own(asker).expect("in the tree");
        assert_eq!(free, limits);
        assert_eq!(
            (free.memory, free.cells),
            ((4 - u64::from(promoted)) * MIB, 2 - u32::from(promoted))
        );
        assert!(host.kill(asker));
        assert!(host.tree().is_empty());
        host.take_finished();
    }
}

/// Spec `cell-hierarchy`, "Files count": a cell with an 8 MiB memory limit
/// that writes a file until refused has taken at most 8 MiB in all, its
/// file data counted with its pages; all of it comes back.
fn files_count_in_the_memory_limit() {
    const LIMIT: u64 = 8 * MIB;
    let before = memory_balance();
    let mut host = Host::new();
    let hog = spawn(&mut host, "hog", &[b"write"]);
    assert!(host.set_quota(hog, quota(8)));
    while host.output(hog) != Some(b"exhausted\n") {
        host.step();
    }
    let charged = host.charged_frames(hog).expect("still live") * FRAME_SIZE;
    // Refused within the last block (and the name's share of a frame).
    assert!(
        charged <= LIMIT && charged > LIMIT - (16 << 10),
        "{charged}"
    );
    host.run(|_| false);
    assert_eq!(ended(&host, hog), (Ending::Exit(0), "exhausted\n".into()));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `cell-hierarchy`, "Unlimited neighbour": once a cell without a
/// memory limit has taken memory until refused, a reserved root of 32 MiB
/// next to it still takes all of its 32 MiB; and the kernel refuses to make
/// a root reserved when what cells can take no longer holds its limit.
fn a_reserved_root_keeps_its_memory() {
    const LIMIT: u64 = 32 * MIB;
    let before = memory_balance();
    let mut host = Host::new();
    let reserved = spawn(&mut host, "hog", &[b"wait"]);
    assert!(host.set_quota(reserved, quota(32)));
    let late = idle(&mut host);
    let unlimited = spawn(&mut host, "hog", &[b"hold"]);
    while host.output(unlimited) != Some(b"exhausted\n") {
        host.step();
    }
    assert!(!host.set_quota(late, quota(64)), "no room to set aside");
    assert!(host.write_file(reserved, b"/go", b""));
    while host.output(reserved) != Some(b"exhausted\n") {
        host.step();
    }
    let charged = host.charged_frames(reserved).expect("still live") * FRAME_SIZE;
    // `mmap` takes 1 MiB at a time, then `brk` 64 KiB.
    assert!(
        charged <= LIMIT && charged > LIMIT - (128 << 10),
        "{charged}"
    );
    for id in [unlimited, late] {
        assert!(host.kill(id));
    }
    host.run(|_| false);
    assert_eq!(
        ended(&host, reserved),
        (Ending::Exit(0), "exhausted\n".into())
    );
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `cell-hierarchy`, "What a restored cell counts": a cell that filled
/// its limit with pages and a file has no more room however often it is
/// suspended and resumed, or loaded from its snapshot's bytes, whether its
/// pages are back or not. What it unmaps or replaces before it is back
/// makes room once.
fn files_count_after_a_resume() {
    let crc = crate::arch::mem::crc32c;
    for (mode, load) in [
        (Resume::Lazy, false),
        (Resume::Eager, false),
        (Resume::Lazy, true),
        (Resume::Eager, true),
    ] {
        let mut host = Host::new();
        let mut hog = spawn(&mut host, "hog", &[b"again"]);
        assert!(host.set_quota(hog, quota(8)));
        while host.output(hog) != Some(b"full\n") {
            host.step();
        }
        let mut counts = [host.counted_frames(hog).expect("live"); 4];
        for count in &mut counts[1..] {
            let mut snapshot = host.suspend(hog).expect("suspended");
            if load {
                let bytes = snapshot.export(&DirectMap, crc);
                host.drop_snapshot(&snapshot);
                snapshot = Snapshot::from_bytes(bytes, arch::user::MACHINE, crc).expect("valid");
            }
            hog = host
                .resume(snapshot, mode, true, false)
                .unwrap_or_else(|_| panic!("not resumed"));
            // It looks for its file once and sleeps again: some of its pages
            // are back.
            let pending = host.pending_pages(hog).expect("live");
            assert!(host.wake(hog));
            step_until(&mut host, "the cell to look and sleep", |h| h.asleep(hog));
            let left = host.pending_pages(hog).expect("live");
            assert!(left < pending || pending == 0, "{left} of {pending}");
            *count = host.counted_frames(hog).expect("live");
        }
        // Its program's pages, shared until its first suspend, are its own
        // from then on.
        let [full, first, .., last] = counts;
        assert!((full..=full + 64).contains(&first), "{counts:?}");
        assert!(last.abs_diff(first) <= 2, "{counts:?}");
        if mode == Resume::Lazy {
            // Without a limit meanwhile: it gets one before a page is back.
            assert!(host.set_quota(hog, Quota::DEFAULT));
            let snapshot = host.suspend(hog).expect("suspended");
            hog = host
                .resume(snapshot, mode, true, false)
                .unwrap_or_else(|_| panic!("not resumed"));
            assert!(host.set_quota(hog, quota(8)));
            let count = host.counted_frames(hog).expect("live");
            assert!(count.abs_diff(last) <= 2, "{count}, not {last}");
        }
        // The host's file counts too: room for it, and none for the cell.
        assert!(host.set_quota(hog, quota(9)));
        assert!(host.write_file(hog, b"/go", b""));
        assert!(host.set_quota(hog, quota(8)));
        while host.finished(hog).is_none()
            && !host
                .output(hog)
                .is_some_and(|o| o.ends_with(b"exhausted\n"))
        {
            host.step();
        }
        let out = match host.finished(hog) {
            Some(f) => &f.output[..],
            None => host.output(hog).expect("still live"),
        };
        let out = alloc::string::String::from_utf8_lossy(out).into_owned();
        let kib = |line: &str| line.strip_prefix("more ")?.parse::<u32>().ok();
        let kib: Vec<u32> = out.lines().filter_map(kib).collect();
        assert!(
            matches!(kib[..], [0..=32, 1792..=2080]),
            "{mode:?}, loaded: {load}: {out}"
        );
        assert!(host.counted_frames(hog) <= Some(8 * MIB / FRAME_SIZE));
    }
}

/// Spec `isolation`, "Tables counted once after a resume": a limited cell
/// with many files, which it opens again and again, is copied, suspended and
/// resumed several times. Each copy has it make its tables its own again; it
/// counts them once.
fn tables_count_once_after_a_resume() {
    let mut files = rhizo_fs::Fs::new();
    for i in 0..1000 {
        let path = alloc::format!("/f{i}");
        files.put_file(path.as_bytes(), b"").expect("file");
    }
    let mut host = Host::new();
    let image = crate::cell::test_image("hog");
    let mut id = host
        .spawn_with_files(image, &[b"hog", b"wait"], files, true, false)
        .expect("hog");
    assert!(host.set_quota(id, quota(8)));
    let mut round = |host: &mut Host| {
        let copy = host.fork(id, 1).expect("a copy")[0];
        for _ in 0..8 {
            host.step(); // it looks for its file, which changes its tables
        }
        assert!(host.kill(copy));
        let snapshot = host.suspend(id).expect("suspended");
        id = host
            .resume(snapshot, Resume::Eager, true, false)
            .unwrap_or_else(|_| panic!("not resumed"));
        host.counted_frames(id).expect("live")
    };
    round(&mut host);
    let first = round(&mut host);
    let last = [(); 6].map(|_| round(&mut host));
    assert!(last[5].abs_diff(first) <= 2, "{first}, then {last:?}");
}

/// Spec `cell-hierarchy`, "The other holder ends": pages a cell with a limit
/// shares with a copy of it count from its resume on; they come back once
/// the copy is gone, and the count stays.
fn pages_no_longer_shared_count_as_they_come_back() {
    let mut host = Host::new();
    let hog = spawn(&mut host, "hog", &[b"again", b"touch"]);
    assert!(host.set_quota(hog, quota(8)));
    while host.output(hog) != Some(b"full\n") {
        host.step();
    }
    let full = host.counted_frames(hog).expect("live");
    let copy = host.fork(hog, 1).expect("a copy")[0];
    let snapshot = host.suspend(hog).expect("suspended");
    let hog = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    let back = host.counted_frames(hog).expect("live");
    assert!(back >= full, "{full} before, {back} resumed");
    // No room for a file of the host's until it has a higher limit.
    assert!(!host.write_file(hog, b"/go", b""));
    assert!(host.set_quota(hog, quota(9)));
    let mut goes_on = |file: &[u8], lines| {
        assert!(host.write_file(hog, file, b""));
        host.run(|h| {
            let said = |o: &[u8]| o.iter().filter(|&&b| b == b'\n').count() >= lines;
            h.finished(hog).is_some() || h.output(hog).is_some_and(said)
        });
        let ending = host.finished(hog).map(|f| f.ending);
        assert_eq!(ending, None, "still live after {file:?}");
        if lines == 1 {
            assert!(host.kill(copy));
        }
        host.counted_frames(hog).expect("live")
    };
    let filled = goes_on(b"/go", 1);
    let most = 9 * MIB / FRAME_SIZE;
    assert!((back..=most).contains(&filled), "{filled}");
    let touched = goes_on(b"/touch", 3);
    assert!(
        (filled - 2..=most).contains(&touched),
        "{full} {filled} {touched}"
    );
    let output = host.output(hog).expect("live");
    assert!(output.ends_with(b"more 0\nexhausted\n"), "no more room");
}

/// Suspends `cell`, has the host change its limits, and resumes it.
fn limit_suspended(host: &mut Host, cell: u32, change: impl Fn(&mut Limits)) -> u32 {
    let snapshot = host.suspend(cell).expect("suspended");
    let mut limits = host.tree().get(cell).expect("in the tree").limits();
    change(&mut limits);
    host.set_tree_limits(cell, limits, Actor::Host)
        .expect("they fit");
    host.resume(snapshot, Resume::Eager, true, false)
        .unwrap_or_else(|_| panic!("not resumed"))
}

/// Spec `cell-hierarchy`, "Limits changed while suspended": a cell whose
/// memory limit went from `was` to `is` MiB while it was suspended gets that
/// much, and no more.
fn takes_memory(was: u64, is: u64) {
    let mut host = Host::new();
    let cell = spawn(&mut host, "hog", &[b"wait", b"hold"]);
    assert!(host.set_quota(cell, quota(was)));
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    let cell = limit_suspended(&mut host, cell, |l| l.memory = is * MIB);
    assert!(host.write_file(cell, b"/go", b""));
    host.run(|h| h.output(cell) == Some(b"exhausted\n"));
    let charged = host.charged_frames(cell).expect("still live") * FRAME_SIZE;
    assert!(
        charged > (is - 2) * MIB && charged <= is * MIB,
        "{charged} bytes with {is} MiB, {was} before"
    );
    assert!(host.kill(cell));
}

fn memory_lowered_while_suspended_holds() {
    takes_memory(32, 16);
}

fn memory_raised_while_suspended_holds() {
    takes_memory(16, 32);
}

/// The same for sockets.
fn sockets_limited_while_suspended_hold() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "limits", &[b"wait"]);
    host.run(|h| h.output(cell) == Some(b"ready\n"));
    let cell = limit_suspended(&mut host, cell, |l| l.sockets = 3);
    assert!(host.write_file(cell, b"/go", b""));
    host.run(|_| false);
    let (ending, out) = ended(&host, cell);
    assert_eq!(ending, Ending::Exit(0));
    assert!(out.contains("sockets 3 errno 23"), "{out}");
}

/// The same for CPU time.
fn cpu_time_limited_while_suspended_holds() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "spin", &[]);
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
    let cell = limit_suspended(&mut host, cell, |l| l.cpu_ns = 2_000_000_000);
    host.run_until(crate::cell::now_ns() + 15_000_000_000, |h| {
        h.finished(cell).is_some()
    });
    let ending = host.finished(cell).map(|f| f.ending);
    assert_eq!(ending, Some(Ending::OutOfCpu));
}

/// Spec `cell-hierarchy`, reserved roots: a limit the kernel has memory for,
/// refused for another reason, leaves nothing set aside: limits below what
/// the children reserved, and copies the domain has no number for.
fn a_limit_refused_after_its_admission_sets_nothing_aside() {
    let mut host = Host::new();
    let root = idle(&mut host);
    assert!(host.set_limits(root, quota(16), 2));
    let kid = idle(&mut host);
    host.place(kid, root, child(8, 1), 0).expect("placed");
    let aside = memory::RESERVE.frames();
    let old = host.tree().get(root).expect("a cell").limits();
    let limits = Limits {
        memory: 24 * MIB,
        cells: 0,
        ..old
    };
    let changed = host.set_tree_limits(root, limits, Actor::Host);
    assert!(changed.is_err(), "its child stays");
    assert_eq!(memory::RESERVE.frames(), aside, "limits");
    host.set_next_number(root, i32::MAX as u32 + 1);
    assert!(host.fork(root, 2).is_none(), "no numbers");
    assert_eq!(memory::RESERVE.frames(), aside, "copies");
    assert!(host.kill(kid));
    assert!(host.freeze(root));
    // A template has no meter.
    let none = memory::RESERVE.frames();
    assert!(host.spawn_from_template(root, false, false).is_none());
    assert_eq!(memory::RESERVE.frames(), none, "a copy of a template");
    let snapshot = host.template_snapshot(root).expect("its snapshot");
    let restored = host.resume(snapshot, Resume::Lazy, false, false);
    assert!(restored.is_err(), "no number");
    assert_eq!(memory::RESERVE.frames(), none, "a template restored");
    assert!(host.drop_template(root));
}

/// Spec `cell-hierarchy`, reserved roots: a root restored with a limit into
/// a domain of its own copies the pages others share out of what was set
/// aside for it, not out of as much again.
fn a_limited_root_restored_elsewhere_copies_within_its_limit() {
    let mut host = Host::new();
    let root = spawn(&mut host, "ballast", &[b"all", b"8", b"hold"]);
    host.run(|h| h.output(root) == Some(b"filled\n"));
    let shares = host.fork(root, 1).expect("a copy")[0];
    assert!(host.set_limits(root, quota(16), 0));
    let snapshot = host.suspend(root).expect("suspended");
    // For another host the cell is new, as one whose origin ended.
    let mut other = Host::new();
    let aside = memory::RESERVE.frames();
    let mut held = Vec::new();
    while memory::free_for_cells() > 20 * MIB / FRAME_SIZE {
        held.push(memory::alloc_for_cell(1).expect("free"));
    }
    let back = other.resume(snapshot, Resume::Lazy, true, false);
    let back = back.unwrap_or_else(|_| panic!("room for its limit"));
    let unused = 16 * MIB / FRAME_SIZE - other.charged_frames(back).expect("live");
    assert_eq!(memory::RESERVE.frames(), aside + unused);
    for frame in held {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
    assert!(other.kill(back) && host.kill(shares));
}

/// Spec `cell-hierarchy`, "What a restored cell counts": a cell that holds
/// more pages and files than its limit, lowered meanwhile, has all of them
/// again and counts the same, whether its pages come back at once or as it
/// touches them.
fn a_cell_past_its_limit_comes_back_whole() {
    let mut host = Host::new();
    let none = memory::RESERVE.frames();
    let mut cell = spawn(&mut host, "hog", &[b"again", b"touch"]);
    assert!(host.set_limits(cell, quota(8), 0));
    host.run(|h| h.output(cell) == Some(b"full\n"));
    assert!(host.set_limits(cell, quota(6), 0), "less than it holds");
    let held = host.counted_frames(cell);
    for mode in [Resume::Eager, Resume::Lazy, Resume::Eager] {
        let snapshot = host.suspend(cell).expect("suspended");
        let back = host.resume(snapshot, mode, true, false);
        cell = back.unwrap_or_else(|_| panic!("what it held is its own"));
        // And its program's, which it shared.
        assert!(host.counted_frames(cell) >= held);
        // Set aside: nothing but for pages to come.
        let aside = memory::RESERVE.frames() - none;
        assert!(aside == 0 || mode == Resume::Lazy, "{aside}");
    }
    // The host's files count in its memory: past its limit it is given none.
    assert!(!host.write_file(cell, b"/go", b""));
    assert!(host.set_limits(cell, quota(9), 0));
    assert!(host.write_file(cell, b"/go", b""));
    assert!(host.write_file(cell, b"/touch", b""));
    assert!(host.set_limits(cell, quota(6), 0));
    host.run(|h| h.output(cell).is_some_and(|o| o.ends_with(b"exhausted\n")));
    assert!(host.kill(cell));
}

/// Copies of a root whose limit cannot hold the pages they wipe, live or of
/// its template, are refused and leave nothing: no memory set aside, no
/// socket and no place in the table reserved.
fn copies_of_a_root_without_room_leave_nothing() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "asker", &[b"secret"]);
    assert!(host.set_limits(cell, quota(8), 0));
    host.run_to_pause(cell, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.set_limits(cell, quota(1), 0), "less than it holds");
    let held = |host: &Host| {
        let reserved = crate::cell::reserved();
        (
            memory::RESERVE.frames(),
            density::free_or_in_heap(),
            reserved,
            host.tree().len(),
        )
    };
    assert_eq!(host.fork(cell, 2), None, "warms the kernel's tables");
    let was = held(&host);
    assert_eq!(host.fork(cell, 2), None, "no room to wipe its pages");
    assert_eq!(held(&host), was, "all back");
    assert!(host.freeze(cell));
    let was = held(&host);
    assert_eq!(host.spawn_from_template(cell, true, false), None);
    assert_eq!(held(&host), was, "all back of the template's");
    assert!(host.drop_template(cell));
}

/// The frames that the families of forks of `cells` count more than once,
/// set aside for the copies they may make.
pub(super) fn counted_twice(host: &mut Host, cells: impl Iterator<Item = u32>) -> u64 {
    let mut pots: Vec<_> = cells.filter_map(|c| host.pot(c)).collect();
    pots.sort_unstable();
    pots.dedup();
    let twice: i64 = pots.iter().map(|p| p.1).sum();
    u64::try_from(twice).expect("none owed")
}

/// Checks that what is set aside for limits is [`left`], to the frame.
fn aside_is_what_is_left(host: &mut Host, away: Option<(u32, u64)>, step: &str) {
    let left = left(host, away);
    assert_eq!(memory::RESERVE.promised(), left, "{step}");
}

/// The frames of the limits of the roots less what their cells use, and
/// what the families of forks of those that are live count more than once.
/// `away`: a suspended cell and what it used.
pub(super) fn left(host: &mut Host, away: Option<(u32, u64)>) -> u64 {
    let cells: Vec<(u32, bool, u64)> = (host.tree().iter())
        .filter(|n| n.limits().memory != u64::MAX)
        .map(|n| (n.id(), n.is_root(), n.limits().memory / FRAME_SIZE))
        .collect();
    let limits: u64 = cells.iter().filter(|c| c.1).map(|c| c.2).sum();
    let used = |c: &(u32, bool, u64)| match away {
        Some((id, used)) if id == c.0 => used,
        // One that ended, which the host has not looked at, uses nothing.
        // Nor is what a snapshot still holds of it unused.
        _ => host.charged_frames(c.0).unwrap_or(0) + host.frames_to_come(c.0),
    };
    let used: u64 = cells.iter().map(used).sum();
    let twice = counted_twice(host, cells.iter().map(|c| c.0));
    limits - used + twice
}

/// Spec `cell-hierarchy`, "What is set aside": whatever is done to the cells
/// of a root of 64 MiB, what its limit leaves unused is set aside, once: a
/// child placed, a grandchild adopted, limits changed, cells moved, one
/// suspended, limited and resumed, copied and ended, one promoted as its
/// parent ends, and children made from inside, one from a template.
fn what_is_set_aside_is_what_a_family_leaves() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    host.wait_unwatched();
    assert_eq!(memory::RESERVE.promised(), 0, "nothing else has a limit");
    let [root, kid, grand] = [(); 3].map(|()| idle(&mut host));
    assert!(host.set_limits(root, quota(64), 8));
    aside_is_what_is_left(&mut host, None, "limited");
    let mut spec = child(32, 4);
    spec.limits.sockets = 64;
    host.place(kid, root, spec, 0).expect("placed");
    aside_is_what_is_left(&mut host, None, "placed");
    let spec = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(8, 0)
    };
    host.adopt(grand, kid, spec, Actor::Host).expect("adopted");
    aside_is_what_is_left(&mut host, None, "adopted");
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    aside_is_what_is_left(&mut host, None, "run");
    let with = |host: &mut Host, id: u32, mib: u64| {
        let old = host.tree().get(id).expect("a cell").limits();
        let memory = mib * MIB;
        host.set_tree_limits(id, Limits { memory, ..old }, Actor::Host)
            .expect("they fit");
    };
    with(&mut host, kid, 40);
    aside_is_what_is_left(&mut host, None, "raised");
    with(&mut host, kid, 24);
    aside_is_what_is_left(&mut host, None, "lowered");
    for (to, step) in [(root, "moved up"), (kid, "moved down")] {
        host.reparent(grand, to, Actor::Host).expect("moved");
        aside_is_what_is_left(&mut host, None, step);
    }
    let used = host.charged_frames(grand).expect("live");
    let snapshot = host.suspend(grand).expect("suspended");
    aside_is_what_is_left(&mut host, Some((grand, used)), "suspended");
    with(&mut host, grand, 6);
    aside_is_what_is_left(&mut host, Some((grand, used)), "lowered, suspended");
    let grand = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    aside_is_what_is_left(&mut host, None, "resumed");
    let copy = host.fork(grand, 1).expect("a copy")[0];
    aside_is_what_is_left(&mut host, None, "copied");
    // All it maps but its root table counts in both.
    let (_, twice) = host.pot(grand).expect("a family");
    let counts = host.charged_frames(grand).expect("live");
    assert_eq!(twice as u64 + 1, counts);
    host.reparent(copy, HOST, Actor::Host).expect("promoted");
    assert_eq!(host.pot(grand).expect("a family").1, 0, "nothing shared");
    aside_is_what_is_left(&mut host, None, "the copy promoted");
    assert!(host.kill(copy));
    aside_is_what_is_left(&mut host, None, "the copy ended");
    assert!(host.kill(kid));
    assert!(host.tree().get(grand).is_some_and(|n| n.is_root()));
    aside_is_what_is_left(&mut host, None, "promoted");
    assert!(host.kill(grand));
    aside_is_what_is_left(&mut host, None, "ended");

    let template = idle(&mut host);
    assert!(host.freeze(template));
    let asker = spawn(&mut host, "asker", &[b"spawn"]);
    let mut spec = child(48, 5);
    spec.limits.sockets = 64;
    host.place(asker, root, spec, 0).expect("placed");
    host.grant_kernel(asker, kernel::ALL)
        .expect("kernel endpoint");
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    let mut copied = false;
    host.run(|h| {
        // With more CPUs a cell may take a page between two looks at it.
        if crate::smp::count() == 1 {
            aside_is_what_is_left(h, None, "made from inside");
        }
        let out = h.output(asker).unwrap_or(b"");
        copied |= out.windows(11).any(|w| w == b"template 0 ");
        out.ends_with(b"gone 13\n")
    });
    assert!(copied, "one from the template");
    // It promoted one of them.
    let promoted = (host.tree().iter().filter(|n| n.is_root()))
        .map(|n| n.id())
        .find(|&id| id != root && id != template);
    assert!(host.kill(root));
    aside_is_what_is_left(&mut host, None, "their root ended");
    assert!(host.kill(promoted.expect("a root of its own")));
    assert!(host.drop_template(template));
    assert_eq!(memory::RESERVE.promised(), 0, "all of it back");
}

/// A cell that takes the ends of ten channels and, once told to
/// ([`handles::go`](crate::tests::handles::go)), fills them.
fn ends_holder(host: &mut Host) -> u32 {
    let args: &[&[u8]] = &[b"await", b"chan/carry", b"fills", b"carry", b"10"];
    crate::tests::handles::handles_in(host, args)
}

/// A cell that makes ten channels, hands both ends of each to a cell and
/// ends, once it may ([`let_make`]).
fn maker(host: &mut Host) -> u32 {
    let args: &[&[u8]] = &[b"await", b"chan/carry", b"leaves", b"to", b"carry", b"10"];
    crate::tests::handles::handles_in(host, args)
}

/// Has `maker` give its channels to `holder` and end.
fn let_make(host: &mut Host, maker: u32, holder: u32) {
    use rhizo_cap::Rights;
    host.grant(Actor::Host, maker, holder, Rights::MESSAGE, b"to")
        .expect("a handle on the holder");
    let carry = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
    host.grant_channel(maker, holder, carry, b"carry")
        .expect("a channel");
    host.run(|h| h.output(holder) == Some(b"made 10\n") && h.finished(maker).is_some());
    let ended = host.finished(maker).expect("it ended");
    assert_eq!(ended.ending, Ending::Exit(0));
}

/// Spec `cell-hierarchy`, "Channels whose creator ended": children that make
/// channels for others and end leave them to their parent, suspended or not,
/// whose limit holds no more of them than fit; full or not, what is set
/// aside is what the limits leave; and it has their room back once they end.
fn channels_count_for_the_parent_of_their_maker() {
    use crate::tests::handles::{go, handles_in, until_printed};
    let mut host = Host::new();
    let host = &mut host;
    // It opens a channel, and another once told to.
    let inbox = handles_in(host, &[b"accept2"]);
    let parent = handles_in(host, &[b"await", b"cell/to", b"pair", b"to"]);
    assert!(host.set_limits(parent, quota(24), 8));
    let message = rhizo_cap::Rights::MESSAGE;
    host.grant(Actor::Host, parent, inbox, message, b"to")
        .expect("a handle");
    until_printed(host, parent, "a\n");
    let heap = host.charged_heap(parent).expect("live");
    let pages = host.charged_frames(parent).expect("live") - heap.div_ceil(FRAME_SIZE);
    // What it counts with the room of `n` more channels.
    let with = |n: u64| pages + (heap + n * rhizo_cap::ROOM).div_ceil(FRAME_SIZE);
    let place = |host: &mut Host| {
        let maker = maker(host);
        let placed = host.place(maker, parent, child(8, 0), 0);
        placed.map(|_| maker).inspect_err(|_| {
            assert!(host.kill(maker));
        })
    };
    let mut holders = Vec::new();
    for n in 1..=2 {
        let maker = place(host).expect("it fits");
        let holder = ends_holder(host);
        let_make(host, maker, holder);
        holders.push(holder);
        assert_eq!(host.charged_frames(parent), Some(with(10 * n)));
        aside_is_what_is_left(host, None, "its maker ended");
    }
    // The queues take what they count.
    go(host, holders[0]);
    until_printed(host, holders[0], "made 10\nfull 0\n");
    aside_is_what_is_left(host, None, "full");
    // One ends while the parent is suspended.
    let last = place(host).expect("it fits");
    let snapshot = host.suspend(parent).expect("suspended");
    let holder = ends_holder(host);
    let_make(host, last, holder);
    holders.push(holder);
    aside_is_what_is_left(host, Some((parent, with(30))), "suspended");
    let parent = host
        .resume(snapshot, Resume::Eager, true, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    let charged = host.charged_frames(parent).expect("live");
    assert!((with(30)..with(31)).contains(&charged), "{charged}");
    aside_is_what_is_left(host, None, "resumed");
    let more = maker(host);
    let placed = host.place(more, parent, child(8, 0), 0);
    assert_eq!(placed, Err(TreeError::Budget), "beside those of three");
    // Their room comes back with its next call that reaches the sockets.
    for holder in holders {
        assert!(host.kill(holder));
    }
    go(host, parent);
    until_printed(host, parent, "b\n");
    let charged = host.charged_heap(parent).expect("live");
    assert!(charged < heap + 2 * rhizo_cap::ROOM, "all but its own two");
    aside_is_what_is_left(host, None, "their room is back");
    host.place(more, parent, child(8, 0), 0)
        .expect("it fits again");
    for id in [parent, inbox] {
        assert!(host.kill(id));
    }
    assert_eq!(memory::RESERVE.frames(), 0);
}

/// Spec `cell-hierarchy`, "Channels nobody counts any more": those of a root
/// that ended, also by an end that waits for it, take no message.
fn channels_of_a_root_that_ended_take_no_more() {
    use crate::tests::handles::{go, until_printed};
    let mut host = Host::new();
    let root = idle(&mut host);
    assert!(host.set_limits(root, quota(24), 8));
    let holders = [(); 2].map(|()| {
        let maker = maker(&mut host);
        host.place(maker, root, child(8, 0), 0).expect("it fits");
        let holder = ends_holder(&mut host);
        let_make(&mut host, maker, holder);
        holder
    });
    go(&mut host, holders[0]);
    until_printed(&mut host, holders[0], "made 10\nfull 0\n");
    assert!(host.kill(root));
    assert_eq!(memory::RESERVE.frames(), 0, "nothing is kept for them");
    go(&mut host, holders[1]);
    until_printed(&mut host, holders[1], "made 10\nfull -32\n");
    for holder in holders {
        assert!(host.kill(holder));
    }
}

/// Spec `cell-hierarchy`, "Limits changed while suspended": a suspended
/// cell counts for what it holds, as a running one: its memory limit cannot
/// go below it, nor a child take of it; and what is set aside for it is
/// what its limit leaves, after each change.
fn a_suspended_cell_keeps_what_it_holds() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "ballast", &[b"all", b"8", b"hold"]);
    let other = idle(&mut host);
    assert!(host.set_limits(cell, quota(32), 1));
    host.run_until(crate::cell::now_ns() + 60_000_000_000, |h| h.asleep(cell));
    let used = host.charged_frames(cell).expect("live");
    let before = memory::RESERVE.frames();
    let old = host.tree().get(cell).expect("in the tree").limits();
    let refused = |host: &mut Host| {
        let small = Limits {
            memory: 4 * MIB,
            ..old
        };
        let lowered = host.set_tree_limits(cell, small, Actor::Host);
        assert_eq!(lowered, Err(TreeError::Budget), "below what it holds");
        let placed = host.place(other, cell, child(28, 0), 0);
        assert_eq!(placed, Err(TreeError::Budget), "a child in its memory");
    };
    refused(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    refused(&mut host);
    let aside = memory::RESERVE.frames();
    assert_eq!(aside, before, "as while it was live");
    for mib in [16, 24] {
        let limits = Limits {
            memory: mib * MIB,
            ..old
        };
        host.set_tree_limits(cell, limits, Actor::Host)
            .expect("they fit");
        assert_eq!(
            memory::RESERVE.frames() + (32 - mib) * MIB / FRAME_SIZE,
            before,
            "set aside with {mib} MiB, {used} frames held"
        );
    }
    let back = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    let left = 24 * MIB / FRAME_SIZE - host.charged_frames(back).expect("live");
    // The snapshot still holds most of what it uses.
    let left = left - host.frames_to_come(back);
    let others = before - (32 * MIB / FRAME_SIZE - used);
    assert_eq!(memory::RESERVE.frames(), others + left, "once, resumed");
    assert!(host.kill(back));
    assert_eq!(memory::RESERVE.frames(), others, "given back");

    // The same for the three sockets of another.
    let open = crate::cell::open_sockets();
    let cell = spawn(&mut host, "colluder", &[b"listen", b"7500"]);
    assert!(host.set_limits(cell, quota(32), 1));
    host.run(|h| h.output(cell) == Some(b"listening\n"));
    let old = host.tree().get(cell).expect("in the tree").limits();
    let refused = |host: &mut Host| {
        let two = Limits { sockets: 2, ..old };
        let lowered = host.set_tree_limits(cell, two, Actor::Host);
        assert_eq!(lowered, Err(TreeError::Budget), "below what it holds");
        let mut most = child(4, 0);
        most.limits.sockets = old.sockets - 2;
        let placed = host.place(other, cell, most, 0);
        assert_eq!(placed, Err(TreeError::Budget), "a child with one of them");
    };
    refused(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    refused(&mut host);
    crate::cell::close_parked(&snapshot);
    host.drop_snapshot(&snapshot);
    assert!(host.kill(other));
    assert_eq!(crate::cell::open_sockets(), open, "its sockets closed");
}

/// A reserved root of 32 MiB maps a file, private and writable, before a cell
/// without a memory limit takes memory until refused; it still writes that
/// mapping and more until its own limit stops it: its copies of the file's
/// pages come from what its limit set aside. The first round grows the
/// kernel's tables, which keep their room.
fn a_reserved_root_copies_file_pages() {
    copies_beside_a_hog();
    let before = memory_balance();
    copies_beside_a_hog();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// The pages a copy wipes come out of its own limit (spec `cell-hierarchy`,
/// budgets): with as little free beside the limits as the copy of a child
/// takes, one that has a page to wipe can be copied too.
fn a_copy_wipes_pages_within_its_limit() {
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(32), 8), "a budget");
    let plain = idle(&mut host);
    let wiped = spawn(&mut host, "copies", &[]);
    for cell in [plain, wiped] {
        host.place(cell, parent, child(4, 0), 0).expect("placed");
    }
    while host.output(wiped) != Some(b"ready\n") {
        host.step();
    }
    crate::cell::drop_images();
    let mut copied = |cell: u32, free: u64| {
        let mut held = Vec::new();
        crate::heap::trim();
        while memory::free_for_cells() > free {
            held.push(memory::alloc_for_cell(1).expect("free"));
        }
        let copy = host.fork(cell, 1);
        for frame in held {
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
        copy.map(|c| host.kill(c[0]))
    };
    let least = (0..64).find(|&free| copied(plain, free).is_some());
    let least = least.expect("a copy takes few frames");
    assert_eq!(copied(wiped, least), Some(true), "with {least} frames free");
    assert!(host.kill(parent));
    assert!(host.tree().is_empty());
}

/// A copy of a cell with a memory limit reads zeros in the pages it wipes,
/// and the cell what it wrote there, whether the host or the cell makes the
/// copy; one whose limit cannot hold them is refused and leaves nothing
/// (design D22 of `add-cell-hierarchy`).
fn a_copy_never_shows_wiped_pages() {
    copies_of_a_secret();
    let before = memory_balance();
    copies_of_a_secret();
    assert_eq!(memory_balance(), before, "all memory back");
}

fn copies_of_a_secret() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(40), 8), "a budget");
    let ready = |host: &mut Host, cell: u32| {
        while host.output(cell) != Some(b"ready\n") {
            host.step();
        }
    };
    let cell = spawn(&mut host, "asker", &[b"secret"]);
    host.place(cell, parent, child(8, 0), 0).expect("placed");
    ready(&mut host, cell);
    let copies = host.fork(cell, 3).expect("the host's copies");
    // What it holds stays, but no copy has room for as much now.
    let held = || (memory::RESERVE.frames(), density::free_or_in_heap());
    let less = Quota {
        sockets: 8,
        ..quota(1)
    };
    assert!(host.set_limits(cell, less, 0), "less than it holds");
    assert_eq!(host.fork(cell, 2), None, "warms the kernel's tables");
    let was = (held(), host.tree().len(), host.live());
    assert_eq!(host.fork(cell, 2), None, "no room to wipe its pages");
    assert_eq!((held(), host.tree().len(), host.live()), was, "all back");
    host.run(|h| h.finished(cell).is_some() && copies.iter().all(|&c| h.finished(c).is_some()));
    for copy in copies {
        assert_eq!(ended(&host, copy), (Ending::Exit(0), "wiped\n".into()));
    }
    assert_eq!(
        ended(&host, cell),
        (Ending::Exit(0), "ready\nkept\n".into())
    );
    assert!(host.kill(parent));
    host.take_finished();

    let asker = spawn(&mut host, "asker", &[b"secret", b"asks"]);
    assert!(host.set_limits(asker, quota(24), 4), "a budget");
    host.grant_kernel(asker, kernel::SPAWN)
        .expect("kernel endpoint");
    host.run(|_| false);
    assert!(host.tree().is_empty());
    let out = "ready\nasked 12\nasked 12\nasked 12\nasked 0\nkept\n";
    assert_eq!(ended(&host, asker), (Ending::Exit(0), out.into()));
    let mut all = host.take_finished();
    all.retain(|f| f.id != asker);
    assert_eq!(all.len(), 1, "one copy");
    // "kept" is the parent's bytes seen, "FAIL" a mix; nothing, with
    // another ending, a copy that had not looked yet.
    let said = core::str::from_utf8(&all[0].output);
    assert_eq!((all[0].ending, said), (Ending::Exit(0), Ok("wiped\n")));
}

/// One round of [`a_reserved_root_copies_file_pages`].
fn copies_beside_a_hog() {
    let mut host = Host::new();
    let reserved = spawn(&mut host, "hog", &[b"copies", b"wait"]);
    assert!(host.set_quota(reserved, quota(32)));
    while host.output(reserved) != Some(b"mapped\n") {
        host.step();
    }
    let unlimited = spawn(&mut host, "hog", &[b"hold"]);
    while host.output(unlimited) != Some(b"exhausted\n") {
        host.step();
    }
    assert!(host.write_file(reserved, b"/go", b""));
    while host.finished(reserved).is_none()
        && !host
            .output(reserved)
            .is_some_and(|o| o.ends_with(b"exhausted\n"))
    {
        host.step();
    }
    let out = match host.finished(reserved) {
        Some(f) => f.output.clone(),
        None => host.output(reserved).expect("still live").to_vec(),
    };
    let maps = out.iter().filter(|&&b| b == b'.').count();
    assert!(maps >= 480, "of 512 its limit has room for: {maps}");
}

/// Spec `cell-hierarchy`, "Kernel endpoint" (task 4.2, design D10): a cell
/// asks on `/run/rhizo/kernel` for a channel, derives a narrower end and
/// revokes it, and is refused what it may not: a message that is no
/// request, a right its endpoint lacks, a wider end, a handle it does not
/// send or hold. What the requests took comes back: a second round ends
/// with the memory the first ended with (the first grows the kernel's
/// tables of channels and handles, which keep their room).
fn kernel_endpoint_requests() {
    asks();
    let before = memory_balance();
    asks();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`kernel_endpoint_requests`].
fn asks() {
    use rhizo_control::cell::kernel;
    // Records of earlier tests out of the way: nothing empties the ring in a
    // test build.
    crate::audit::forget();
    let mut host = Host::new();
    let basics = spawn(&mut host, "asker", &[b"basics"]);
    host.grant_kernel(basics, kernel::ALL)
        .expect("kernel endpoint");
    assert_eq!(
        host.grant_kernel(basics, kernel::ALL),
        Err(TreeError::Exists),
        "one endpoint per cell"
    );
    let denied = spawn(&mut host, "asker", &[b"denied"]);
    host.grant_kernel(denied, kernel::DERIVE | kernel::REVOKE)
        .expect("kernel endpoint");
    host.run(|_| false);
    assert_eq!(
        ended(&host, basics),
        (
            Ending::Exit(0),
            "kernel 0\ngarbage 74\nchannel 0\nchannel ends 2\npair ping\n\
             derive 0\nderive ends 1\nderived read 13\nderived write 0\n\
             revoke 0\nrevoked write 32\nkept write 0\n\
             widen 13\nunsent 9\nunnamed 2\n"
                .into()
        )
    );
    assert_eq!(
        ended(&host, denied),
        (Ending::Exit(0), "kernel 0\nchannel 13\nspawn 13\n".into())
    );
    // Each right it lacks is audited (spec `control-plane`, probing for
    // rights).
    let told: alloc::vec::Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| r.kind == crate::audit::Kind::Tree && r.cell == denied)
        .map(|r| r.detail)
        .collect();
    assert_eq!(
        told,
        [&b"channel refused: EACCES"[..], b"spawn refused: EACCES"]
    );
    assert!(host.tree().is_empty());
}

/// Cells that ask the kernel without end, on every other CPU, hold neither
/// the host, which ends each look with the first request done past its time
/// and its run on time, nor a cell of another domain that asks once: each
/// look answers one at least, each asker's in turn, so it waits for as many
/// looks as there are askers at most (spec `cell-hierarchy`, "Requests hold
/// the host for a bounded time"). Counted in looks, as a loaded machine
/// takes any time for one request.
fn endless_requests_do_not_hold_the_host() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let ask = |host: &mut Host, role: &[u8]| {
        let id = spawn(host, "asker", &[role]);
        host.grant_kernel(id, kernel::ALL).expect("kernel endpoint");
        id
    };
    let floods: Vec<u32> = (0..crate::smp::count().max(2) - 1)
        .map(|_| ask(&mut host, b"flood"))
        .collect();
    let due = crate::cell::now_ns() + 50_000_000;
    host.run_until(due, |_| {
        assert!(
            crate::cell::last_look().late <= 1,
            "a look ends with its time"
        );
        false
    });
    let late = crate::cell::now_ns() - due;
    assert!(late < 5_000_000_000, "{late} ns late");
    let one = ask(&mut host, b"basics");
    // Looks since it was first seen waiting for an answer, and what it had
    // printed when it got its last: it prints something after each.
    let (mut looks, mut told) = (None, None);
    let mut answers = 0;
    host.run(|h| {
        let look = crate::cell::last_look();
        assert!(look.late <= 1, "a look ends with its time");
        if let Some(n) = &mut looks {
            *n += usize::from(!look.cells().is_empty());
            assert!(*n <= floods.len() + 1, "not answered in {n} looks");
        }
        let given = look.cells().iter().filter(|&&c| c == one).count();
        if given > 0 {
            // One look may answer it several times: it asks again meanwhile.
            answers += given;
            looks = None;
            told = h.output(one).map(<[u8]>::len);
        } else if looks.is_none() && h.waits(one) && h.output(one).map(<[u8]>::len) != told {
            looks = Some(0);
        }
        h.finished(one).is_some()
    });
    assert_eq!(answers, 7, "each of its requests answered among them");
    assert_eq!(
        host.finished(one).map(|f| f.ending),
        Some(Ending::Exit(0)),
        "answered among them"
    );
    for id in floods {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Child spawned from inside", "Re-parenting" and
/// "Parent promotes a child" (task 4.2, design D2, D13, D14 and D21): a cell
/// forks itself into a child of 16 MiB and egress `none` passing one
/// channel end, starts a program from its files and copies a template of
/// another domain it holds a control handle on; each is its child, the fork
/// holds only the end passed and the channel asked for (not its kernel
/// endpoint, nor the end it was not given), and the parent holds a control
/// handle on it. A label in use, wider egress, a program not in its files
/// and a live cell as a template are refused; a cell without the spawn
/// right makes no child. It narrows a child's egress (not wider), moves one
/// child under another and back, and promotes one, which it can no longer
/// move and whose 2 MiB its own limit loses. A host copy of a cell inherits its kernel endpoint. Everything
/// comes back when they end.
fn children_from_inside() {
    spawns();
    let before = memory_balance();
    spawns();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell without a memory limit that may ask for children, and a host copy
/// of it, are refused each kind (`EDQUOT`): a fork of itself, a program and
/// a copy of a template (design D2 of `finite-default-limits`: only the host
/// makes more of them).
fn a_cell_without_a_memory_limit_cannot_multiply() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/hello", crate::cell::test_image("hello"))
        .expect("a program in its files");
    let image = crate::cell::test_image("asker");
    let asker = host
        .spawn_with_files(image, &[b"asker", b"kinds"], files, true, false)
        .expect("spawn asker");
    host.grant_kernel(asker, kernel::ALL)
        .expect("kernel endpoint");
    let template = idle(&mut host);
    assert!(host.freeze(template));
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    let copy = host.fork(asker, 1).expect("a host copy")[0];
    for id in [asker, copy] {
        host.run(|h| {
            h.output(id)
                .is_some_and(|o| o.iter().filter(|&&b| b == b'\n').count() == 3)
        });
        assert_eq!(
            host.output(id),
            Some(&b"fork 122\nprogram 122\ntemplate 122\n"[..])
        );
        assert_eq!(host.tree().children(id).count(), 0);
    }
}

/// One round of [`children_from_inside`].
fn spawns() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    host.wait_unwatched();
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/hello", crate::cell::test_image("hello"))
        .expect("a program in its files");
    let asker = host
        .spawn_with_files(
            crate::cell::test_image("asker"),
            &[b"asker", b"spawn"],
            files,
            true,
            false,
        )
        .expect("spawn asker");
    let budget = Quota {
        memory: 48 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 5), "a budget for children");
    host.grant_kernel(asker, kernel::ALL)
        .expect("kernel endpoint");
    // A template in a domain of its own, which the asker may copy.
    let template = idle(&mut host);
    assert!(host.freeze(template));
    host.grant(
        Actor::Host,
        asker,
        template,
        rhizo_cap::Rights::CONTROL,
        b"tpl",
    )
    .expect("a control handle on the template");
    let denied = spawn(&mut host, "asker", &[b"denied"]);
    host.grant_kernel(denied, kernel::CHANNEL)
        .expect("kernel endpoint");
    let twin = host.fork(denied, 1).expect("a host copy")[0];
    // Until each copy ran the template from its start, however late the
    // machine runs the CPU woken for it.
    host.run(|h| {
        let nodes: alloc::vec::Vec<u32> = h.tree().iter().map(|n| n.id()).collect();
        let mut copies = nodes
            .into_iter()
            .filter(|id| ![asker, template].contains(id));
        h.output(asker).is_some_and(|o| o.ends_with(b"gone 13\n"))
            && h.tree().children(asker).count() == 1
            && h.finished(denied).is_some()
            && h.finished(twin).is_some()
            && copies.all(|id| h.output(id) == Some(b"idle\n"))
    });
    for cell in [denied, twin] {
        assert_eq!(
            ended(&host, cell),
            (Ending::Exit(0), "kernel 0\nchannel 0\nspawn 13\n".into()),
            "no child without the right; a host copy keeps the endpoint"
        );
    }
    let mut children: Vec<_> = host
        .take_finished()
        .into_iter()
        .filter(|f| f.id != denied && f.id != twin)
        .collect();
    children.sort_by_key(|f| f.id);
    let theirs: Vec<_> = children
        .iter()
        .map(|f| {
            (
                f.ending,
                alloc::string::String::from_utf8_lossy(&f.output).into_owned(),
            )
        })
        .collect();
    assert_eq!(
        theirs,
        [
            (
                Ending::Exit(0),
                "child 2\nchild kernel 2\nold write 32\n".into()
            ),
            (Ending::Exit(0), "hello from a cell\n".into()),
        ]
    );
    let copy = host.tree().children(asker).next().expect("a copy");
    let promoted = host
        .tree()
        .iter()
        .map(|n| n.id())
        .find(|&id| ![asker, template, copy].contains(&id))
        .expect("the promoted copy");
    assert!(host.tree().get(promoted).expect("promoted").is_root());
    let limit = host.tree().get(asker).expect("asker").limits().memory;
    assert_eq!(limit, 46 * MIB, "promotion moves its reservation");
    assert_eq!(host.tree().get(copy).expect("copy").egress(), &Egress::None);
    assert!(host.kill(asker));
    assert!(host.kill(promoted));
    host.run(|_| false);
    assert_eq!(
        ended(&host, asker),
        (
            Ending::Killed,
            "kernel 0\nfork 0 2\ngift gift\nup hi\ncontrol 0\nprogram 0 3\n\
             again 17\nwider 13\nmissing 2\nno memory 12\nno cpu 62\n\
             no sockets 105\ntemplate 0 4\ntemplate 0 5\n\
             no template 22\nnarrow 0\nnarrow wider 13\nreparent 0\nback 0\n\
             promote 0\ngone 13\n"
                .into()
        )
    );
    for cell in [copy, promoted] {
        assert_eq!(ended(&host, cell), (Ending::Killed, "idle\n".into()));
    }
    assert!(host.drop_template(template));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Revocation": a control handle on a template,
/// revoked, stays refused (`EACCES`) once the host grants another cell a
/// handle on another template, whose grant takes the revoked one's number:
/// the first holder never gets a copy of that template.
fn a_revoked_handle_reaches_no_other_cell() {
    use rhizo_control::cell::kernel;
    let control = rhizo_cap::Rights::CONTROL;
    let mut host = Host::new();
    let asker = spawn(&mut host, "asker", &[b"stale"]);
    assert!(
        host.set_limits(asker, quota(48), 5),
        "a budget for children"
    );
    host.grant_kernel(asker, kernel::ALL)
        .expect("kernel endpoint");
    let other = idle(&mut host);
    let templates = [idle(&mut host), idle(&mut host)];
    for t in templates {
        assert!(host.freeze(t));
    }
    let g = host
        .grant(Actor::Host, asker, templates[0], control, b"tpl")
        .expect("a control handle");
    host.revoke(Actor::Host, g).expect("revoked");
    let reused = host
        .grant(Actor::Host, other, templates[1], control, b"tpl")
        .expect("a control handle");
    assert_eq!(reused, g, "the revoked grant's number, taken again");
    host.run(|h| h.finished(asker).is_some());
    assert_eq!(
        ended(&host, asker),
        (Ending::Exit(0), "kernel 0\ntemplate 13\n".into())
    );
    assert!(host.kill(other));
    for t in templates {
        assert!(host.drop_template(t));
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Fork bomb" (task 4.3, design D4): a cell with
/// 64 MiB and 8 descendants forks itself, and each child it gets forks
/// itself in turn, twelve times each; at no point does its subtree hold
/// more than 8 descendants, a cell of another domain runs to its end
/// meanwhile, and everything comes back when the subtree ends.
fn fork_bomb_from_inside() {
    bombs();
    let before = memory_balance();
    bombs();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`fork_bomb_from_inside`].
fn bombs() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let bomb = spawn(&mut host, "asker", &[b"bomb"]);
    let budget = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(bomb, budget, 8), "a budget of 8 cells");
    host.grant_kernel(bomb, kernel::SPAWN)
        .expect("kernel endpoint");
    let other = spawn(&mut host, "hello", &[]);
    let mut deepest = 0;
    host.run(|h| {
        let cells = h.tree().subtree(bomb).expect("live");
        let depth = |c: u32| h.tree().get(c).map_or(0, |n| h.tree().standing(n).depth);
        deepest = cells.iter().map(|&c| depth(c)).fold(deepest, u8::max);
        assert!(cells.len() <= 9, "{} descendants", cells.len() - 1);
        h.finished(other).is_some()
            && cells
                .iter()
                .all(|&c| h.output(c).is_some_and(|o| o.ends_with(b"done\n")))
    });
    assert!(deepest >= 3, "children made children: depth {deepest}");
    assert_eq!(
        ended(&host, other),
        (Ending::Exit(0), "hello from a cell\n".into()),
        "another domain undisturbed"
    );
    assert!(host.kill(bomb));
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Moves that are refused" and "A child turns on
/// its parent" (task 4.3, design D2 and D9): a child holding handles on
/// itself and on its parent, neither with the control right, cannot widen
/// its egress, promote itself, move itself under its parent or its parent
/// under itself, derive a control handle on itself or make a child with
/// wider egress; the host gives it no control handle on itself or its
/// parent either, and the tree is as it was.
fn child_cannot_escape() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let parent = idle(&mut host);
    assert!(host.set_limits(parent, quota(32), 2), "a budget");
    let child_cell = spawn(&mut host, "asker", &[b"escape"]);
    host.place(child_cell, parent, child(24, 1), 0)
        .expect("placed under the parent");
    host.grant_kernel(child_cell, kernel::ALL)
        .expect("kernel endpoint");
    let observe = rhizo_cap::Rights::OBSERVE;
    for (target, label) in [(child_cell, &b"self"[..]), (parent, b"parent")] {
        host.grant(Actor::Host, child_cell, target, observe, label)
            .expect("a handle without control");
    }
    for target in [child_cell, parent] {
        assert!(
            host.grant(
                Actor::Host,
                child_cell,
                target,
                rhizo_cap::Rights::CONTROL,
                b"ctl"
            )
            .is_err(),
            "no control on itself or an ancestor"
        );
    }
    host.run(|h| h.finished(child_cell).is_some());
    assert_eq!(
        ended(&host, child_cell),
        (
            Ending::Exit(0),
            "narrow self 13\npromote self 13\nreparent self 13\n\
             reparent parent 13\ncontrol self 13\nwider child 13\n"
                .into()
        )
    );
    let n = host.tree().get(parent).expect("parent");
    assert!(n.is_root());
    assert_eq!(n.children(), 0, "it made no child");
    assert!(host.kill(parent));
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// Design D12 of `add-cell-hierarchy`, row 11 (task 4.3): children a cell
/// makes, by fork, from its own files and from a template, never touch
/// the executables the host keeps loaded: which are kept, and their order
/// of use, are as they were.
fn image_cache_untouched_by_cells() {
    use rhizo_control::cell::kernel;
    crate::cell::drop_images();
    let mut host = Host::new();
    let template = spawn(&mut host, "hello", &[]);
    assert!(host.freeze(template));
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/hello", crate::cell::test_image("hello"))
        .expect("a program in its files");
    let asker = host
        .spawn_with_files(
            crate::cell::test_image("asker"),
            &[b"asker", b"kinds"],
            files,
            true,
            false,
        )
        .expect("spawn asker");
    let budget = Quota {
        memory: 48 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 3), "a budget for children");
    host.grant_kernel(asker, kernel::SPAWN)
        .expect("kernel endpoint");
    host.grant(
        Actor::Host,
        asker,
        template,
        rhizo_cap::Rights::CONTROL,
        b"tpl",
    )
    .expect("a control handle on the template");
    let kept = crate::cell::kept_images();
    assert_eq!(kept.len(), 2, "hello, then the asker");
    host.run(|h| {
        h.output(asker).is_some_and(|o| {
            // A whole line: on several CPUs the kill below can
            // otherwise land between "template 0" and its count.
            o.split_inclusive(|&b| b == b'\n')
                .any(|l| l.starts_with(b"template") && l.ends_with(b"\n"))
        }) && h.tree().children(asker).next().is_none()
    });
    assert_eq!(crate::cell::kept_images(), kept, "the cache as it was");
    let mut theirs: Vec<_> = host
        .take_finished()
        .into_iter()
        .map(|f| alloc::string::String::from_utf8_lossy(&f.output).into_owned())
        .collect();
    theirs.sort();
    assert_eq!(
        theirs,
        ["forked\n", "hello from a cell\n", "hello from a cell\n"]
    );
    assert!(host.kill(asker));
    host.run(|_| false);
    assert_eq!(
        ended(&host, asker),
        (
            Ending::Killed,
            "fork 0 2\nprogram 0 3\ntemplate 0 4\n".into()
        )
    );
    assert!(host.drop_template(template));
    assert!(host.tree().is_empty());
}

/// Spec `control-plane`, "Lists in parts": with little memory left, a list
/// comes in smaller parts that show every cell once, and with none a part
/// is refused instead of stopping the kernel.
fn a_list_goes_in_small_parts_when_memory_is_short() {
    use rhizo_control::part::{Names, Part, Progress};
    use rhizo_control::{Body, CellInfo, Error, Message, State};
    // The frame of the part from `from` on of a table of `cells`, all but
    // the walk of the tree as the control kernel makes it.
    let part = |cells: u32, from: u32| -> Result<(Body, usize), Error> {
        let mut part = Part::new(Some(from));
        for id in from.max(1)..=cells {
            let row = || CellInfo {
                id,
                image: b"idle".to_vec(),
                state: State::Running,
                tree: None,
            };
            if !part.offer(id, Some(4), row)? {
                break;
            }
        }
        let mut names = Names::new(part.rows.iter().map(|r| r.id))?;
        names.found(from.max(1), 7);
        assert_eq!(names.host(from.max(1)), 7);
        let reply = Message::Done {
            ns: 1,
            body: part.body(cells + 1, 0),
        };
        let frame = reply.encode(1).len();
        let Message::Done { body, .. } = reply else {
            unreachable!()
        };
        Ok((body, frame))
    };
    let count = |body: &Body| match body {
        Body::Part { body, .. } => match &**body {
            Body::List(rows) => rows.len(),
            _ => 0,
        },
        _ => 0,
    };
    const CELLS: u32 = 5000;
    let full = part(CELLS, 0).map(|(body, _)| count(&body)).unwrap();
    // Each block holds the one before, as no table has room for all the
    // holes that earlier tests left.
    struct Block(Vec<Block>);
    let mut held: Vec<Block> = Vec::new();
    let spare: Vec<u8> = Vec::with_capacity(200 << 10);
    let mut seen = alloc::vec![0u8; CELLS as usize + 1];
    let mut size = 1 << 20;
    while size >= 64 {
        let mut more = Vec::new();
        if more.try_reserve_exact(size / size_of::<Block>()).is_ok() {
            more.push(Block(held));
            held = more;
        } else {
            size /= 2;
        }
    }
    let refused = part(3, 0).map(|_| ());
    let names = Names::new(1..1000).map(|_| ());
    // With 200 KiB: three rows, then the long list, in more parts.
    drop(spare);
    let three = part(3, 0).map(|(body, _)| count(&body));
    let (mut progress, mut parts, mut most) = (Progress::default(), 0, 0);
    let ended = loop {
        let Ok((body, _)) = part(CELLS, progress.from) else {
            break Err(Error::NoMemory);
        };
        parts += 1;
        most = most.max(count(&body));
        let Body::Part {
            next, end, body, ..
        } = body
        else {
            break Err(Error::Malformed);
        };
        if let Body::List(rows) = *body {
            rows.iter().for_each(|r| seen[r.id as usize] += 1);
        }
        match progress.more(next, end) {
            Ok(true) => {}
            Ok(false) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    // One by one: dropped whole, each block would drop the next inside.
    while let Some(Block(before)) = held.pop() {
        held = before;
    }
    assert_eq!(refused, Err(Error::NoMemory));
    assert_eq!(names, Err(Error::NoMemory));
    assert_eq!(three, Ok(3));
    assert_eq!(ended, Ok(()));
    assert!(seen[1..].iter().all(|&n| n == 1), "each cell once");
    assert!(
        (1..full).contains(&most),
        "{parts} parts of at most {most} rows, {full} with memory"
    );
}

/// A cell that narrows the policies of a subtree, or moves it under one
/// with narrower ones, is refused whole without the memory for them, and
/// nothing stays set aside; with it, the same request passes.
fn policies_narrowed_without_memory_stay() {
    use rhizo_cap::{Proto, Rule};
    let net = |a: [u8; 4], len| {
        let rule = Rule::new(Proto::Tcp, a, len, 1, 9).expect("a rule");
        Egress::rules(&[rule]).expect("a list")
    };
    let (wide, narrow) = (net([10, 0, 0, 0], 8), net([10, 1, 0, 0], 16));
    let mut host = Host::new();
    let [root, moved, to, below] = [(); 4].map(|()| spawn(&mut host, "idle", &[]));
    let quota = Quota {
        memory: 48 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 16));
    host.set_policy(root, wide.clone(), wide.clone(), Actor::Host)
        .expect("its policy");
    for (id, parent, mib, egress) in [
        (moved, root, 16, &wide),
        (to, root, 24, &narrow),
        (below, moved, 4, &wide),
    ] {
        let spec = Spec {
            limits: Limits {
                memory: mib << 20,
                cpu_ns: u64::MAX,
                sockets: 0,
                cells: mib as u32 / 4,
            },
            egress: egress.clone(),
            ..Spec::default()
        };
        host.adopt(id, parent, spec, Actor::Host).expect("placed");
    }
    let by = Actor::Cell(root);
    let egress = |h: &Host| [moved, below].map(|id| h.tree().get(id).map(|n| n.egress().clone()));
    let aside = memory::RESERVE.frames();
    let mut held = take_all_frames();
    for _ in 0..2 {
        let refused = [
            host.set_policy(moved, narrow.clone(), narrow.clone(), by),
            host.reparent(moved, to, by),
        ];
        assert_eq!(refused, [Err(TreeError::NoMemory); 2]);
        assert_eq!(egress(&host), [(); 2].map(|()| Some(wide.clone())));
        assert_eq!(host.tree().get(moved).map(|n| n.parent()), Some(root));
        assert_eq!(memory::RESERVE.frames(), aside, "nothing kept for it");
    }
    host.tree().check().expect("consistent");
    give_frames_back(&mut held);
    host.set_policy(below, narrow.clone(), narrow.clone(), by)
        .expect("narrowed");
    host.reparent(moved, to, by).expect("moved");
    assert_eq!(egress(&host), [(); 2].map(|()| Some(narrow.clone())));
    assert_eq!(memory::RESERVE.frames(), aside);
    assert!(host.kill(root));
}

/// Every free frame but 1 MiB, the kernel's own among them: a list, each
/// holding the address of the one before.
fn take_all_frames() -> u64 {
    crate::heap::trim();
    let mut last = 0;
    while memory::free_bytes() > 1 << 20 {
        let Some(frame) = memory::with_frames(|f| f.alloc()).flatten() else {
            break;
        };
        DirectMap.write_u64(frame, last);
        last = frame;
    }
    last
}

fn give_frames_back(last: &mut u64) {
    while *last != 0 {
        let frame = core::mem::replace(last, DirectMap.read_u64(*last));
        memory::with_frames(|f| f.free(frame));
    }
}
