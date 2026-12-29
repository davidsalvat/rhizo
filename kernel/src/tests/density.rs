//! Memory accounting and density (H9), and waking sleeping cells.

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(memory_pressure_fails_cells_not_the_kernel, 48),
    ktest_case!(a_thousand_idle_cells, 37),
    ktest_case!(host_operations_find_cells_among_many_sleepers, 175),
    ktest_case!(memory_full_of_cells_is_refused_cleanly),
    ktest_case!(a_woken_cell_runs_at_once),
    ktest_case!(a_wake_before_the_sleep_is_kept),
    ktest_case!(a_late_worker_keeps_its_schedule, 22),
    ktest_case!(a_wait_on_descriptors_keeps_no_time),
    ktest_case!(a_suspended_wait_on_descriptors_keeps_its_time_left, 40),
    ktest_case!(a_forked_wait_on_descriptors_keeps_its_deadline, 40),
    ktest_case!(a_template_travels_as_bytes),
    ktest_case!(only_waiting_cells_are_parked),
    ktest_case!(a_parked_cell_wakes_on_its_deadline),
    ktest_case!(a_parked_cell_is_woken_short_of_memory),
    ktest_case!(a_parked_cell_is_signalled_short_of_memory),
    ktest_case!(a_signal_that_wakes_nothing_leaves_a_parked_cell),
    ktest_case!(a_signal_a_cell_ignores_leaves_it_waiting),
    ktest_case!(a_signal_waits_for_a_parked_cells_memory),
    ktest_case!(a_host_wake_up_with_nothing_to_end_leaves_a_cell_waiting),
    ktest_case!(a_signal_that_ends_a_parked_cell_ends_it),
    ktest_case!(sigkill_ends_a_parked_cell_short_of_memory),
    ktest_case!(a_parked_cell_whose_wait_ends_waits_for_its_memory),
    ktest_case!(parked_cells_take_turns_for_their_memory),
    ktest_case!(what_only_a_drop_frees_reaches_a_waiting_cell),
    ktest_case!(cells_that_wait_look_in_vain_once_a_second),
    ktest_case!(a_parked_cell_at_its_limit_has_its_tables_back),
    ktest_case!(a_standstill_ends_with_what_the_host_frees),
    ktest_case!(notices_kept_for_a_parked_cell_stay_bounded),
    ktest_case!(parking_leaves_the_tables_it_frees),
    ktest_case!(a_parked_cell_wakes_on_its_socket),
    ktest_case!(a_parked_cell_suspends_and_resumes),
    ktest_case!(parked_cells_give_their_memory_back),
    ktest_case!(freed_blocks_are_reported_once),
    ktest_case!(a_reported_block_is_allocated_again),
    ktest_case!(blocks_freed_before_quiet_are_reported),
    ktest_case!(allocations_wait_for_a_report),
    ktest_case!(captured_output_waits_for_a_report),
    ktest_case!(a_parked_cell_operated_on_waits_for_a_report),
    ktest_case!(a_refused_operation_leaves_a_parked_cell_waiting),
    ktest_case!(a_wait_ends_while_reports_go_on),
    ktest_case!(captured_output_waits_for_a_promise),
    ktest_case!(a_promise_nobody_takes_is_waited_for_once),
    ktest_case!(room_not_printed_to_goes_back),
    ktest_case!(room_goes_back_only_with_memory_to_spare),
    ktest_case!(a_call_waits_only_as_it_says_its_size),
    ktest_case!(a_wait_ends_while_promises_come_and_go),
    ktest_case!(pressure_parks_waiting_cells_before_refusing),
    ktest_case!(memory_a_cell_filled_comes_back_whole),
];

/// Memory that is not leaked: frames free in the allocator plus frames the
/// kernel heap holds (it keeps some small-object pages for reuse), and
/// the heap's live allocations; measured with no image kept loaded (spec
/// `cells`, image cache: those frames are the kernel's until dropped), the
/// file system cells without files share already built (once, on first
/// use: its allocations are the kernel's from then on), no connection
/// through the card still closing ([`settle_wire`]) and the maps of
/// published pages built anew, each of their entries counted as well: how
/// many blocks they take depends on what came and went in them.
pub(super) fn memory_balance() -> (u64, usize) {
    settle_wire();
    crate::cell::drop_images();
    drop(crate::cell::no_files());
    let entries = crate::cell::settle_pages();
    (free_or_in_heap(), crate::heap::stats().live + entries)
}

/// Waits until every connection through the network card has finished
/// closing (`smoltcp` keeps one until its peer acknowledges the close),
/// polling the card for at most 10 seconds: what an earlier test left
/// closing is not counted against a later one (change
/// `shard-kernel-tests`), and a connection that never closes fails.
pub(super) fn settle_wire() {
    let mut host = Host::new();
    let end = crate::cell::now_ns() + 10_000_000_000;
    while crate::cell::wire_busy() && crate::cell::now_ns() < end {
        host.wire_address(0);
    }
    assert!(!crate::cell::wire_busy(), "the card's connections closed");
}

/// Frames free in the allocator plus those the kernel heap holds, the page
/// tables of its window included: the same whenever the heap gives its free
/// pages back (change `add-heap-trim`) or first uses the window, which
/// depends on what ran before.
pub(super) fn free_or_in_heap() -> u64 {
    let in_heap = crate::heap::stats().pages + crate::heap::window::tables();
    memory::free_bytes() + in_heap as u64 * FRAME_SIZE
}

/// Twenty cells each wanting 16 MiB of memory, or 16 MiB of files, at once:
/// more than memory holds. Some are refused (`FAIL` from their own checks,
/// or a fault), the rest finish, the kernel keeps running, and nothing
/// leaks: every frame is back in the allocator or in the heap, and every
/// heap allocation is freed.
fn memory_pressure_fails_cells_not_the_kernel() {
    fn flood(name: &str, args: &[&[u8]]) -> (usize, usize) {
        let mut host = Host::new();
        let ids: Vec<u32> = (0..20).map(|_| spawn(&mut host, name, args)).collect();
        // Each keeps what it took, asleep, until every one has taken its
        // own or been refused: they want it at once whatever order the
        // CPUs run them in (on several CPUs, one may run each to its end
        // alone, and then none is refused).
        host.run(|h| {
            ids.iter()
                .all(|&id| h.asleep(id) || h.finished(id).is_some())
        });
        for &id in &ids {
            assert!(
                host.wake(id) || host.finished(id).is_some(),
                "{name}: cell {id} woken"
            );
        }
        host.run(|_| false);
        let (mut done, mut refused) = (0, 0);
        for id in ids {
            match ended(&host, id) {
                (Ending::Exit(0), _) => done += 1,
                (Ending::Exit(1), out) if out.contains("FAIL") => refused += 1,
                (Ending::Fault, _) => refused += 1,
                other => panic!("{name}: unexpected ending {other:?}"),
            }
        }
        (done, refused)
    }
    for (name, args) in [
        ("ballast", &[&b"all"[..], b"16", b"hold"][..]),
        ("filer", &[&b"16"[..], b"hold"][..]),
    ] {
        let before = memory_balance();
        let (done, refused) = flood(name, args);
        assert!(
            done > 0 && refused > 0,
            "{name}: {done} finished, {refused} refused"
        );
        assert_eq!(memory_balance(), before, "{name}: nothing leaked");
    }
}

/// 1000 idle cells forked from one template, all live at once, each costing
/// a few pages beyond what it shares; killing them returns all of it.
fn a_thousand_idle_cells() {
    const N: usize = 1000;
    fn round() -> u64 {
        let mut host = Host::new();
        let template = spawn(&mut host, "idle", &[]);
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
        // Each child runs into its sleep, even if preempted on the way (a
        // loaded host; once all sleep, a step would wait an hour).
        for &id in &ids {
            while !host.asleep(id) {
                host.step();
            }
        }
        assert_eq!(host.live(), N);
        let per_cell = (before - memory::free_bytes()) / N as u64;
        for id in ids {
            assert!(host.kill(id));
        }
        per_cell
    }
    let before = memory_balance();
    let per_cell = round();
    assert!(per_cell < 64 << 10, "{per_cell} bytes per idle cell");
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// Host operations find a cell among hundreds of sleepers by its
/// identifier (design D2 of `heap-caches-cell-index`), between runs and
/// from a run's stop condition while the other CPUs run.
fn host_operations_find_cells_among_many_sleepers() {
    const N: usize = 300;
    let mut host = Host::new();
    let template = spawn(&mut host, "idle", &[]);
    while host.output(template) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.freeze(template));
    let mut ids: Vec<u32> = (0..N)
        .map(|_| {
            host.spawn_from_template(template, false, false)
                .expect("fork")
        })
        .collect();
    // Each runs into its sleep (once all sleep, a step would wait an hour).
    for &id in &ids {
        while !host.asleep(id) {
            host.step();
        }
    }
    // Between runs: suspended, resumed and killed, every seventh from the
    // last.
    for i in (0..N).rev().step_by(7) {
        let id = ids.swap_remove(i);
        let snapshot = host.suspend(id).expect("suspend a sleeper");
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Suspended));
        assert!(!host.asleep(id) && !host.kill(id), "{id} is gone");
        let back = host
            .resume(snapshot, Resume::Lazy, false, false)
            .expect("resume");
        assert!(host.kill(back));
    }
    assert_eq!(host.live(), ids.len());
    // From the stop condition: each forked, its child and itself killed.
    host.look_every(Some(1_000_000));
    let mut left = ids.clone();
    host.run(|h| {
        let Some(id) = left.pop() else {
            return true;
        };
        let child = h.fork(id, 1).expect("fork a sleeper")[0];
        assert!(h.kill(child) && h.kill(id));
        assert!(!h.kill(id), "{id} is gone");
        false
    });
    assert_eq!(host.live(), 0);
    for id in ids {
        assert_eq!(host.finished(id).map(|f| f.ending), Some(Ending::Killed));
    }
}

