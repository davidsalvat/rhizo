//! Quotas (spec `isolation`, change `add-cell-quotas`).

use super::*;
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(memory_quota_refuses_the_cell_not_the_others),
    ktest_case!(cpu_quota_ends_the_cell),
    ktest_case!(file_and_socket_quotas_travel_with_the_cell),
    ktest_case!(a_cell_holds_a_bounded_share_of_sockets),
    ktest_case!(pipes_count),
    ktest_case!(kept_file_pages_count),
    ktest_case!(file_holes_count),
    ktest_case!(copies_of_file_pages_count),
    ktest_case!(copies_of_file_pages_unmapped_credit_what_they_took),
    ktest_case!(the_meter_counts_split_and_joined_pages),
];

/// Design D1 of `smaller-diffs`: the meter of a cell with a limit counts
/// what its tables hold through splits, joins, copies and promotions, and
/// at its limit a clean 2 MiB page is written whole. A first round
/// warms up what the kernel grows on first use (the heap, the tables of
/// references); the second gives every frame back.
fn the_meter_counts_split_and_joined_pages() {
    crate::cell::meter_balances_through_splits();
    let before = memory::free_bytes();
    crate::cell::meter_balances_through_splits();
    assert_eq!(memory::free_bytes(), before, "every frame returned");
}

/// Memory a hostile cell with an 8 MiB quota (`memory`) may take beyond
/// it: its page tables' tail and what the kernel keeps for it in records.
const SLACK: u64 = 1 << 20;

/// Runs `hog` cell `id` until it says `exhausted`, then checks the
/// kernel's free memory dropped by at most `most` since `free` (spec
/// `isolation`, change `meter-unmetered-memory`); ends it and returns
/// its output.
fn exhausted_within(host: &mut Host, id: u32, free: u64, most: u64) -> alloc::string::String {
    while !host.output(id).is_some_and(|o| o.ends_with(b"exhausted\n")) {
        assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
        host.step();
    }
    let took = free.saturating_sub(memory::free_bytes());
    let out = alloc::string::String::from_utf8_lossy(host.output(id).expect("live")).into_owned();
    assert!(
        took <= most,
        "{out}: the kernel lost {took} bytes, at most {most} allowed"
    );
    assert!(host.kill(id));
    host.run(|h| h.finished(id).is_some());
    out
}

