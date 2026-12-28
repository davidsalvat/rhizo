//! What each cell uses, as `rhizo stats` shows it (change
//! `show-cell-usage`, design D1 to D3).

use super::*;
use crate::cell::{Asked, Usages, now_ns};
use rhizo_cell::quota::Quota;
use rhizo_control::{Body, Error, UsageInfo};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_row_says_what_a_cell_holds),
    ktest_case!(a_suspended_cell_keeps_its_time),
    ktest_case!(a_part_ends_with_its_time),
    ktest_case!(a_cell_that_ended_is_not_counted),
    ktest_case!(a_question_short_of_memory_is_refused),
    ktest_case!(stopped_counts_are_freed_in_parts),
];

/// Live cell `id`.
fn live(cell: u32) -> Asked {
    Asked {
        cell,
        memory_limit: u64::MAX,
        suspended: None,
        before: None,
    }
}

/// The rows of `cells`, numbered from 1, that `part` takes, and where the
/// next part starts (`None`: there is none).
fn read(
    host: &mut Host,
    mut part: Usages,
    first: u32,
    cells: &[Asked],
) -> Result<(Vec<UsageInfo>, Option<u32>), Error> {
    for (id, asked) in (1..).zip(cells).filter(|(id, _)| *id >= first) {
        if !part.read(host, id, Some(*asked))? {
            break;
        }
    }
    let Body::Part {
        next, end, body, ..
    } = part.body(cells.len() as u32 + 1, 0)
    else {
        panic!("a part")
    };
    let Body::Usage(rows) = *body else {
        panic!("rows of what cells use")
    };
    Ok((rows, (end != 0).then_some(next)))
}

fn ask(host: &mut Host, asked: Asked) -> UsageInfo {
    let part = Usages::new(host, 1).expect("memory");
    read(host, part, 1, &[asked]).expect("memory").0[0]
}

/// The row of live cell `id`.
pub(super) fn row(host: &mut Host, id: u32) -> UsageInfo {
    ask(host, live(id))
}

/// Spec `control-plane`, "What cells use": a cell with a pipe, a listener
/// and both ends of a connection, before and after ten blocks written to a
/// file of its own.
fn a_row_says_what_a_cell_holds() {
    let mut host = Host::new();
    let id = spawn(&mut host, "netstate", &[]);
    let quota = Quota {
        files: 16,
        sockets: 5,
        ..Quota::NONE
    };
    assert!(host.set_quota(id, quota));
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    let before = row(&mut host, id);
    let frames = host.charged_frames(id).expect("live");
    assert_eq!(before.memory, frames * FRAME_SIZE);
    let open = before.open.expect("it runs");
    assert_eq!((open.descriptors, open.descriptor_limit), (8, 16));
    assert_eq!((open.sockets, open.socket_limit), (3, 5));
    assert_eq!((open.sessions, open.tokens), (0, Some(0)));
    let bytes = 10 * FRAME_SIZE;
    let data = alloc::vec![1; bytes as usize];
    assert!(host.write_file(id, b"/tmp/ten", &data));
    let after = row(&mut host, id);
    let grown = after.open.expect("it runs").files - open.files;
    // The names `tmp`, which was not there, and `ten` too.
    let slots = 10 * rhizo_fs::SLOT_COST;
    assert_eq!(grown, bytes + slots + 2 * rhizo_fs::NAME_COST + 6);
    assert!(
        after.memory >= before.memory + bytes,
        "{before:?} {after:?}"
    );
    assert!(host.kill(id));
}

/// Spec `control-plane`, "What cells use": the CPU time of a cell goes on
/// from what it was before a suspend, and does not grow meanwhile. Every
/// slice counts, for what it used of the cell's quota.
fn a_suspended_cell_keeps_its_time() {
    keeps_its_time(0);
}

/// The same, and a cell alone counts at least 95 % of the time that passes:
/// little is lost between its slices. Under `-icount` only (step
/// `ktest-icount`): a host stops a VM between two slices as well.
pub(super) fn a_cell_alone_counts_all_the_time() {
    keeps_its_time(95);
}