/// Idle cells forked until memory runs out (spec `benchmarks`, server
/// workload): the kernel refuses the next spawn, fork and eager resume, a
/// cell asking for memory gets `ENOMEM`, nothing panics, and every byte
/// comes back.
fn memory_full_of_cells_is_refused_cleanly() {
    let o = crate::workloads::fill_memory();
    assert!(o.cells > 1000, "{o:?}");
    assert!(
        o.spawn_refused && o.fork_refused && o.resume_refused && o.hog_enomem,
        "{o:?}"
    );
    assert_eq!(o.leaked_bytes, 0, "{o:?}");
    // The heap gave back the pages of the cells' kernel records (change
    // `add-heap-trim`): it keeps at most what its next trim waits for.
    let spike = o.heap_peak_bytes;
    assert!(
        spike > 2 * TRIM_AT as u64,
        "a spike of {spike} bytes: {o:?}"
    );
    assert!(o.heap_kept_bytes <= 2 * TRIM_AT as u64, "{o:?}");
}

/// A sleeping cell woken by the host (the stand-in for a user's message)
/// runs at once: `worker` sleeps an hour after `ready`, then works for one
/// second and exits.
fn a_woken_cell_runs_at_once() {
    let mut host = Host::new();
    let id = spawn(&mut host, "worker", &[b"cpu", b"10", b"1"]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    assert!(host.wake(id));
    assert!(!host.wake(u32::MAX), "no such cell");
    host.run(|h| h.finished(id).is_some());
    let (ending, output) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0), "{output}");
    assert!(output.starts_with("ready\nops="), "{output}");
}

/// A wake from the host that comes while the cell is still on its way to
/// its sleep is kept for that sleep (design D5 of `add-socket-wait-queues`):
/// `a_woken_cell_runs_at_once` hung when a tick preempted the cell between
/// printing `ready` and sleeping, and the wake found nothing to end. Here
/// the cell yields between the two, so the wake always comes first.
fn a_wake_before_the_sleep_is_kept() {
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"3600000", b"yield"]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    // Before or at its yield: runnable, not asleep.
    assert!(host.wake(id));
    // Its yield, then its sleep of an hour, which ends at once.
    run_to_end(&mut host, &[id]);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "ready\nwoken\n".into()));
}

/// A `worker` kept from running keeps its schedule (change
/// `fix-density-p99`): its operations stay one period apart from its first,
/// so those it missed run at once and the next at its time. Counted from
/// the end of the last operation instead, every wait for a CPU moved a
/// worker's later operations, and the server load's busy queues bunched
/// its workers into bursts that came back every period. Kept from running
/// from 300 to 550 ms into 1 s of 100 ms periods, it still runs 10
/// operations (9 if the last comes too close to its end), not 8.
fn a_late_worker_keeps_its_schedule() {
    const MS: u64 = 1_000_000;
    let mut host = Host::new();
    let id = spawn(&mut host, "worker", &[b"cpu", b"100", b"1"]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    assert!(host.wake(id));
    let woken = crate::cell::now_ns();
    // Only this CPU's steps run cells: no step, no operation.
    while crate::cell::now_ns() - woken < 300 * MS {
        host.step();
    }
    while crate::cell::now_ns() - woken < 550 * MS {
        crate::cell::timed_wait(10 * MS);
    }
    host.run(|h| h.finished(id).is_some());
    let (ending, output) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0), "{output}");
    let ops = output
        .strip_prefix("ready\nops=")
        .and_then(|n| n.trim().parse::<u64>().ok());
    assert!(matches!(ops, Some(9 | 10)), "{output}");
}

/// A wait on descriptors with a timeout (an hour in `epoll_pwait`, as
/// libuv waits for its next timer) is timed out in a cell spawned from a
/// template frozen during it, and by a wake from the host: the call, made
/// again, returns at once instead of waiting its whole timeout again
/// (design D1 of `fast-node-template`; every fork of the Node.js template
/// waited its 50 ms pause again).
fn a_wait_on_descriptors_keeps_no_time() {
    let mut host = Host::new();
    let waiting = |host: &mut Host| {
        let id = spawn(host, "sleeper", &[b"3600000", b"epoll"]);
        while !(host.output(id) == Some(b"ready\n") && host.waits(id)) {
            host.step();
        }
        id
    };
    let template = waiting(&mut host);
    assert!(host.freeze(template));
    let child = host
        .spawn_from_template(template, true, false)
        .expect("fork");
    let woken = waiting(&mut host);
    assert!(host.wake(woken));
    // The call made again, `timed out`, the exit.
    run_to_end(&mut host, &[child, woken]);
    // The fork's output starts after the template's `ready`.
    assert_eq!(ended(&host, child), (Ending::Exit(0), "timed out\n".into()));
    assert_eq!(
        ended(&host, woken),
        (Ending::Exit(0), "ready\ntimed out\n".into())
    );
}

/// A cell suspended 1.5 s into a 2 s wait in `epoll_pwait`, then resumed
/// from its exported snapshot, times out about 0.5 s after the resume, not
/// 2 s (design D5 of `snapshots-on-disk`: its snapshot keeps the call's
/// time left).
fn a_suspended_wait_on_descriptors_keeps_its_time_left() {
    const WAIT_NS: u64 = 2_000_000_000;
    const BEFORE_NS: u64 = 1_500_000_000;
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"2000", b"epoll"]);
    while !(host.output(id) == Some(b"ready\n") && host.waits(id)) {
        host.step();
    }
    let waited = crate::cell::now_ns();
    while crate::cell::now_ns() - waited < BEFORE_NS {
        crate::cell::timed_wait(BEFORE_NS / 10);
    }
    let bytes = host
        .suspend(id)
        .expect("live")
        .export(&DirectMap, crate::arch::mem::crc32c);
    let snapshot =
        Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crate::arch::mem::crc32c)
            .expect("valid");
    let left: Vec<u64> = snapshot.deadlines(0).iter().map(|d| d.1).collect();
    assert!(
        matches!(left[..], [ns] if ns > 0 && ns <= WAIT_NS - BEFORE_NS),
        "time left {left:?}"
    );
    let t0 = crate::cell::now_ns();
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    host.run(|h| h.finished(id).is_some());
    let took = crate::cell::now_ns() - t0;
    assert_eq!(ended(&host, id), (Ending::Exit(0), "timed out\n".into()));
    assert!(took < BEFORE_NS, "timed out {took} ns after the resume");
}

/// A cell forked 1.5 s into a 2 s wait in `epoll_pwait`: its copy's call,
/// made again, times out when the source's does, not 2 s after the fork.
fn a_forked_wait_on_descriptors_keeps_its_deadline() {
    const WAIT_NS: u64 = 2_000_000_000;
    const BEFORE_NS: u64 = 1_500_000_000;
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"2000", b"epoll"]);
    while !(host.output(id) == Some(b"ready\n") && host.waits(id)) {
        host.step();
    }
    let waited = crate::cell::now_ns();
    while crate::cell::now_ns() - waited < BEFORE_NS {
        crate::cell::timed_wait(BEFORE_NS / 10);
    }
    let copy = host.fork(id, 1).expect("forked")[0];
    host.run(|h| h.finished(copy).is_some());
    let took = crate::cell::now_ns() - waited;
    assert_eq!(ended(&host, copy), (Ending::Exit(0), "timed out\n".into()));
    assert!(took < WAIT_NS + BEFORE_NS / 2, "timed out after {took} ns");
    host.run(|h| h.finished(id).is_some());
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), "ready\ntimed out\n".into())
    );
}