/// A cell with an 8 MiB memory quota makes pipes holding 64 KiB each
/// until refused: they count in its quota.
fn pipes_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"pipes"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with an 8 MiB memory quota maps new contents of a file of its
/// own 1024 times, keeping every mapping, with room for 64 pages kept
/// for its domain: the pages it maps beyond them count in its quota.
fn kept_file_pages_count() {
    const QUOTA: u64 = 8 << 20;
    const KEPT: usize = 64;
    let before = memory_balance();
    crate::cell::limit_kept_pages(Some(KEPT));
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"cache"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    let most = QUOTA + KEPT as u64 * FRAME_SIZE + SLACK;
    exhausted_within(&mut host, hog, free, most);
    crate::cell::limit_kept_pages(None);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with an 8 MiB memory quota maps one file writable 1024 times and
/// writes every page: its copies of the file's pages count in its quota.
/// At the limit it is refused, by `mmap` or by the end of a cell whose
/// write finds no memory.
fn copies_of_file_pages_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"copies"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    let mut took = 0;
    while host.finished(hog).is_none()
        && !host
            .output(hog)
            .is_some_and(|o| o.ends_with(b"exhausted\n"))
    {
        host.step();
        took = took.max(free.saturating_sub(memory::free_bytes()));
    }
    assert!(
        took <= QUOTA + SLACK,
        "the kernel lost {took} bytes to a cell of {QUOTA}"
    );
    let out = match host.finished(hog) {
        Some(f) => Some(f.output.clone()),
        None => host.output(hog).map(<[u8]>::to_vec),
    };
    let maps = out.map_or(0, |o| o.iter().filter(|&&b| b == b'.').count());
    assert!(maps >= 100, "of 128 its quota has room for: {maps}");
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with an 8 MiB memory quota holds 6 MiB, writes and unmaps copies
/// of a file's pages 256 times, then takes all the memory it is given: the
/// copies it gave back credit it only for themselves, so it gets no more
/// than its quota.
fn copies_of_file_pages_unmapped_credit_what_they_took() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"recopies"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with a memory quota is refused (`ENOMEM`) once its pages reach
/// it, and keeps running; a cell without one, next to it, still gets the
/// memory it asks for; every frame comes back.
fn memory_quota_refuses_the_cell_not_the_others() {
    // Anonymous memory, then pages of a file past its end (finding S20).
    for args in [&[][..], &[&b"file"[..]]] {
        quota_refuses_the_hog(args);
    }
}

fn quota_refuses_the_hog(args: &[&[u8]]) {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let hog = spawn(&mut host, "hog", args);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    while host.output(hog) != Some(b"exhausted\n") {
        host.step();
    }
    let charged = host.charged_frames(hog).expect("still live") * FRAME_SIZE;
    // `mmap` takes 1 MiB at a time, then `brk` 64 KiB: it stops within one
    // brk step of the quota.
    assert!(
        charged <= QUOTA && charged > QUOTA - (128 << 10),
        "{charged}"
    );
    let other = spawn(&mut host, "ballast", &[b"all", b"16"]);
    host.run(|_| false);
    assert_eq!(ended(&host, hog), (Ending::Exit(0), "exhausted\n".into()));
    assert_eq!(
        ended(&host, other),
        (Ending::Exit(0), "filled\nchecked\n".into())
    );
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell past its CPU time quota is ended (`OutOfCpu`) at the end of the
/// slice that used it up, whether one thread or several used it; the cell
/// next to it runs to its end.
fn cpu_quota_ends_the_cell() {
    let mut host = Host::new();
    let quota = Quota {
        cpu_ns: 30_000_000,
        ..Quota::NONE
    };
    // One spinning thread, and four (on several CPUs at once with SMP: the
    // time of every CPU counts).
    let spin = spawn(&mut host, "spin", &[]);
    let threads = spawn(&mut host, "threads", &[b"spin", b"4"]);
    for id in [spin, threads] {
        assert!(host.set_quota(id, quota));
    }
    let chatter = spawn(&mut host, "chatter", &[b"c"]);
    host.run(|_| false);
    for id in [spin, threads] {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::OutOfCpu);
        assert!(out.ends_with("killed: CPU time quota used up\n"), "{out}");
    }
    assert_eq!(ended(&host, chatter), (Ending::Exit(0), "c\nc\nc\n".into()));
}

/// Quotas on descriptors and sockets: `getrlimit` reports them, sockets
/// stop at `ENFILE` and descriptors at `EMFILE`; a fork, a copy of a
/// template and a resumed snapshot of the cell keep them.
fn file_and_socket_quotas_travel_with_the_cell() {
    fn ready(host: &mut Host) -> u32 {
        let id = spawn(host, "limits", &[]);
        let quota = Quota {
            files: 16,
            sockets: 3,
            ..Quota::NONE
        };
        assert!(host.set_quota(id, quota));
        while host.output(id) != Some(b"ready\n") {
            host.step();
        }
        id
    }
    let mut host = Host::new();
    let mut ids = alloc::vec![ready(&mut host)];
    ids.extend(host.fork(ids[0], 1).expect("fork"));
    let template = ready(&mut host);
    assert!(host.freeze(template));
    ids.push(
        host.spawn_from_template(template, true, false)
            .expect("copy"),
    );
    let suspended = ready(&mut host);
    let bytes = host
        .suspend(suspended)
        .expect("suspend")
        .export(&DirectMap, crate::arch::mem::crc32c);
    let snapshot =
        Snapshot::from_bytes(bytes, arch::user::MACHINE, crate::arch::mem::crc32c).expect("valid");
    ids.push(
        host.resume(snapshot, Resume::Lazy, true, false)
            .expect("resume"),
    );
    host.run(|_| false);
    for id in ids {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(
            out.ends_with("nofile 16 sockets 3 errno 23 files 13 errno 24\n"),
            "{out}"
        );
    }
}

/// Finding S21: without a quota from the host, a cell and its fork stop at
/// the default socket quota (256, `ENFILE`), far below the kernel's 4096;
/// descriptors are not limited beyond the kernel's own.
fn a_cell_holds_a_bounded_share_of_sockets() {
    let mut host = Host::new();
    let id = spawn(&mut host, "limits", &[]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    let mut ids = alloc::vec![id];
    ids.extend(host.fork(id, 1).expect("fork"));
    host.run(|_| false);
    for id in ids {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(
            out.ends_with("nofile 1024 sockets 256 errno 23 files 1021 errno 24\n"),
            "{out}"
        );
    }
}

/// A cell with an 8 MiB memory quota writes one byte at the end of file
/// after file of 256 MiB, each a hole but for its last block: the lists of
/// the holes count in its quota.
fn file_holes_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"holes"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}