/// A spinning cell runs, is suspended, and runs again: it counts at least
/// `percent` of each run.
fn keeps_its_time(percent: u64) {
    const RUN: u64 = 300_000_000;
    // Steps for `RUN`; `asked` is about the cell.
    let run = |host: &mut Host, asked: Asked| {
        let counts = |host: &mut Host| {
            let used = host.cpu_ns(asked.cell).expect("live");
            let counted = ask(host, asked).cpu.map_or(0, |c| c.ns);
            assert_eq!(counted, used, "counted, and used of its quota");
            counted
        };
        let (t0, mut before) = (now_ns(), counts(host));
        while now_ns() - t0 < RUN {
            host.step();
            let after = counts(host);
            assert!(after > before, "a slice that does not count");
            before = after;
        }
    };
    let mut host = Host::new();
    let id = spawn(&mut host, "spin", &[]);
    let quota = Quota {
        cpu_ns: 1 << 60,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(id, quota));
    let t0 = now_ns();
    assert_eq!(row(&mut host, id).cpu, None, "the first question");
    run(&mut host, live(id));
    let snapshot = host.suspend(id).expect("suspend");
    let kept = host.left_counts();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, id);
    let bytes = snapshot.held_bytes();
    let suspended = Asked {
        suspended: Some(bytes),
        before: Some(kept[0].1),
        ..live(id)
    };
    let first = ask(&mut host, suspended);
    assert_eq!((first.memory, first.open), (bytes, None));
    let first = first.cpu.expect("counted").ns;
    let passed = now_ns() - t0;
    assert!(
        first >= RUN / 100 * percent && first <= passed,
        "{first} ns counted of {passed}"
    );
    let idle = now_ns();
    while now_ns() - idle < RUN / 3 {
        core::hint::spin_loop();
    }
    assert_eq!(ask(&mut host, suspended).cpu.expect("counted").ns, first);
    let new = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    assert!(host.count_on(new, &kept[0].1));
    let asked = Asked {
        before: Some(kept[0].1),
        ..live(new)
    };
    run(&mut host, asked);
    let both = ask(&mut host, asked).cpu.expect("counted");
    let passed = now_ns() - t0;
    assert!(
        both.ns >= first + RUN / 100 * percent && both.ns <= passed,
        "{} ns after {first}, of {passed}",
        both.ns
    );
    assert!(both.counted_ns >= 2 * RUN + RUN / 3 && both.counted_ns <= passed);
    // Suspended again, it keeps all of it.
    let snapshot = host.suspend(new).expect("suspend");
    let again = host.left_counts()[0].1;
    let asked = Asked {
        suspended: Some(bytes),
        before: Some(again.after(Some(kept[0].1))),
        ..live(new)
    };
    let all = ask(&mut host, asked).cpu.expect("counted");
    assert!(
        all.ns >= both.ns && all.counted_ns >= both.counted_ns,
        "{all:?} after {both:?}"
    );
    // Counts that stopped say nothing of a cell.
    host.stop_counts();
    assert_eq!(ask(&mut host, asked).cpu, None);
    let new = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    assert!(!host.count_on(new, &again));
    assert!(host.kill(new));
}

/// Spec `control-plane`, "What cells use": a part whose time is over ends
/// with its next row, whatever cells the other CPUs run, and the parts show
/// every cell once.
fn a_part_ends_with_its_time() {
    parts_end_with_their_time(u64::MAX);
}

/// The same, all five parts within a second. Under `-icount` only (step
/// `ktest-icount`): a host stops a VM for longer.
pub(super) fn five_parts_end_within_a_second() {
    parts_end_with_their_time(now_ns() + 1_000_000_000);
}