/// A template saved as bytes and loaded back (design D3 of
/// `snapshots-on-disk`) is a template: never run, its copies start where
/// it was frozen and keep no time (an hour in `epoll_pwait` times out at
/// once), and every frame comes back once both templates are dropped.
fn a_template_travels_as_bytes() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"3600000", b"epoll"]);
    while !(host.output(id) == Some(b"ready\n") && host.waits(id)) {
        host.step();
    }
    assert!(host.freeze(id));
    let bytes = host
        .template_snapshot(id)
        .expect("a template")
        .export(&DirectMap, crate::arch::mem::crc32c);
    let snapshot =
        Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crate::arch::mem::crc32c)
            .expect("valid");
    let loaded = host.load_template(snapshot).expect("fits");
    assert!(host.drop_template(id));
    assert!(host.template_snapshot(id).is_none(), "dropped");
    let copies: Vec<u32> = (0..2)
        .map(|_| host.spawn_from_template(loaded, true, false).expect("copy"))
        .collect();
    run_to_end(&mut host, &copies);
    for c in copies {
        assert_eq!(ended(&host, c), (Ending::Exit(0), "timed out\n".into()));
    }
    assert!(host.drop_template(loaded));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Runs the host until every cell of `ids` has ended, 10 s at most: steps
/// end with their slice, which can come before a cell's wait on a loaded
/// host, so no count of them is enough; a cell left asleep for an hour
/// fails the test instead of hanging it.
fn run_to_end(host: &mut Host, ids: &[u32]) {
    let by = crate::cell::now_ns() + 10_000_000_000;
    host.run_until(by, |h| ids.iter().all(|&id| h.finished(id).is_some()));
    for &id in ids {
        assert!(host.finished(id).is_some(), "cell {id} did not end in 10 s");
    }
}

/// Parks cell `id` as soon as it waits (change `park-idle-cells`),
/// stepping the host until then: a step ends with its slice, which can
/// come before the wait on a loaded host. Returns the free memory right
/// before and right after the `park` that took it.
pub(super) fn park_when_waiting(host: &mut Host, id: u32) -> (u64, u64) {
    for _ in 0..100 {
        let live = memory::free_bytes();
        if host.park(id) {
            let parked = memory::free_bytes();
            assert!(host.is_parked(id));
            return (live, parked);
        }
        host.step();
    }
    panic!(
        "cell {id} never waited: waits {}, asleep {}, parked {}, ended {:?}",
        host.waits(id),
        host.asleep(id),
        host.is_parked(id),
        host.finished(id).map(|f| f.ending)
    );
}

/// Spec `snapshots`, "A running cell is not parked": neither a cell with a
/// runnable thread nor a frozen template is parked, and the call says so.
fn only_waiting_cells_are_parked() {
    let mut host = Host::new();
    let spinner = spawn(&mut host, "spin", &[]);
    assert!(!host.park(spinner), "a runnable cell");
    host.step();
    assert!(!host.park(spinner), "a cell preempted, still runnable");
    assert!(!host.is_parked(spinner));
    let template = spawn(&mut host, "idle", &[]);
    while host.output(template) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.freeze(template));
    assert!(!host.park(template), "a frozen template");
    assert!(host.kill(spinner));
}

/// Spec `snapshots`, "Parked cells wake as live ones", deadline: a cell
/// sleeping 50 ms, parked, runs again once its deadline passes and ends as
/// the same cell left live does.
fn a_parked_cell_wakes_on_its_deadline() {
    let mut host = Host::new();
    let parked = spawn(&mut host, "sleeper", &[b"50"]);
    let live = spawn(&mut host, "sleeper", &[b"50"]);
    park_when_waiting(&mut host, parked);
    host.run(|h| h.finished(parked).is_some() && h.finished(live).is_some());
    assert_eq!(ended(&host, parked), (Ending::Exit(0), "slept ok\n".into()));
    assert_eq!(ended(&host, parked), ended(&host, live));
}

/// Takes every frame cells may take, the executables kept loaded dropped
/// first, so that no parked cell's tables fit; returns them as a list for
/// [`give_back`].
fn take_all() -> u64 {
    crate::cell::drop_images();
    take_more(u64::MAX)
}

/// Adds every frame cells may take to those of [`take_all`], the heap's idle
/// pages among them, without dropping an executable.
fn take_more(mut held: u64) -> u64 {
    crate::heap::trim();
    while memory::cell_may_hold(FRAME_SIZE, 0) {
        let frame = memory::alloc_for_cell(1).expect("a frame");
        DirectMap.write_u64(frame, held);
        held = frame;
    }
    held
}

/// Frees the frames of [`take_all`].
fn give_back(mut held: u64) {
    while held != u64::MAX {
        let next = DirectMap.read_u64(held);
        memory::with_frames(|f| f.free_contiguous(held, 1));
        held = next;
    }
}

/// Spec `snapshots`, "Woken short of memory", the host's wake-up: a cell
/// parked in an hour's sleep, woken while its tables do not fit, runs on
/// once memory is back, as a cell woken live would; the wake-up is not
/// lost (the one-CPU stall of `memory_pressure_fails_cells_not_the_kernel`).
fn a_parked_cell_is_woken_short_of_memory() {
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"3600000", b"yield"]);
    park_when_waiting(&mut host, id);
    let held = take_all();
    let woken = host.wake(id);
    give_back(held);
    assert!(woken, "a live cell");
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        h.finished(id).is_some()
    });
    assert!(host.finished(id).is_some(), "woken");
    assert_eq!(ended(&host, id), (Ending::Exit(0), "ready\nwoken\n".into()));
}

/// Spec `snapshots`, "Woken short of memory", a signal: a cell with a
/// handler for `SIGTERM`, parked while it waits for it in `sigsuspend`, is
/// sent it as by another cell while its tables do not fit; once memory is
/// back it runs its handler and ends as a cell signalled live would.
fn a_parked_cell_is_signalled_short_of_memory() {
    let mut host = Host::new();
    let id = spawn(&mut host, "peers", &[b"target"]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    park_when_waiting(&mut host, id);
    let held = take_all();
    assert!(Host::file_signal(id, 15), "filed");
    host.post_notices();
    give_back(held);
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        h.finished(id).is_some()
    });
    assert!(host.finished(id).is_some(), "signalled");
    assert_eq!(
        ended(&host, id),
        (
            Ending::Exit(0),
            "ready\nSIGTERM from 0 uid 0 code 0\n".into()
        )
    );
}

/// Spec `snapshots`, "Woken short of memory", a signal that wakes
/// nothing: a parked cell that blocks `SIGUSR1`, asleep, is sent it and an
/// ignored `SIGCHLD` while its tables do not fit. It stays parked and
/// asleep (a peer cannot make it run, and end for lack of memory, by
/// signalling it), and once memory is back it wakes at its deadline with
/// `SIGUSR1` pending.
fn a_signal_that_wakes_nothing_leaves_a_parked_cell() {
    let mut host = Host::new();
    let id = spawn(&mut host, "peers", &[b"nap"]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    park_when_waiting(&mut host, id);
    let held = take_all();
    for sig in [10, 17] {
        assert!(Host::file_signal(id, sig), "filed");
        host.post_notices();
    }
    let parked = (host.is_parked(id), host.asleep(id));
    give_back(held);
    assert_eq!(parked, (true, true), "parked and asleep");
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        h.finished(id).is_some()
    });
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), "ready\npending 1\n".into())
    );
}

/// What the cells of `peers wait` wait for.
const WAITS: [&[u8]; 3] = [b"input", b"futex", b"nap"];

/// Cell `peers wait how`, parked in its wait, with a handler for `SIGUSR1`
/// and its standard input written by the host.
fn parked_in(host: &mut Host, how: &[u8]) -> u32 {
    let mut files = rhizo_fs::Fs::default();
    files.host_input().expect("standard input");
    let argv: &[&[u8]] = &[b"peers", b"wait", how];
    let image = crate::cell::test_image("peers");
    let id = host.spawn_with_files(image, argv, files, true, false);
    let id = id.expect("spawn");
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    park_when_waiting(host, id);
    id
}

/// Sends `sig` to cell `id` as another cell would, and runs the host for
/// 50 ms.
fn signal_and_run(host: &mut Host, id: u32, sig: u8) {
    assert!(Host::file_signal(id, sig), "filed");
    host.post_notices();
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
}

/// Cell `id` of [`parked_in`] is given what it waits for, if a signal did
/// not end its wait, and ends having run its handler `handled` times.
fn serves(host: &mut Host, id: u32, how: &[u8], handled: u32) {
    if how == b"input" {
        assert_eq!(host.input(id, Some(b"x")), Some(Ok(())));
    }
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        h.finished(id).is_some()
    });
    let end = match how {
        b"input" => "input 1 errno 0",
        b"futex" => "futex -1 errno 4",
        _ => "nap -1 errno 4",
    };
    let out = alloc::format!("ready\n{end} handled {handled}\n");
    assert_eq!(ended(host, id), (Ending::Exit(0), out));
}

