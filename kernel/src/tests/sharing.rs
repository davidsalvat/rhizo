//! Content sharing bounded by the domain (design D21 of `add-cell-hierarchy`):
//! file pages, public objects, what copies share, and cells leaving their
//! domain.

use super::*;
use crate::cell::{Refused, kept_pages, test_image};
use rhizo_cap::{Actor, HOST, Limits, Spec};
use rhizo_cell::MMAP_BASE;
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(same_file_in_two_domains),
    ktest_case!(public_library_always_hits),
    ktest_case!(published_pages_come_back_after_a_shortage),
    ktest_case!(publication_decides_what_copies_share),
    ktest_case!(template_dropped_under_two_domains),
    ktest_case!(promotion_unshares),
    ktest_case!(files_count_after_a_promotion),
    ktest_case!(a_moved_snapshot_unshares),
    ktest_case!(a_moved_snapshot_keeps_its_own_frames),
    ktest_case!(a_moved_snapshot_refused_keeps_its_reservation),
    ktest_case!(a_template_snapshot_resumes_lazily_elsewhere),
];

const MIB: u64 = 1 << 20;
/// Pages a cell may copy, or the kernel take, without that being the
/// copies of a write over one MiB (256 pages).
const NOISE: u64 = 64 * FRAME_SIZE;

/// A `scoped` cell mapping the first `pages` pages of `path` in `files`, a
/// root of its own domain.
fn mapper(host: &mut Host, files: &rhizo_fs::Fs, path: &str, pages: &str) -> u32 {
    let argv: [&[u8]; 4] = [b"scoped", b"map", path.as_bytes(), pages.as_bytes()];
    host.spawn_with_files(test_image("scoped"), &argv, files.clone(), true, true)
        .expect("spawn scoped")
}

/// Line `n` (from 1) of what cell `id` printed, once it has.
fn line(host: &mut Host, id: u32, n: usize) -> alloc::string::String {
    loop {
        let out = alloc::string::String::from_utf8_lossy(host.output(id).unwrap_or_default());
        // Only whole lines: the cell prints one in several writes.
        if let Some(line) = out
            .split_inclusive('\n')
            .nth(n - 1)
            .and_then(|l| l.strip_suffix('\n'))
        {
            return line.into();
        }
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
        host.step();
    }
}

/// Where `mapper` cell `id` mapped its file in round `round` (from 1).
fn mapped_at(host: &mut Host, id: u32, round: usize) -> u64 {
    let line = line(host, id, round);
    let hex = line.strip_prefix("at 0x").expect("an address");
    u64::from_str_radix(hex, 16).expect("hex")
}

/// Wakes `mapper` cell `id` for its next round and returns where it mapped.
fn map_again(host: &mut Host, id: u32, round: usize) -> u64 {
    assert!(host.wake(id));
    mapped_at(host, id, round)
}

/// Runs until cell `id` has printed exactly `out` and sleeps.
fn until_asleep_with(host: &mut Host, id: u32, out: &[u8]) {
    while host.output(id) != Some(out) || !host.asleep(id) {
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
        host.step();
    }
}

/// Spec `cell-hierarchy`, "Same file in two domains", and `isolation`,
/// "Limited after it mapped": cells of two domains map the same page of a
/// private file both were given, one of them twice; each mapping has a
/// frame of its own, counted for the cell that made it, also once a limit
/// comes later.
fn same_file_in_two_domains() {
    let mut files = rhizo_fs::Fs::new();
    files.put_file(b"/data", &[7u8; 4096]).expect("file");
    let mut host = Host::new();
    let (a, b) = (
        mapper(&mut host, &files, "/data", "1"),
        mapper(&mut host, &files, "/data", "1"),
    );
    assert_ne!(host.domain(a), host.domain(b), "two roots, two domains");
    let kept = kept_pages();
    let (at_a, at_b) = (mapped_at(&mut host, a, 1), mapped_at(&mut host, b, 1));
    let one = host.charged_frames(a).expect("live");
    let again = map_again(&mut host, a, 2);
    assert_eq!(host.charged_frames(a), Some(one + 1), "counted");
    let mut frames = [(a, at_a), (a, again), (b, at_b)].map(|(id, at)| host.frame_of(id, at));
    assert!(frames.iter().all(Option::is_some));
    frames.sort_unstable();
    assert!(frames.windows(2).all(|f| f[0] != f[1]), "{frames:?}");
    assert_eq!(kept_pages(), kept, "nothing kept for a domain");
    let limits = Quota {
        memory: 8 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(a, limits, 0));
    assert_eq!(host.charged_frames(a), Some(one + 1), "under the limit too");
    assert!(host.kill(a) && host.kill(b));
}