/// Five parts whose time is over show five spinning cells, by time `at`.
fn parts_end_with_their_time(at: u64) {
    let mut host = Host::new();
    let cells: Vec<Asked> = (0..5)
        .map(|_| live(spawn(&mut host, "spin", &[])))
        .collect();
    let mut shown = Vec::new();
    host.run_until(at, |h| {
        let first = shown.len() as u32 + 1;
        let part = Usages::new(h, first).expect("memory").late();
        let (rows, next) = read(h, part, first, &cells).expect("memory");
        assert_eq!(rows.len(), 1, "one row past its time");
        shown.push(rows[0].cell);
        assert_eq!(next, (first < 5).then_some(first + 1));
        first == 5
    });
    assert_eq!(shown, [1, 2, 3, 4, 5]);
    for asked in cells {
        assert!(host.kill(asked.cell));
    }
}

/// Only a cell that lives is counted: asked about once it ended, it has no
/// row, and leaves nothing in the counts.
fn a_cell_that_ended_is_not_counted() {
    ended_is_not_counted(false);
}

/// The same, in one part. Under `-icount` only (step `ktest-icount`): a part
/// ends with its time, and a host that stops the VM uses it up.
pub(super) fn one_part_passes_over_cells_that_ended() {
    ended_is_not_counted(true);
}

/// Asks about a cell that lives between two that do not, `whole`: in one
/// part.
fn ended_is_not_counted(whole: bool) {
    let mut host = Host::new();
    let [gone, id] = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    assert!(host.kill(gone));
    let cells = [live(gone), live(id), live(u32::MAX)];
    let (mut shown, mut first) = (Vec::new(), Some(1));
    while let Some(from) = first {
        let part = Usages::new(&mut host, from).expect("memory");
        let (rows, next) = read(&mut host, part, from, &cells).expect("memory");
        shown.extend(rows.iter().map(|r| r.cell));
        assert!(next.is_none_or(|next| next > from), "a part gets further");
        assert!(!whole || next.is_none(), "one part: {next:?}");
        first = next;
    }
    assert_eq!(shown, [2]);
    let counted = [gone, id, u32::MAX].map(|id| host.uncount(id));
    assert_eq!(counted, [false, true, false]);
    assert!(host.kill(id));
}

/// Without memory a part that shows nothing is refused, and the time of a
/// cell not counted yet stays unknown; that of one counted is told.
fn a_question_short_of_memory_is_refused() {
    let mut host = Host::new();
    let [counted, new] = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    assert_eq!(host.count_cpu(counted), None);
    let (part, times) = super::collusion::short_of_memory(|| {
        let part = Usages::new(&mut host, 1);
        let part = part.and_then(|p| read(&mut host, p, 1, &[live(new)]));
        let times = [counted, new].map(|id| host.count_cpu(id).is_some());
        (part.map(|_| ()), times)
    });
    assert_eq!(part, Err(Error::NoMemory));
    assert_eq!(times, [true, false]);
    assert!(!host.uncount(new), "no entry was made");
    assert!(row(&mut host, new).cpu.is_none(), "it starts now");
    assert!(host.uncount(new));
    for id in [counted, new] {
        assert!(host.kill(id));
    }
}

/// Counts that stopped are freed an entry at a time, as long as each look
/// may take, outside the scheduler's lock.
fn stopped_counts_are_freed_in_parts() {
    let mut host = Host::new();
    let cells = [(); 3].map(|()| spawn(&mut host, "idle", &[]));
    let mut old = None;
    host.free_counts(&mut old, 0);
    assert!(old.is_none(), "nothing was counted");
    for id in cells {
        assert_eq!(host.count_cpu(id), None);
    }
    host.free_counts(&mut old, 0);
    assert!(old.is_none(), "the counts go on");
    host.stop_counts();
    for _ in cells {
        host.free_counts(&mut old, 0);
        assert!(old.is_some(), "one a look");
    }
    host.free_counts(&mut old, 0);
    assert!(old.is_none());
    for id in cells {
        assert!(!host.uncount(id));
        assert!(host.kill(id));
    }
}