/// Spec `snapshots`, "A signal a cell ignores": a cell parked as it waits
/// for its input, on a futex or until a deadline is sent `SIGCHLD`, which
/// it ignores, short of memory. It waits on, parked, and serves after.
fn a_signal_a_cell_ignores_leaves_it_waiting() {
    for how in WAITS {
        let mut host = Host::new();
        let id = parked_in(&mut host, how);
        let held = take_all();
        signal_and_run(&mut host, id, 17);
        let waits = (host.is_parked(id), host.waits(id));
        give_back(held);
        assert_eq!(waits, (true, true), "{how:?}");
        if how != b"input" {
            assert!(Host::file_signal(id, 10), "filed");
            host.post_notices();
        }
        serves(&mut host, id, how, u32::from(how != b"input"));
    }
}

/// Spec `snapshots`, "Woken short of memory", the wait for it: the same
/// cells are sent an ignored signal, then one they handle. They wait on,
/// parked, for as long as their tables do not fit, then run the handler.
fn a_signal_waits_for_a_parked_cells_memory() {
    for how in WAITS {
        let mut host = Host::new();
        let id = parked_in(&mut host, how);
        let held = take_all();
        signal_and_run(&mut host, id, 17);
        signal_and_run(&mut host, id, 10);
        let waits = (host.is_parked(id), host.waits(id));
        give_back(held);
        assert_eq!(waits, (true, true), "{how:?}");
        // No one wakes it again: it finds its memory by itself.
        host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
        assert!(!host.is_parked(id), "{how:?} has its memory back");
        serves(&mut host, id, how, 1);
    }
}

/// Spec `snapshots`, "Woken by the host": a cell parked as it waits for its
/// input is woken by the host, with no deadline to end, short of memory. It
/// waits on, parked, and serves.
fn a_host_wake_up_with_nothing_to_end_leaves_a_cell_waiting() {
    let mut host = Host::new();
    let id = parked_in(&mut host, b"input");
    let held = take_all();
    let woken = host.wake(id);
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
    let waits = (host.is_parked(id), host.waits(id));
    give_back(held);
    assert_eq!((woken, waits), (true, (true, true)));
    serves(&mut host, id, b"input", 0);
}

/// Spec `snapshots`, "A signal that ends a parked cell": one whose default
/// action ends the cell ends it by that signal, short of memory too.
fn a_signal_that_ends_a_parked_cell_ends_it() {
    for how in WAITS {
        let mut host = Host::new();
        let id = parked_in(&mut host, how);
        let held = take_all();
        signal_and_run(&mut host, id, 15);
        let finished = host.finished(id).is_some();
        give_back(held);
        assert!(finished, "{how:?} ended");
        assert_eq!(ended(&host, id).0, Ending::Signal(15), "{how:?}");
    }
}

/// Spec `snapshots`, "Its wait ends short of memory": a parked cell with a
/// socket that changed, and one whose deadline passes, stay parked while
/// memory cannot hold their tables, and run on by themselves once it can.
fn a_parked_cell_whose_wait_ends_waits_for_its_memory() {
    let mut host = Host::new();
    let input = parked_in(&mut host, b"input");
    let nap = spawn(&mut host, "sleeper", &[b"50"]);
    park_when_waiting(&mut host, nap);
    let held = take_all();
    host.socket_changed(input);
    host.run_until(crate::cell::now_ns() + 200_000_000, |_| false);
    let parked = (host.is_parked(input), host.is_parked(nap));
    give_back(held);
    assert_eq!(parked, (true, true));
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        !h.is_parked(input) && h.finished(nap).is_some()
    });
    assert!(!host.is_parked(input), "it looked at its socket again");
    serves(&mut host, input, b"input", 0);
    assert_eq!(ended(&host, nap), (Ending::Exit(0), "slept ok\n".into()));
}

/// `n` copies of a cell, parked in an hour's sleep.
fn parked_sleepers(host: &mut Host, n: usize) -> Vec<u32> {
    let template = spawn(host, "sleeper", &[b"3600000", b"yield"]);
    assert!(host.freeze(template));
    let copy = |host: &mut Host| {
        let id = host.spawn_from_template(template, true, false);
        let id = id.expect("a copy");
        park_when_waiting(host, id);
        id
    };
    (0..n).map(|_| copy(host)).collect()
}

/// Spec `snapshots`, "Many cells short of memory": hundreds of parked cells
/// whose sleeps end with memory full try for their tables in turn, at
/// times 100 us apart, and all run on once there is memory. "One line
/// for many tries": the console is told how many wait, and no more while
/// that stays the same.
fn parked_cells_take_turns_for_their_memory() {
    const CELLS: usize = 400;
    let mut host = Host::new();
    let ids = parked_sleepers(&mut host, CELLS);
    let held = take_all();
    assert!(ids.iter().all(|&id| host.wake(id)));
    let all_told = |_: &mut Host| Host::waits_told().1 == CELLS as u32;
    host.run_until(crate::cell::now_ns() + 3_000_000_000, all_told);
    let told = Host::waits_told();
    // Each has tried once.
    host.run_until(crate::cell::now_ns() + 100_000_000, |_| false);
    let (before, start) = (Host::tables_refused(), crate::cell::now_ns());
    let looks = Host::looks_in_vain();
    host.run_until(start + 1_500_000_000, |_| false);
    let tries = Host::tables_refused() - before;
    let took = crate::cell::now_ns() - start;
    let still = Host::waits_told();
    let looks = Host::looks_in_vain() - looks;
    let parked = ids.iter().filter(|&&id| host.is_parked(id)).count();
    give_back(held);
    assert_eq!(parked, CELLS, "all wait on, parked");
    // One may run late: each cell had at most one given it before the start.
    let most = took / 100_000 + 1 + CELLS as u64;
    assert!(tries <= most, "{tries} tries in {took} ns");
    assert!(tries >= CELLS as u64, "{tries} tries: one for each cell");
    assert_eq!(
        (told.1, still),
        (CELLS as u32, told),
        "told once, all of them"
    );
    assert!(looks <= 1, "{looks} looks with nothing let go");
    let all_ended = |h: &mut Host| ids.iter().all(|&id| h.finished(id).is_some());
    host.run_until(crate::cell::now_ns() + 10_000_000_000, all_ended);
    for &id in &ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "ready\nwoken\n".into()));
    }
}

/// Spec `snapshots`, "Only a drop frees it": a parked cell waits with memory
/// full, and all that comes free is the program of a cell that ends, kept
/// loaded for the next one: the waiting cell has its tables from it.
fn what_only_a_drop_frees_reaches_a_waiting_cell() {
    let mut host = Host::new();
    let id = parked_sleepers(&mut host, 1)[0];
    // A large program, waiting for its input.
    let mut files = rhizo_fs::Fs::new();
    files.host_input().expect("standard input");
    let wasm = crate::cell::test_image("wasm");
    let other = host.spawn_with_files(wasm, &[b"wasm"], files, true, false);
    let other = other.expect("spawn wasm");
    park_when_waiting(&mut host, other);
    let held = take_all();
    assert!(host.wake(id));
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
    let waits = host.is_parked(id);
    let killed = host.kill(other);
    // What it held itself does not go to the waiting cell.
    let held = take_more(held);
    let kept = crate::cell::kept_images().len();
    let ran = |h: &mut Host| h.finished(id).is_some();
    host.run_until(crate::cell::now_ns() + 3_000_000_000, ran);
    let ran = ran(&mut host);
    let left = crate::cell::kept_images().len();
    give_back(held);
    assert_eq!((waits, killed, ran), (true, true, true));
    assert!(left < kept, "{left} of {kept} programs are still loaded");
}

/// A file of `n` pages, none alike, to publish.
fn file_of(n: u64) -> rhizo_fs::Fs {
    let mut data: Vec<u8> = (0..n * 512).flat_map(u64::to_le_bytes).collect();
    data[..4].copy_from_slice(b"\x7fELF");
    let mut files = rhizo_fs::Fs::new();
    files.put_file(b"/pages", &data).expect("file");
    files
}