/// Spec `cell-hierarchy`, "Library in two domains": the host's file sets
/// are published when decoded, their executables' pages loaded then;
/// cells of two domains map one of them on one frame, and a map after the
/// other cell ended is a hit too: nothing is ever filled for a domain. A
/// whole run of a dynamically linked program (its executable, `ld.so` and
/// the libraries `ld.so` maps) fills none either. Only the sets the host
/// ships are published.
fn public_library_always_hits() {
    let files = crate::cell::dynamic_files().expect("xtask packs the dynamic hello");
    let &(path, ..) = expected::DYNAMIC.first().expect("a dynamic program");
    let public = kept_pages();
    assert!(public > 0, "loaded when published");
    // A test fixture the host does not ship pins nothing: the distribution's
    // programs pinned 16 MiB, which made cells in parallel run out of memory
    // in a VM of 128 MiB.
    let _ = crate::cell::distro_files();
    assert_eq!(kept_pages(), public, "the fixture is not published");
    let mut host = Host::new();
    let (a, b) = (
        mapper(&mut host, &files, path, "1"),
        mapper(&mut host, &files, path, "1"),
    );
    let (at_a, at_b) = (mapped_at(&mut host, a, 1), mapped_at(&mut host, b, 1));
    let frame = host.frame_of(a, at_a).expect("mapped");
    assert_eq!(host.frame_of(b, at_b), Some(frame), "one frame for all");
    assert!(host.kill(a));
    let again = map_again(&mut host, b, 2);
    assert_eq!(host.frame_of(b, again), Some(frame));
    assert_eq!(kept_pages(), public, "every map a hit");
    assert!(host.kill(b));
    let run = super::dynamic::spawn_dynamic(&mut host, &files, path, &["hello"]);
    host.run(|_| false);
    assert_eq!(ended(&host, run).0, Ending::Exit(0));
    assert_eq!(kept_pages(), public, "every map a hit");
}