/// Spec `snapshots`, "Others load programs meanwhile": with memory full and
/// something loaded before each try of two cells that wait, what is kept is
/// looked through in vain once a second. A cell with a limit runs on beside
/// them. Once what is kept makes up for what each lacks, one is served and the
/// other at its next try, not a second later.
fn cells_that_wait_look_in_vain_once_a_second() {
    const SECOND: u64 = 1_000_000_000;
    let mut host = Host::new();
    host.park_under_pressure(false);
    let limited = spawn(&mut host, "asks", &[b"given:1"]);
    host.run(|h| h.output(limited) == Some(b"ready\n"));
    let quota = rhizo_cell::quota::Quota {
        memory: 4 << 20,
        ..rhizo_cell::quota::Quota::NONE
    };
    assert!(host.set_quota(limited, quota));
    park_when_waiting(&mut host, limited);
    let waiting = [(); 2].map(|()| spawn(&mut host, "asks", &[b"wake"]));
    let mut tables = 0;
    for id in waiting {
        let (live, parked) = park_when_waiting(&mut host, id);
        tables = (parked - live) / FRAME_SIZE;
    }
    crate::cell::drop_images();
    let mut few = file_of(1);
    let mut enough = file_of(2 * tables);
    let mut pages = crate::cell::publish_files(&mut few);
    let mut held = take_more(u64::MAX);
    assert!(waiting.iter().all(|&id| host.wake(id)));
    host.run_until(crate::cell::now_ns() + SECOND / 10, |_| false);
    let (looks, start) = (Host::looks_in_vain(), crate::cell::now_ns());
    let loaded = |_: &mut Host| {
        Host::something_loaded();
        false
    };
    host.run_until(start + 3 * SECOND / 2, loaded);
    let looks = Host::looks_in_vain() - looks;
    let took = crate::cell::now_ns() - start;
    let wait = waiting.map(|id| host.is_parked(id));
    // The second runs since the last look: one with a limit does not wait.
    assert!(host.wake(limited));
    let served = |h: &mut Host| h.output(limited) == Some(b"ready\ndone\n");
    host.run_until(crate::cell::now_ns() + 5 * SECOND, |h| {
        loaded(h) || served(h)
    });
    let served = served(&mut host);
    let still = waiting.map(|id| host.is_parked(id));
    let kept = crate::cell::kept_pages();

    // Two for the kernel's heap, which lists them.
    for _ in 0..2 * tables + 2 {
        let next = DirectMap.read_u64(held);
        memory::with_frames(|f| f.free_contiguous(held, 1));
        held = next;
    }
    pages.extend(crate::cell::publish_files(&mut enough));
    held = take_more(held);
    let more = crate::cell::kept_pages();
    // Seen by what is kept: a host that looks at a cell gives it its tables.
    let served_with = |left| move |_: &mut Host| crate::cell::kept_pages() as u64 <= left;
    let until = crate::cell::now_ns() + 5 * SECOND;
    host.run_until(until, served_with(1 + tables));
    let refused = Host::tables_refused();
    host.run_until(until, served_with(1));
    let refused = Host::tables_refused() - refused;
    host.run_until(crate::cell::now_ns() + SECOND / 10, |_| false);
    let ran = waiting.map(|id| host.output(id) == Some(b"ready\nmore\n"));
    give_back(held);
    crate::cell::withdraw_pages(&pages);
    for id in waiting.into_iter().chain([limited]) {
        assert!(host.kill(id));
    }
    assert_eq!((wait, still), ([true; 2], [true; 2]), "they wait on");
    assert!(looks >= 1, "looked for at all");
    assert!(looks <= took / SECOND + 1, "{looks} looks in {took} ns");
    assert!(served, "one with a limit runs on");
    assert_eq!((kept, more as u64), (1, 1 + 2 * tables));
    assert_eq!(ran, [true; 2], "both run on");
    assert!(refused <= 2, "refused {refused} times after the first drop");
}

/// Spec `snapshots`, "At its own limit": a parked cell whose memory limit is
/// what it holds takes its tables from what the limit set aside, with memory
/// full, and runs its handler.
fn a_parked_cell_at_its_limit_has_its_tables_back() {
    let mut host = Host::new();
    let id = parked_in(&mut host, b"nap");
    limit_to_what_it_holds(&mut host, id);
    let held = take_all();
    signal_and_run(&mut host, id, 10);
    let done = host.finished(id).is_some();
    give_back(held);
    assert!(done, "it ran with memory full");
    let out = "ready\nnap -1 errno 4 handled 1\n";
    assert_eq!(ended(&host, id), (Ending::Exit(0), out.into()));
}

/// Gives live cell `id` a memory limit of what it counts, and parks it.
fn limit_to_what_it_holds(host: &mut Host, id: u32) {
    let limit = |frames: u64| rhizo_cell::quota::Quota {
        memory: frames * FRAME_SIZE,
        ..rhizo_cell::quota::Quota::NONE
    };
    // The first limit counts what it holds alone.
    assert!(host.set_quota(id, limit(4096)));
    let holds = host.counted_frames(id).expect("live");
    assert!(host.set_quota(id, limit(holds)));
    assert!(host.is_parked(id), "still parked");
}

/// Spec `snapshots`, "Nothing but the host frees memory": with memory full
/// and every cell without a limit parked and refused, a cell with a limit
/// is woken and serves; the host sees what the refused ones use and kills
/// one, and with the memory of that one the others go on by themselves.
fn a_standstill_ends_with_what_the_host_frees() {
    use crate::tests::handles::handles_in;
    let mut host = Host::new();
    let limited = handles_in(&mut host, &[b"full", b"self", b"0"]);
    let quota = rhizo_cell::quota::Quota {
        memory: 16 << 20,
        ..rhizo_cell::quota::Quota::NONE
    };
    assert!(host.set_quota(limited, quota));
    host.run(|h| h.output(limited) == Some(b"made 0\n"));
    park_when_waiting(&mut host, limited);
    // Its memory is what the others will need.
    let large = spawn(&mut host, "ballast", &[b"all", b"1", b"hold"]);
    park_when_waiting(&mut host, large);
    let ids = parked_sleepers(&mut host, 8);
    let held = take_all();
    assert!(host.wake(large) && ids.iter().all(|&id| host.wake(id)));
    host.run_until(crate::cell::now_ns() + 100_000_000, |_| false);
    let refused = |h: &mut Host| ids.iter().chain([&large]).all(|&id| h.is_parked(id));
    let stand = refused(&mut host);
    // It serves, and stays: nothing it holds goes to the others.
    let sent = host.input(limited, Some(&[b'x'; 40 << 10]));
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        h.output(limited) == Some(b"made 0\nfull 0\n")
    });
    let served = host.output(limited) == Some(b"made 0\nfull 0\n");
    let seen = host.charged_frames(large).is_some_and(|f| f >= 256);
    let stand = stand && refused(&mut host);
    let killed = host.kill(large);
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        ids.iter().all(|&id| h.finished(id).is_some())
    });
    let ends: Vec<_> = ids.iter().map(|&id| ended(&host, id)).collect();
    give_back(held);
    assert_eq!((sent, served), (Some(Ok(())), true));
    assert_eq!((stand, seen, killed), (true, true, true));
    for end in ends {
        assert_eq!(end, (Ending::Exit(0), "ready\nwoken\n".into()));
    }
    assert!(host.kill(limited));
}

/// Spec `snapshots`, "Woken short of memory": `SIGKILL` sent to a parked
/// cell whose tables do not fit ends it there, without them.
fn sigkill_ends_a_parked_cell_short_of_memory() {
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"3600000"]);
    park_when_waiting(&mut host, id);
    let held = take_all();
    assert!(Host::file_signal(id, 9), "filed");
    host.post_notices();
    let finished = host.finished(id).is_some();
    give_back(held);
    assert!(finished, "ended with memory full");
    assert_eq!(ended(&host, id).0, Ending::Signal(9));
}

/// Spec `snapshots`, "Woken short of memory", the bound: notices kept for
/// a parked cell whose tables do not fit stay within the senders' own
/// bound per target, the one past it dropped and counted, and the cell
/// takes the first once memory is back.
fn notices_kept_for_a_parked_cell_stay_bounded() {
    use rhizo_cell::signals::{DIRECTED_MAX, SIGRTMIN};
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"3600000"]);
    park_when_waiting(&mut host, id);
    let held = take_all();
    let before = Host::kept_dropped();
    // Filed in two goes: the senders' table has the same bound.
    let filed = (0..DIRECTED_MAX).all(|_| Host::file_signal(id, SIGRTMIN));
    host.post_notices();
    let kept = (host.is_parked(id), Host::kept_dropped() - before);
    let past = Host::file_signal(id, SIGRTMIN);
    host.post_notices();
    let dropped = Host::kept_dropped() - before;
    give_back(held);
    assert!(filed && past, "filed");
    assert_eq!(kept, (true, 0), "kept, the cell parked");
    assert_eq!(dropped, 1, "the one past the bound");
    host.run_until(crate::cell::now_ns() + 2_000_000_000, |h| {
        h.finished(id).is_some()
    });
    assert_eq!(ended(&host, id).0, Ending::Signal(SIGRTMIN.into()));
}

/// Parking frees a cell's tables only once this CPU has left them: a cell
/// that just ran here is parked, then every frame cells may take, its
/// tables' frames among them, is taken and zeroed, which also walks the
/// kernel's mappings of all of them. On tables still loaded, a kernel
/// translation missed from then on would read the zeroed root and fault.
/// The cell then wakes and ends as a live one. Without KPTI, as most CPUs
/// run: with it, the kernel runs on its own tables on x86_64.
fn parking_leaves_the_tables_it_frees() {
    arch::user::set_kpti(false);
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"50"]);
    park_when_waiting(&mut host, id);
    let mut held = u64::MAX;
    while memory::cell_may_hold(FRAME_SIZE, 0) {
        let frame = memory::alloc_for_cell(1).expect("a frame");
        DirectMap.zero_frame(frame);
        DirectMap.write_u64(frame, held);
        held = frame;
    }
    while held != u64::MAX {
        let next = DirectMap.read_u64(held);
        memory::with_frames(|f| f.free_contiguous(held, 1));
        held = next;
    }
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), (Ending::Exit(0), "slept ok\n".into()));
    drop(host);
    arch::user::set_kpti(true);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `snapshots`, "Parked cells wake as live ones", socket: a server
/// parked while it waits on its inbox wakes when another cell connects to
/// it, and serves it as it would unparked.
fn a_parked_cell_wakes_on_its_socket() {
    use super::handles::handles;
    use rhizo_cap::{Actor, Rights};
    let mut host = Host::new();
    let server = handles(&mut host, crate::cell::no_files(), &[b"serve"]);
    park_when_waiting(&mut host, server);
    let client = handles(&mut host, crate::cell::no_files(), &[b"client", b"server"]);
    host.grant(Actor::Host, client, server, Rights::MESSAGE, b"server")
        .expect("message right");
    host.grant(Actor::Host, server, client, Rights::OBSERVE, b"client")
        .expect("the server's handle on its client");
    assert!(host.is_parked(server), "grants leave it parked");
    host.run(|_| false);
    assert_eq!(
        super::handles::output(&host, server),
        "peer client\ngot ping\nclosed\n"
    );
    assert_eq!(super::handles::output(&host, client), "reply pong\n");
}

/// Spec `snapshots`, "Suspend of a parked cell": a cell whose server
/// thread waits in `accept` while its other thread sleeps, parked, then
/// suspended and resumed, runs on as one suspended live does.
fn a_parked_cell_suspends_and_resumes() {
    let mut host = Host::new();
    let pair = spawn(&mut host, "loopback", &[b"pair", b"7304", b"1", b"wait"]);
    park_when_waiting(&mut host, pair);
    let snapshot = host.suspend(pair).expect("live");
    let pair = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resume");
    park_when_waiting(&mut host, pair);
    assert!(host.wake(pair));
    host.run(|_| false);
    assert_eq!(ended(&host, pair), (Ending::Exit(0), "paired\n".into()));
}

/// Parked cells that end, killed or as their host goes, return every frame
/// their list held, and parking frees the tables of a template's idle
/// copy: it holds less parked than live.
fn parked_cells_give_their_memory_back() {
    let before = memory_balance();
    {
        let mut host = Host::new();
        let template = spawn(&mut host, "idle", &[]);
        while host.output(template) != Some(b"idle\n") {
            host.step();
        }
        assert!(host.freeze(template));
        let ids: Vec<u32> = (0..4)
            .map(|_| {
                host.spawn_from_template(template, false, false)
                    .expect("fork")
            })
            .collect();
        for &id in &ids {
            let (live, parked) = park_when_waiting(&mut host, id);
            assert!(parked > live, "parking frees its tables");
        }
        assert!(host.kill(ids[0]), "a parked cell killed");
        // The others end with the host, still parked.
    }
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// Runs `ballast` writing and reading back `mib` MiB until it ends, and
/// checks what it read.
fn ballast_runs(mib: &[u8]) {
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"all", mib]);
    host.run(|_| false);
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), "filled\nchecked\n".into())
    );
}

/// The blocks of 8 MiB a cell wrote are reported once it ended, and only
/// once; reporting keeps every frame (spec `physical-memory`, free blocks
/// reported to the host).
fn freed_blocks_are_reported_once() {
    assert!(
        crate::balloon::present(),
        "xtask gives every VM a balloon device with page reporting"
    );
    // No report of the kernel's own takes the blocks first.
    crate::balloon::paused(|| {
        crate::balloon::report(); // what earlier tests freed
        let before = memory_balance();
        ballast_runs(b"8");
        let first = crate::balloon::report();
        assert!(first >= 4, "{first} blocks reported, its 4 at least");
        assert_eq!(crate::balloon::report(), 0, "each reported once");
        assert_eq!(memory_balance(), before, "reported blocks are free again");
    });
}

/// Frames of reported blocks are handed out again: a cell writes and
/// reads back 8 MiB in them, and they are reportable again once it ends.
fn a_reported_block_is_allocated_again() {
    // No report of the kernel's own takes the blocks first.
    crate::balloon::paused(|| {
        ballast_runs(b"8");
        assert!(crate::balloon::report() >= 4);
        // The lowest free frames go first: the blocks just reported.
        ballast_runs(b"8");
        let again = crate::balloon::report();
        assert!(again >= 4, "{again} blocks reportable again");
    });
}

/// Spec `physical-memory`, free blocks reported to the host: the 8 MiB a
/// cell wrote, below what starts a report as frames are freed, are
/// reported with no explicit call once the VM goes quiet but for a cell
/// that frees a page every 200 ms, within a few seconds (task 2.7 of
/// `park-idle-cells`).
fn blocks_freed_before_quiet_are_reported() {
    crate::balloon::report(); // what earlier tests freed
    ballast_runs(b"8");
    let before = crate::balloon::reported();
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"beat"]);
    let start = crate::cell::now_ns();
    host.run_until(start + 10_000_000_000, |_| {
        crate::balloon::reported() >= before + 4
    });
    let (reported, took) = (
        crate::balloon::reported() - before,
        crate::cell::now_ns() - start,
    );
    assert!(
        reported >= 4,
        "{reported} blocks reported in {took} ns, its 4 at least"
    );
    assert!(host.kill(id));
}

/// Calls `ask` while another CPU holds free blocks out as a report does,
/// with too few frames left for anything until its first round is back:
/// what is set aside for reserved domains has grown past what is free (a
/// child with a memory limit made then). That CPU does `hold` before each
/// round comes back, if given, else holds it 50 ms. Returns the frames
/// still out after `ask`. Not with one CPU: nobody else sees its report.
fn short_under_report(hold: Option<fn()>, ask: impl FnOnce()) -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    // Rounds of a report: at 50 ms each, the last ends long after the first.
    const ROUNDS: usize = 4;
    // Frames short until the first round is back.
    const SHORT: u64 = 64;
    static HELD: AtomicU64 = AtomicU64::new(0);
    fn report(hold: u64) -> u64 {
        // SAFETY: `post` below passes a `*const Option<fn()>` to this
        // frame's `hold`, which outlives the `join` after it.
        let hold = unsafe { *(hold as *const Option<fn()>) };
        let hold = hold.unwrap_or(crate::balloon::hold_a_while);
        crate::balloon::hold_as_reported(ROUNDS, hold, |n| HELD.store(n, Ordering::Release));
        0
    }
    // No report of the kernel's own takes the blocks before the hold.
    let held = crate::balloon::paused(|| {
        // What one report of 64 MiB of blocks takes, rounds of 32 at most:
        // the longest a waiter can wait while the device answers.
        crate::balloon::report();
        ballast_runs(b"64");
        let start = crate::cell::now_ns();
        let blocks = crate::balloon::report();
        let us = (crate::cell::now_ns() - start) / 1000;
        let line = alloc::format!("{blocks} blocks reported in {us} us\n");
        arch::console::BootConsole.write_bytes(line.as_bytes());
        ballast_runs(b"64"); // free blocks to hold
        HELD.store(u64::MAX, Ordering::Relaxed);
        crate::smp::post(1, report, &raw const hold as u64);
        while HELD.load(Ordering::Acquire) == u64::MAX {
            core::hint::spin_loop();
        }
        HELD.load(Ordering::Relaxed)
    });
    // Everything free set aside, and a little more: short of frames until
    // a round is back, even for what is set aside.
    let free = memory::with_frames(|f| f.free_frames() as u64).unwrap_or(0);
    let grown = free.saturating_sub(memory::RESERVE.frames()) + SHORT;
    memory::RESERVE.hold(grown);
    ask();
    let still_out = memory::OUT.load(Ordering::Acquire);
    crate::smp::join(1);
    memory::RESERVE.release(grown);
    // A round covers the kernel's own reserve (8 MiB at most), what is
    // short and the frames taken.
    assert!(
        held / ROUNDS as u64 > (8 << 20) / 4096 + SHORT + 4,
        "{held} frames out"
    );
    still_out
}