/// Spec `cell-hierarchy`, "Back after a shortage": another cell takes all
/// memory, and the published pages of a program no cell runs then give way.
/// Two cells with a limit its pages would not fit in start it later: they
/// share its frames, and each counts what one did before.
fn published_pages_come_back_after_a_shortage() {
    let files = crate::cell::dynamic_files().expect("xtask packs the dynamic hello");
    let (path, argv) = ("/usr/bin/hello", ["hello", "wait"]);
    let mut host = Host::new();
    let start = |host: &mut Host| {
        let id = super::dynamic::spawn_dynamic(host, &files, path, &argv);
        let quota = Quota {
            memory: MIB,
            ..Quota::DEFAULT
        };
        assert!(host.set_quota(id, quota));
        host.run_to_pause(id, b"ready", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
        id
    };
    let first = start(&mut host);
    let counted = host.charged_frames(first);
    assert!(host.kill(first));
    let hog = spawn(&mut host, "hog", &[]);
    host.run(|h| h.finished(hog).is_some());
    assert_eq!(ended(&host, hog).1, "exhausted\n");
    assert_eq!(kept_pages(), 0, "they gave way");
    let (a, b) = (start(&mut host), start(&mut host));
    assert_eq!(host.charged_frames(a), counted);
    assert_eq!(host.charged_frames(b), counted);
    let mut one_frame = |page: u64| {
        let at = MMAP_BASE + page * FRAME_SIZE;
        let frame = host.frame_of(a, at);
        frame.is_some() && frame == host.frame_of(b, at)
    };
    let shared = (0..1024).filter(|&page| one_frame(page)).count();
    assert!(shared > 256, "{shared} pages shared");
    assert!(host.kill(a) && host.kill(b));
}

/// A `scoped write MIB` cell frozen into a template once it wrote its
/// pages; returns the template.
fn writer_template(host: &mut Host, mib: &[u8]) -> u32 {
    let id = spawn(host, "scoped", &[b"write", mib]);
    until_asleep_with(host, id, b"ready\n");
    assert!(host.freeze(id));
    id
}

/// Copy `id` of a template, not yet run, placed by the host as the root of
/// a new domain (protocol version 4 placement, design D13).
fn elsewhere(host: &mut Host, id: u32) -> u32 {
    host.place(id, HOST, Spec::default(), 0).expect("placed");
    id
}

/// Spec `control-plane`, "Publish and copy", spec `cell-hierarchy`,
/// "Unpublished template in another domain", and spec `fork`, "Fork of a
/// root": a copy of a template, and a fork of a root, stay in the source's
/// domain and share its frames; a copy of an unpublished template placed
/// in another domain shares none; copies of a published template placed
/// in other domains share its frames; after `withdraw`, a new copy placed
/// elsewhere shares none while the earlier ones run on.
fn publication_decides_what_copies_share() {
    let mut host = Host::new();
    let template = writer_template(&mut host, b"1");
    let frame = |host: &mut Host, id| host.frame_of(id, MMAP_BASE).expect("mapped");
    let copy = |host: &mut Host| {
        host.spawn_from_template(template, true, true)
            .expect("copy")
    };
    let in_domain = copy(&mut host);
    let fork = host.fork(in_domain, 1).expect("fork")[0];
    let private = copy(&mut host);
    let private = elsewhere(&mut host, private);
    assert_eq!(
        host.publish(template + 1000, false),
        Err(Refused::NoTemplate)
    );
    assert_eq!(host.publish(template, false), Ok(()));
    let shared = [0; 2].map(|_| {
        let id = copy(&mut host);
        elsewhere(&mut host, id)
    });
    assert!(host.withdraw(template) && !host.withdraw(template));
    let late = copy(&mut host);
    let late = elsewhere(&mut host, late);
    let domain = |host: &Host, id| host.domain(id).expect("in the tree");
    for id in [in_domain, fork] {
        assert_eq!(
            domain(&host, id),
            domain(&host, template),
            "{id}: same domain"
        );
    }
    let mut domains: Vec<u32> = [template, private, shared[0], shared[1], late]
        .iter()
        .map(|&id| domain(&host, id))
        .collect();
    domains.sort_unstable();
    domains.dedup();
    assert_eq!(domains.len(), 5, "each placed copy in a domain of its own");
    // Compared before the copies run: they would rewrite every page at once
    // (a template's deadlines expire in its copies).
    let of_template = frame(&mut host, in_domain);
    for id in [fork, shared[0], shared[1]] {
        assert_eq!(frame(&mut host, id), of_template, "{id}: shared");
    }
    for id in [private, late] {
        assert_ne!(frame(&mut host, id), of_template, "{id}: a full copy");
    }
    for id in [in_domain, fork, private, shared[0], shared[1], late] {
        until_asleep_with(&mut host, id, b"written\n");
        assert!(host.kill(id));
    }
    assert!(host.drop_template(template));
}

/// Item 12 of design D12: a published template dropped while copies in two
/// domains share it keeps its memory until its last copy ends, so a copy
/// never becomes the sole owner of a frame another domain shared: every
/// write of the last copy still copies. Then every frame comes back.
fn template_dropped_under_two_domains() {
    let before = memory_balance();
    let mut host = Host::new();
    let template = writer_template(&mut host, b"1");
    assert_eq!(host.publish(template, false), Ok(()));
    let [a, b] = [0; 2].map(|_| {
        let id = host
            .spawn_from_template(template, true, true)
            .expect("copy");
        elsewhere(&mut host, id)
    });
    assert_ne!(host.domain(a), host.domain(b));
    assert!(host.drop_template(template));
    assert!(host.kill(b), "b ends before a writes");
    let free = memory::free_bytes();
    until_asleep_with(&mut host, a, b"written\n");
    let copied = free.saturating_sub(memory::free_bytes());
    assert!(copied >= MIB, "every write copied: {copied} bytes");
    assert!(host.wake(a));
    host.run(|h| h.finished(a).is_some());
    assert_eq!(ended(&host, a), (Ending::Exit(0), "written\n".into()));
    drop(host);
    assert_eq!(memory_balance(), before, "gone with its last copy");
}

/// A root with 24 MiB to give children, and child `id` placed under it
/// with 8 MiB: reserved roots the smallest test machine (76 MiB on
/// Firecracker) admits with a child promoted by the host, which keeps the
/// parent's limits and so adds the child's (design D4 of
/// `add-cell-hierarchy`).
fn parent_of(host: &mut Host, id: u32) -> u32 {
    let parent = spawn(host, "idle", &[]);
    let quota = Quota {
        memory: 24 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 8));
    let limits = Limits {
        memory: 8 * MIB,
        cpu_ns: u64::MAX,
        sockets: 16,
        cells: 0,
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(id, parent, spec, Actor::Host).expect("placed");
    parent
}

/// A `scoped write 2` cell placed under a parent, and its fork, a sibling
/// in the same domain sharing its memory copy-on-write: (parent, source,
/// sibling).
fn siblings(host: &mut Host) -> (u32, u32, u32) {
    let source = spawn(host, "scoped", &[b"write", b"2"]);
    let parent = parent_of(host, source);
    until_asleep_with(host, source, b"ready\n");
    let sibling = host.fork(source, 1).expect("fork")[0];
    assert_eq!(host.domain(sibling), host.domain(source), "in the domain");
    let frames = [source, sibling].map(|id| host.frame_of(id, MMAP_BASE));
    assert_eq!(frames[0], frames[1], "shared copy-on-write");
    (parent, source, sibling)
}

/// Wakes `scoped write` cell `id` and returns the bytes of memory taken by
/// its writes of every page, once it has printed `out`.
fn taken_by_writes(host: &mut Host, id: u32, out: &[u8]) -> u64 {
    let free = memory::free_bytes();
    assert!(host.wake(id));
    until_asleep_with(host, id, out);
    free.saturating_sub(memory::free_bytes())
}

/// Spec `cell-hierarchy`, "Promoted cell": a cell forked inside a domain
/// and promoted to root holds private copies of what it shared, so its
/// former sibling's writes and its own copy nothing.
fn promotion_unshares() {
    let before = memory_balance();
    let mut host = Host::new();
    let (parent, source, sibling) = siblings(&mut host);
    host.reparent(sibling, HOST, Actor::Host).expect("promoted");
    assert_ne!(host.domain(sibling), host.domain(source));
    let frames = [source, sibling].map(|id| host.frame_of(id, MMAP_BASE));
    assert_ne!(frames[0], frames[1], "private copies");
    let taken = taken_by_writes(&mut host, source, b"ready\nwritten\n");
    assert!(taken < NOISE, "the sibling's writes copied {taken} bytes");
    let taken = taken_by_writes(&mut host, sibling, b"written\n");
    assert!(
        taken < NOISE,
        "the promoted cell's writes copied {taken} bytes"
    );
    for id in [sibling, source, parent] {
        assert!(host.kill(id));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `cell-hierarchy`, "Promoted beside its files": the private copies
/// a cell takes as it leaves its domain count beside its files, not
/// instead of them.
fn files_count_after_a_promotion() {
    let mut host = Host::new();
    let hog = spawn(&mut host, "hog", &[b"again"]);
    parent_of(&mut host, hog);
    until_asleep_with(&mut host, hog, b"full\n");
    // Its fork makes it count a page table more for each 2 MiB page, until
    // it leaves the family.
    let full = host.charged_frames(hog).expect("live");
    host.fork(hog, 1).expect("fork");
    host.reparent(hog, HOST, Actor::Host).expect("promoted");
    let now = host.charged_frames(hog).expect("live");
    assert!(
        (full..full + 64).contains(&now),
        "{full} frames, then {now}"
    );
}

/// Spec `snapshots`, "Suspended cell moved by the host": a suspended fork
/// sharing pages with its source, promoted, and resumed reads its pages as
/// they were, and neither its writes nor the source's copy anything.
fn a_moved_snapshot_unshares() {
    let before = memory_balance();
    let mut host = Host::new();
    let (parent, source, sibling) = siblings(&mut host);
    let snapshot = host.suspend(sibling).expect("suspend");
    assert!(
        snapshot.shared_bytes() >= 2 * MIB,
        "it refers to its source's pages"
    );
    host.reparent(sibling, HOST, Actor::Host).expect("promoted");
    let resumed = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resume");
    assert_ne!(host.domain(resumed), host.domain(source));
    let frames = [source, resumed].map(|id| host.frame_of(id, MMAP_BASE));
    assert_ne!(frames[0], frames[1], "private copies");
    let taken = taken_by_writes(&mut host, source, b"ready\nwritten\n");
    assert!(taken < NOISE, "the source's writes copied {taken} bytes");
    let taken = taken_by_writes(&mut host, resumed, b"written\n");
    assert!(
        taken < NOISE,
        "the resumed cell's writes copied {taken} bytes"
    );
    for id in [resumed, source, parent] {
        assert!(host.kill(id));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `snapshots`, "Moved to another domain" (change
/// `incremental-suspend`): the frames a suspended cell's snapshot alone
/// holds are no domain's but its own, so moving it copies none of them.
fn a_moved_snapshot_keeps_its_own_frames() {
    let before = memory_balance();
    let mut host = Host::new();
    let source = spawn(&mut host, "scoped", &[b"write", b"2"]);
    let parent = parent_of(&mut host, source);
    until_asleep_with(&mut host, source, b"ready\n");
    let frame = host.frame_of(source, MMAP_BASE);
    let snapshot = host.suspend(source).expect("suspend");
    host.reparent(source, HOST, Actor::Host).expect("promoted");
    let free = memory::free_bytes();
    let resumed = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resume");
    let taken = free.saturating_sub(memory::free_bytes());
    assert!(taken < NOISE, "moving it copied {taken} bytes");
    assert_eq!(host.frame_of(resumed, MMAP_BASE), frame, "its own frame");
    for id in [resumed, parent] {
        assert!(host.kill(id));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `cell-hierarchy`, "Reserved roots": a suspended cell
/// moved into another domain whose resume is refused, as memory cannot hold
/// its private copies, keeps what its limit sets aside, and resumes later.
fn a_moved_snapshot_refused_keeps_its_reservation() {
    let before = memory_balance();
    let mut host = Host::new();
    let (parent, source, sibling) = siblings(&mut host);
    // Much less left of its limit than the 2 MiB it shares.
    let used = host.charged_frames(sibling).expect("live");
    let limit = Quota {
        memory: (used + 16) * FRAME_SIZE,
        sockets: 16,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(sibling, limit));
    let snapshot = host.suspend(sibling).expect("suspend");
    host.reparent(sibling, HOST, Actor::Host).expect("promoted");
    let small = spawn(&mut host, "scoped", &[b"write", b"1"]);
    until_asleep_with(&mut host, small, b"ready\n");
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    // Room for its page tables, not for its copies.
    assert!(host.kill(small));
    assert!(memory::free_for_cells() > 0);
    let aside = memory::RESERVE.frames();
    let snapshot = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect_err("no memory for its copies");
    assert_eq!(memory::RESERVE.frames(), aside, "still set aside");
    assert!(host.kill(hog));
    let resumed = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resume");
    for id in [resumed, source, parent] {
        assert!(host.kill(id));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A snapshot of a template resumed is a copy of it, in its domain
/// (design D13): it shares the template's memory instead of copying it,
/// lazily or eagerly. A suspended fork moved into another domain and
/// resumed lazily first stops referring to its old domain's frames, then
/// pages in every page it needs (CPython's loaded copies faulted on one,
/// and copying a template's snapshot into a new domain each time ran a
/// 128 MiB VM out of memory).
fn a_template_snapshot_resumes_lazily_elsewhere() {
    let before = memory_balance();
    let mut host = Host::new();
    let template = writer_template(&mut host, b"2");
    let run_out = |host: &mut Host, copy: u32| {
        if host.asleep(copy) {
            assert!(host.wake(copy));
        }
        until_asleep_with(host, copy, b"written\n");
        assert!(host.wake(copy));
        host.run(|h| h.finished(copy).is_some());
        assert_eq!(ended(host, copy), (Ending::Exit(0), "written\n".into()));
    };
    for mode in [Resume::Lazy, Resume::Eager] {
        let snapshot = host.template_snapshot(template).expect("snapshot");
        assert!(snapshot.refers(), "it refers to the template's frames");
        let free = memory::free_bytes();
        let copy = host.resume(snapshot, mode, true, true).expect("resume");
        let taken = free.saturating_sub(memory::free_bytes());
        assert!(taken < NOISE, "{mode:?}: it shares, {taken} bytes taken");
        assert_eq!(host.domain(copy), host.domain(template), "{mode:?}");
        run_out(&mut host, copy);
    }
    assert!(host.drop_template(template));
    let (parent, source, sibling) = siblings(&mut host);
    let snapshot = host.suspend(sibling).expect("suspend");
    host.reparent(sibling, HOST, Actor::Host).expect("promoted");
    let moved = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    assert_ne!(host.domain(moved), host.domain(source));
    run_out(&mut host, moved);
    for id in [source, parent] {
        assert!(host.kill(id));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}