/// Spec `physical-memory`, "Frames under report count as coming back":
/// blocks out with the device are memory coming back, not memory gone.
/// With another CPU holding blocks out as a report does, and what is set
/// aside for reserved domains grown meanwhile past what is free (a child
/// with a memory limit made then), an allocation for a cell, one of what
/// a limit set aside, one for the page cache and a check of room all wait
/// for the report and succeed. With one CPU nobody else sees a report.
fn allocations_wait_for_a_report() {
    use crate::cell::KernelFrames;
    use core::sync::atomic::AtomicU64;
    use rhizo_mm::cow::Frames;
    use rhizo_mm::paging::PageSize;
    if crate::smp::count() == 1 {
        return;
    }
    let (mut room, mut frame, mut aside, mut kept) = (false, None, None, None);
    let still_out = short_under_report(None, || {
        // As cells and the host ask: the wait is their last try.
        room = crate::cell::cells_may_take(0);
        frame = KernelFrames.alloc();
        aside = KernelFrames.alloc_set_aside(PageSize::Small, &AtomicU64::new(1));
        kept = memory::after_report(memory::alloc_kept);
    });
    for f in [frame, aside].into_iter().flatten() {
        KernelFrames.free(f, PageSize::Small);
    }
    if let Some(f) = kept {
        memory::with_frames(|a| a.free(f));
    }
    assert!(room, "room once a round is back");
    assert!(frame.is_some(), "a cell's frame once a round is back");
    assert!(aside.is_some(), "a frame set aside once a round is back");
    assert!(kept.is_some(), "a page cache frame once a round is back");
    assert!(still_out > 0, "served before the report's last round");
}

/// Spec `isolation`, "A cell prints while blocks are under report": what a
/// cell prints then is captured, once the first round is back.
fn captured_output_waits_for_a_report() {
    if crate::smp::count() == 1 {
        return;
    }
    let mut captured = alloc::vec::Vec::new();
    let still_out = short_under_report(None, || captured = crate::cell::captured(b"one line\n"));
    assert_eq!(captured, b"one line\n");
    assert!(still_out > 0, "captured before the report's last round");
}

/// A parked cell the host operates on while memory is short under a report
/// has its tables once a round is back, though the CPU reporting looks for
/// cells before it gives the round back, as one that ends a slice does. What
/// that look wakes is not lost: a cell whose deadline passed and one whose
/// socket changed, each parked, wake as cells do that nobody operates on
/// (spec `snapshots`, "Parked cells wake as live ones").
fn a_parked_cell_operated_on_waits_for_a_report() {
    use super::handles::{handles, output};
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use rhizo_cap::{Actor, Rights};
    /// The cell to wake before the first round comes back; `DONE` after.
    static WOKEN: AtomicU32 = AtomicU32::new(0);
    const DONE: u32 = u32::MAX;
    fn look() {
        match WOKEN.swap(DONE, Relaxed) {
            DONE => crate::balloon::hold_a_while(),
            id => crate::cell::look_from_here(id),
        }
    }
    if crate::smp::count() == 1 {
        return;
    }
    // A deadline: passed, no CPU has looked until the operation waits.
    let mut host = Host::new();
    let id = spawn(&mut host, "sleeper", &[b"50"]);
    park_when_waiting(&mut host, id);
    let slept = crate::cell::now_ns() + 50_000_000;
    WOKEN.store(0, Relaxed); // no cell
    let mut saved = None;
    short_under_report(Some(look), || {
        while crate::cell::now_ns() < slept {}
        saved = host.beside_others(|h| h.suspend(id));
    });
    let saved = saved.expect("suspended once a round is back");
    let id = host
        .resume(saved, Resume::Eager, true, true)
        .expect("resume");
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "slept ok\n".into()));

    // A socket: a server waiting on its inbox is woken meanwhile.
    let mut host = Host::new();
    let server = handles(&mut host, crate::cell::no_files(), &[b"serve"]);
    park_when_waiting(&mut host, server);
    WOKEN.store(server, Relaxed);
    let mut found = None;
    short_under_report(Some(look), || {
        found = host.beside_others(|h| h.input(server, None));
    });
    assert!(found.is_some(), "found once a round is back");
    let client = handles(&mut host, crate::cell::no_files(), &[b"client", b"server"]);
    host.grant(Actor::Host, client, server, Rights::MESSAGE, b"server")
        .expect("message right");
    host.grant(Actor::Host, server, client, Rights::OBSERVE, b"client")
        .expect("the server's handle on its client");
    host.run(|_| false);
    assert_eq!(output(&host, server), "peer client\ngot ping\nclosed\n");
    assert_eq!(output(&host, client), "reply pong\n");
}

/// A host operation refused on a parked cell, for want of memory for its
/// tables, leaves it as it was: parked and waiting on its socket, not made
/// to run, which would end it. Once memory is back it serves.
fn a_refused_operation_leaves_a_parked_cell_waiting() {
    use super::handles::{handles, output};
    use rhizo_cap::{Actor, Rights};
    let mut host = Host::new();
    let server = handles(&mut host, crate::cell::no_files(), &[b"serve"]);
    park_when_waiting(&mut host, server);
    let held = take_all();
    let refused = host.suspend(server).is_none();
    let state = (host.is_parked(server), host.waits(server));
    give_back(held);
    assert!(refused, "its tables do not fit");
    assert_eq!(state, (true, true), "parked and waiting");
    let client = handles(&mut host, crate::cell::no_files(), &[b"client", b"server"]);
    host.grant(Actor::Host, client, server, Rights::MESSAGE, b"server")
        .expect("message right");
    host.grant(Actor::Host, server, client, Rights::OBSERVE, b"client")
        .expect("the server's handle on its client");
    host.run(|_| false);
    assert_eq!(output(&host, server), "peer client\ngot ping\nclosed\n");
    assert_eq!(output(&host, client), "reply pong\n");
}

/// Rounds that end one after the other without giving a waiter room do not
/// lengthen its wait, bounded as that for one round: here one ends at each
/// of its tries.
fn a_wait_ends_while_reports_go_on() {
    use core::sync::atomic::Ordering::Relaxed;
    let start = crate::cell::now_ns();
    let took = || crate::cell::now_ns() - start;
    let gave_up = crate::balloon::paused(|| {
        memory::OUT.fetch_add(1, Relaxed); // one frame that never comes back
        let got = memory::after_report(|| {
            memory::ROUNDS.fetch_add(1, Relaxed);
            (took() > 10_000_000_000).then_some(()) // for the test to end
        });
        memory::OUT.fetch_sub(1, Relaxed);
        got.is_none()
    });
    assert!(gave_up, "still waiting after {} ns", took());
    assert!(took() >= crate::balloon::WAIT_NS, "after {} ns", took());
}

/// With `short` frames left for a capture past its first 4 KiB, and those
/// promised to another by CPU `by`, runs `ask`.
fn promised(ask: impl FnOnce(u64)) {
    const LEFT: u64 = 64;
    // Half the kernel's reserve stays free for such a capture.
    let free = memory::with_frames(|f| f.free_frames() as u64).unwrap_or(0);
    let mut hold = free.saturating_sub(memory::RESERVE.frames());
    memory::RESERVE.hold(hold);
    while !memory::spare(LEFT << 12, 2) {
        memory::RESERVE.release(1);
        hold -= 1;
    }
    ask(LEFT << 12);
    memory::RESERVE.release(hold);
}

/// Change `wait-for-promised-room`: what a cell prints while another CPU has
/// the promise of the memory, and has not taken it yet, is captured when
/// that CPU has: it gives back once it sees the print wait, long before the
/// limit, here minutes.
fn captured_output_waits_for_a_promise() {
    use crate::cell::{PROMISES, captured};
    use core::sync::atomic::Ordering::Relaxed;
    fn give_back(bytes: u64) -> u64 {
        let waits = PROMISES[1].load(Relaxed);
        HOLDS.store(true, Relaxed);
        while PROMISES[1].load(Relaxed) == waits {
            core::hint::spin_loop();
        }
        memory::spared(bytes);
        0
    }
    static HOLDS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if crate::smp::count() == 1 {
        return;
    }
    HOLDS.store(false, Relaxed);
    let usual = PROMISES[0].swap(600_000_000_000, Relaxed);
    let (start, mut out) = (crate::cell::now_ns(), Vec::new());
    promised(|bytes| {
        crate::smp::post(1, give_back, bytes);
        while !HOLDS.load(Relaxed) {
            core::hint::spin_loop();
        }
        out = captured(&[b'x'; 32 << 10]);
        crate::smp::join(1);
    });
    PROMISES[0].store(usual, Relaxed);
    assert_eq!(out.len(), 32 << 10);
    assert!(crate::cell::now_ns() - start < 300_000_000_000, "the limit");
}

/// The same when nobody gives back: refused at the limit, after one wait,
/// however many pieces it prints.
fn a_promise_nobody_takes_is_waited_for_once() {
    use crate::cell::{PROMISES, captured};
    use core::sync::atomic::Ordering::Relaxed;
    promised(|bytes| {
        let (waits, start) = (PROMISES[1].load(Relaxed), crate::cell::now_ns());
        let out = captured(&[b'x'; 32 << 10]);
        let took = crate::cell::now_ns() - start;
        memory::spared(bytes);
        assert!(out.is_empty(), "{} bytes of a promised room", out.len());
        assert_eq!(PROMISES[1].load(Relaxed) - waits, 1);
        assert!(took >= PROMISES[0].load(Relaxed), "gave up after {took} ns");
        assert!(took < 10_000_000_000, "waited {took} ns");
    });
}

/// Room a call asked for and did not print to goes back.
fn room_not_printed_to_goes_back() {
    let (made, left, _) = crate::cell::print_said(0, 1 << 20, b"ten bytes\n", |end| end());
    assert!(made >= 1 << 20, "{made}");
    assert!(left <= 4 << 10, "{left} of {made} kept");
    // And nobody asks for more than is kept of one cell.
    let (made, ..) = crate::cell::print_said(0, u64::MAX, b"x", |end| end());
    assert_eq!(made, 1 << 20);
}

/// Unless the kernel has no memory to spare for the copy: the room stays as
/// it is then.
fn room_goes_back_only_with_memory_to_spare() {
    let (made, left, printed) = crate::cell::print_said(0, 1 << 20, &[b'x'; 8 << 10], |end| {
        promised(|bytes| {
            end();
            memory::spared(bytes);
        });
    });
    assert!(made >= 1 << 20, "{made}");
    assert_eq!((left, printed), (made, 8 << 10));
}

/// Once a call has said its size, nothing it prints waits.
fn a_call_waits_only_as_it_says_its_size() {
    use crate::cell::PROMISES;
    use core::sync::atomic::Ordering::Relaxed;
    let mut waits = 0;
    let (.., printed) = crate::cell::print_said(100, 10, &[b'x'; 32 << 10], |end| {
        promised(|bytes| {
            waits = PROMISES[1].load(Relaxed);
            end();
            waits = PROMISES[1].load(Relaxed) - waits;
            memory::spared(bytes);
        });
    });
    assert_eq!((waits, printed), (0, 0));
}

/// The wait is bounded while promises come and go, too.
fn a_wait_ends_while_promises_come_and_go() {
    use crate::cell::{PROMISES, captured};
    use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static STOP: AtomicBool = AtomicBool::new(false);
    fn come_and_go(_: u64) -> u64 {
        while !STOP.load(Relaxed) {
            // One page, of the 64 promised: never room for a print.
            memory::spared(4 << 10);
            while !memory::spare(4 << 10, 2) {}
        }
        0
    }
    if crate::smp::count() == 1 {
        return;
    }
    STOP.store(false, Relaxed);
    promised(|bytes| {
        crate::smp::post(1, come_and_go, 0);
        let start = crate::cell::now_ns();
        let out = captured(&[b'x'; 32 << 10]);
        let took = crate::cell::now_ns() - start;
        STOP.store(true, Relaxed);
        crate::smp::join(1);
        memory::spared(bytes);
        assert!(out.is_empty(), "{} bytes of a promised room", out.len());
        assert!(took >= PROMISES[0].load(Relaxed), "gave up after {took} ns");
        assert!(took < 10_000_000_000, "waited {took} ns");
    });
}

/// Spec `snapshots`, "Parking under memory pressure": with memory held down
/// to 12 MiB above what cells may not take, copies of a sleeping cell
/// forked until the kernel refuses memory to one. Parked under pressure,
/// at least three times as many fit as with parking off, and every one
/// still wakes on its deadline, given memory back, and ends as a live one.
/// Their sleep is twenty times what filling memory without parking took,
/// so that none wakes while memory is still full, on a loaded host too.
fn pressure_parks_waiting_cells_before_refusing() {
    const ROOM: u64 = 12 << 20;
    let before = memory_balance();
    // The frames held are listed in themselves: the heap stays as it is.
    let mut held = u64::MAX;
    while memory::cell_may_hold(ROOM, 0) {
        let frame = memory::alloc_for_cell(1).expect("a frame");
        DirectMap.write_u64(frame, held);
        held = frame;
    }
    let fill = |park: bool, ms: u64| {
        let mut host = Host::new();
        host.park_under_pressure(park);
        // Frozen before it runs: each copy sleeps from its own start.
        let ms = alloc::format!("{ms}");
        let template = spawn(&mut host, "sleeper", &[ms.as_bytes()]);
        assert!(host.freeze(template));
        let mut ids = Vec::new();
        // Until a copy is refused: at its creation, or a page it writes.
        while let Some(id) = host.spawn_from_template(template, true, false) {
            // Into its sleep, even if preempted on the way (a loaded host).
            while !host.waits(id) && host.finished(id).is_none() {
                host.step();
            }
            match host.finished(id) {
                None => ids.push(id),
                Some(f) => {
                    assert_eq!(f.ending, Ending::Fault, "refused, not woken early");
                    break;
                }
            }
        }
        (host, ids)
    };
    let start = crate::cell::now_ns();
    let without = fill(false, 3_600_000).1.len();
    let sleep_ms = (20 * (crate::cell::now_ns() - start) / 1_000_000).max(1_000);
    let (mut host, ids) = fill(true, sleep_ms);
    // Filed last, the last copy is due `sleep_ms` from now at the latest.
    let due = crate::cell::now_ns() + sleep_ms * 1_000_000;
    let parked = ids.iter().filter(|&&id| host.is_parked(id)).count();
    let say = |line: alloc::string::String| arch::console::BootConsole.write_bytes(line.as_bytes());
    say(alloc::format!(
        "{} cells with parking ({parked} parked), {without} without\n",
        ids.len()
    ));
    assert!(
        ids.len() >= 3 * without,
        "{} cells with parking ({parked} parked), {without} without",
        ids.len()
    );
    // Memory back before their deadline: woken, each writes a page.
    while held != u64::MAX {
        let next = DirectMap.read_u64(held);
        memory::with_frames(|f| f.free_contiguous(held, 1));
        held = next;
    }
    // The sleep grows with how slow the machine is, and xtask kills a VM
    // silent for 30 s: a line every 5 s until the last copy is due, and
    // none after, so a copy that never wakes still trips that limit.
    let all_ended = |h: &mut Host| ids.iter().all(|&id| h.finished(id).is_some());
    loop {
        let now = crate::cell::now_ns();
        if now >= due || all_ended(&mut host) {
            break;
        }
        host.run_until((now + 5_000_000_000).min(due), all_ended);
        let waiting = ids
            .iter()
            .filter(|&&id| host.finished(id).is_none())
            .count();
        say(alloc::format!("{waiting} sleeping\n"));
    }
    host.run(all_ended);
    for &id in &ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "slept ok\n".into()));
    }
    drop((host, ids));
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Memory a cell filled with a file comes back whole once it ends: later
/// cells get as many 2 MiB pages as before, whether the kernel heap grew
/// past what the end of a cell trims (no limit; twice, as the most live
/// allocations of an earlier test may make the first end trim) or stayed
/// below it.
fn memory_a_cell_filled_comes_back_whole() {
    use crate::cell::KernelFrames;
    use rhizo_cell::quota::Quota;
    use rhizo_mm::cow::Frames;
    use rhizo_mm::paging::PageSize;
    let whole = || {
        let mut pages = Vec::with_capacity(512);
        pages.extend(core::iter::from_fn(|| KernelFrames.alloc_large()));
        for &page in &pages {
            KernelFrames.free(page, PageSize::Large);
        }
        pages.len()
    };
    for limited in [false, false, true] {
        let before = whole();
        let mut host = Host::new();
        let hog = spawn(&mut host, "hog", &[b"write"]);
        if limited {
            let quota = Quota {
                memory: memory::free_bytes() / 2,
                ..Quota::NONE
            };
            assert!(host.set_quota(hog, quota));
        }
        host.run(|h| h.finished(hog).is_some());
        let output = &host.finished(hog).expect("it ended").output;
        assert!(output.ends_with(b"exhausted\n"));
        drop(host);
        let after = whole();
        assert!(
            after + 2 >= before,
            "{after} pages of 2 MiB of {before}, limited {limited}, heap {:?}",
            crate::heap::stats()
        );
    }
}
