//! Content sharing bounded by the domain (design D21 of `add-cell-hierarchy`):
//! file pages, public objects, what copies share, and cells leaving their
//! domain.

use super::*;
use crate::cell::{COPIED, COPIES_LEFT, Refused, WALK_NS, kept_pages, test_image};
use core::sync::atomic::Ordering;
use rhizo_cap::{Actor, Error as TreeError, HOST, Limits, OnParentEnd, Spec};
use rhizo_cell::MMAP_BASE;
use rhizo_cell::quota::Quota;
use rhizo_snapshot::Snapshot;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(same_file_in_two_domains),
    ktest_case!(public_library_always_hits),
    ktest_case!(published_pages_come_back_after_a_shortage),
    ktest_case!(publication_decides_what_copies_share),
    ktest_case!(template_dropped_under_two_domains),
    ktest_case!(a_template_with_many_names_ends),
    ktest_case!(a_template_with_unread_input_ends),
    ktest_case!(a_copy_counts_what_it_changed_until_it_ends),
    ktest_case!(a_cell_whose_move_is_refused_counts_as_before),
    ktest_case!(a_new_cell_placed_counts_as_one_that_was_not),
    ktest_case!(a_template_a_cell_copied_ends),
    ktest_case!(a_template_whose_copies_were_promoted_ends),
    ktest_case!(a_template_with_a_limit_ends_with_its_files_held),
    ktest_case!(promoted_cells_have_files_of_their_own),
    ktest_case!(the_search_for_what_to_copy_stops),
    ktest_case!(kept_copies_count_only_what_they_changed),
    ktest_case!(kept_copies_that_changed_nothing_part_their_counts),
    ktest_case!(promoted_cells_at_their_limit_are_kept),
    ktest_case!(a_promoted_cell_is_written_beside_and_killed_half_way),
    ktest_case!(moved_cells_have_files_of_their_own),
    ktest_case!(a_copy_that_changed_no_file_is_placed_as_it_is),
    ktest_case!(a_placed_copy_outlives_its_template),
    ktest_case!(a_cell_whose_files_do_not_fit_stays_where_it_is),
    ktest_case!(a_subtree_refused_at_its_second_cell_stays_whole),
    ktest_case!(a_moved_template_keeps_its_pages),
    ktest_case!(promotion_unshares),
    ktest_case!(files_count_after_a_promotion),
    ktest_case!(a_move_refused_copies_nothing),
    ktest_case!(a_move_asked_again_copies_the_rest),
    ktest_case!(who_asks_for_a_move_pays_for_it),
    ktest_case!(a_family_moves_with_room_for_one_copy),
    ktest_case!(a_template_without_room_refuses_after_the_others_copied),
    ktest_case!(a_moved_snapshot_unshares),
    ktest_case!(a_moved_snapshot_keeps_its_own_frames),
    ktest_case!(a_moved_snapshot_refused_keeps_its_reservation),
    ktest_case!(a_template_snapshot_resumes_lazily_elsewhere),
];

const MIB: u64 = 1 << 20;
/// Pages a cell may copy, or the kernel take, without that being the
/// copies of a write over one MiB (256 pages).
pub(super) const NOISE: u64 = 64 * FRAME_SIZE;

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
pub(super) fn until_asleep_with(host: &mut Host, id: u32, out: &[u8]) {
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
    // Each stays until it is killed: one that naps may end before the other
    // has started.
    let (path, argv) = ("/usr/bin/hello", ["hello", "hold"]);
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
    // It takes the last pages one at a time: refused more than all that is
    // kept would free, it leaves that as it is.
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    assert!(host.kill(hog));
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
/// Its files stay as its pages do (spec `isolation`, "Copies of a template
/// that ended").
fn template_dropped_under_two_domains() {
    a_template_ends_before_its_copies(Shared::Published); // what the kernel keeps from then on
    let before = memory_balance();
    for how in [
        Shared::Published,
        Shared::Withdrawn,
        Shared::Not,
        Shared::InOneDomain,
    ] {
        a_template_ends_before_its_copies(how);
        assert_eq!(memory_balance(), before, "{how:?}: gone with its last copy");
    }
}

/// Its directories, and the tables they are in, stay as its files do (spec
/// `isolation`, "Directories of a template that ended").
fn a_template_with_many_names_ends() {
    names_written(Shared::Published); // what the kernel keeps from then on
    let before = memory_balance();
    for how in [Shared::Published, Shared::Not, Shared::InOneDomain] {
        let taken = names_written(how);
        // A node of a directory has 11 names at most.
        let copied = taken >= NAMES / 11;
        assert_eq!(copied, how != Shared::InOneDomain, "{how:?}: {taken}");
        assert_eq!(memory_balance(), before, "{how:?}: gone with its last copy");
    }
}

const NAMES: usize = 2000;

/// How many more blocks of the kernel's heap are in use once the last copy of
/// a template that ended before made a file in a directory of [`NAMES`].
fn names_written(how: Shared) -> usize {
    let mut host = Host::new();
    let template = spawn(&mut host, "idle", &[]);
    for n in 0..NAMES {
        assert!(host.write_file(template, alloc::format!("/d/{n}").as_bytes(), b""));
    }
    assert!(host.freeze(template));
    if how == Shared::Published {
        assert_eq!(host.publish(template, false), Ok(()));
    }
    let [a, b] = [0; 2].map(|_| {
        let id = (host.spawn_from_template(template, true, true)).expect("copy");
        match how {
            Shared::InOneDomain => id,
            _ => elsewhere(&mut host, id),
        }
    });
    assert!(host.drop_template(template));
    assert!(host.kill(b));
    let live = crate::heap::stats().live;
    assert!(host.write_file(a, b"/d/new", b""));
    let taken = crate::heap::stats().live.saturating_sub(live);
    let last = alloc::format!("/d/{}", NAMES - 1);
    assert_eq!(host.read_file(a, last.as_bytes()), Some(Ok(Vec::new())));
    assert!(host.kill(a));
    taken
}

/// What it had open stays as its files do (spec `isolation`, "A pipe of a
/// template that ended").
fn a_template_with_unread_input_ends() {
    let nothing = |_: &mut Host, _| {};
    let writes = |host: &mut Host, id| {
        assert_eq!(host.input(id, Some(b"x")), Some(Ok(())));
    };
    let ends = |host: &mut Host, id| assert!(host.kill(id));
    input_copied(false, ends); // what the kernel keeps from then on
    let before = memory_balance();
    for full in [false, true] {
        let seen = [nothing, writes, ends].map(|other| input_copied(full, other));
        assert_eq!(seen, [seen[0]; 3], "at its limit {full}: the same for each");
        // At its limit the copy counts what still fits.
        assert_eq!(seen[0] > UNREAD as i64 / 2, !full, "{seen:?}");
        assert_eq!(memory_balance(), before, "gone with its last copy");
    }
}

/// Spec `cell-hierarchy`, "A copy of a template was written input": what it
/// counts for the old bytes stays until it ends.
fn a_copy_counts_what_it_changed_until_it_ends() {
    counts_after_a_change(false, Whose::Near); // what the kernel keeps from then on
    let before = memory_balance();
    for whose in [Whose::Near, Whose::Placed, Whose::Left] {
        let [shared, alone] = [false, true].map(|alone| counts_after_a_change(alone, whose));
        assert_eq!(shared, alone, "{whose:?}");
        assert!(shared.0 >= UNREAD as u64, "{whose:?}: {shared:?}");
        assert_eq!(memory_balance(), before, "gone with its last copy");
    }
}

/// Which copies [`counts_after_a_change`] looks at.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Whose {
    /// Of a template, in its domain.
    Near,
    /// Of a template, each in a domain of its own.
    Placed,
    /// Forks, one of which joins a domain of its own after the change.
    Left,
}

/// Bytes a copy counts more once the host wrote to its input, and after a
/// change that finds no room in its limit; and whether that was made. In
/// between all others that have the old input end, if `alone`.
fn counts_after_a_change(alone: bool, whose: Whose) -> (u64, u64, bool) {
    let mut host = Host::new();
    let template = with_unread_input(&mut host);
    assert!(host.write_file(template, b"/d/file", b"template's"));
    if whose != Whose::Left {
        assert!(host.freeze(template));
        assert_eq!(host.publish(template, false), Ok(()));
    }
    let quota = |memory| Quota {
        memory,
        sockets: 0,
        ..Quota::DEFAULT
    };
    let [copy, other] = [0; 2].map(|_| {
        let id = match whose {
            Whose::Left => host.fork(template, 1).expect("fork")[0],
            _ => (host.spawn_from_template(template, true, true)).expect("copy"),
        };
        if whose == Whose::Placed {
            elsewhere(&mut host, id);
        }
        assert!(host.set_limits(id, quota(4 * MIB), 0));
        assert!(host.write_file(id, b"/new", b"x"), "tables of its own");
        id
    });
    let count = host.charged_heap(copy).expect("live");
    assert_eq!(host.input(copy, Some(b"x")), Some(Ok(())));
    if whose == Whose::Left {
        let count = host.charged_heap(copy).expect("live");
        elsewhere(&mut host, copy);
        let bits = host.charged_heap(copy).expect("live") - count;
        assert!(bits >= 40, "its tables take {bits} bytes more");
    }
    let changed = host.charged_heap(copy).expect("live") - count;
    if alone {
        match whose {
            Whose::Left => assert!(host.kill(template)),
            _ => assert!(host.drop_template(template)),
        }
        assert!(host.kill(other));
    }
    let used = host.charged_frames(copy).expect("live");
    assert!(host.set_limits(copy, quota(used * FRAME_SIZE), 0));
    // Names it has not counted yet: it looks for room first.
    let made = host.write_file(copy, b"/d/new", b"x");
    let after = host.charged_heap(copy).expect("live") - count;
    (changed, after, made)
}

/// Spec `cell-hierarchy`, "A move that is refused": the cell counts as before,
/// and what it counts for the old input goes once nobody has it.
fn a_cell_whose_move_is_refused_counts_as_before() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let source = with_unread_input(&mut host);
    assert!(host.write_file(source, b"/a", &alloc::vec![7; 2 << 20]));
    let id = host.fork(source, 1).expect("fork")[0];
    leave(&mut host, id, 64);
    assert!(host.write_file(id, b"/new", b"x"), "tables of its own");
    assert_eq!(host.input(id, Some(b"x")), Some(Ok(())));
    let count = host.charged_heap(id).expect("live");
    crate::cell::drop_images();
    crate::heap::trim();
    let mut held = Vec::new();
    while let Some(frame) = memory::alloc_for_cell(1) {
        held.push(frame);
    }
    let placed = host.place(id, HOST, Spec::default(), 0);
    for frame in held {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
    assert_eq!(placed, Err(rhizo_cap::Error::NoMemory));
    assert_eq!(host.charged_heap(id), Some(count));
    assert!(host.kill(source));
    leave(&mut host, id, 0);
    host.write_file(id, b"/more", b""); // it looks for room
    let now = host.charged_heap(id).expect("live");
    assert!(now + UNREAD as u64 / 2 < count, "{now} of {count}");
}

/// Spec `cell-hierarchy`, "A new cell that is placed": nothing it has is a
/// template's, so what its fork had of its file goes with the fork.
fn a_new_cell_placed_counts_as_one_that_was_not() {
    let counts = [false, true].map(|placed| {
        let mut host = Host::new();
        let id = spawn(&mut host, "idle", &[]);
        if placed {
            elsewhere(&mut host, id);
        }
        leave(&mut host, id, 64);
        assert!(host.write_file(id, b"/own", b"first"));
        let one = host.charged_heap(id).expect("live");
        let fork = host.fork(id, 1).expect("fork")[0];
        assert!(host.write_file(id, b"/own", b"second"));
        let both = host.charged_heap(id).expect("live");
        assert!(host.kill(fork));
        leave(&mut host, id, 0);
        host.write_file(id, b"/new", b"x"); // it looks for room
        let after = host.charged_heap(id).expect("live");
        assert!(after < both, "placed {placed}: {one} {both} {after}");
        (one, both, after)
    });
    assert_eq!(counts[0], counts[1]);
}

const UNREAD: usize = 8 << 10;

/// A cell whose input from the host holds [`UNREAD`] bytes.
fn with_unread_input(host: &mut Host) -> u32 {
    let mut files = rhizo_fs::Fs::new();
    files.host_input().expect("standard input");
    let id = host.spawn_with_files(test_image("idle"), &[b"idle"], files, true, false);
    let id = id.expect("spawn");
    assert_eq!(host.input(id, Some(&[7; UNREAD])), Some(Ok(())));
    id
}

/// Bytes more the last copy of a template that ended before counts, `full` if
/// it was at its limit, once the host wrote to its input. The `other` copy did
/// something before.
fn input_copied(full: bool, other: fn(&mut Host, u32)) -> i64 {
    let mut host = Host::new();
    let template = with_unread_input(&mut host);
    assert!(host.freeze(template));
    assert_eq!(host.publish(template, false), Ok(()));
    let quota = |memory| Quota {
        memory,
        sockets: 0,
        ..Quota::DEFAULT
    };
    let [a, b] = [0; 2].map(|_| {
        let id = (host.spawn_from_template(template, true, true)).expect("copy");
        elsewhere(&mut host, id);
        assert!(host.set_limits(id, quota(4 * MIB), 0));
        assert!(host.write_file(id, b"/new", b"x"), "tables of its own");
        id
    });
    assert!(host.drop_template(template));
    other(&mut host, b);
    if full {
        let used = host.charged_frames(a).expect("live");
        assert!(host.set_limits(a, quota(used * FRAME_SIZE), 0));
    }
    let count = host.charged_heap(a).expect("live");
    assert_eq!(host.input(a, Some(b"x")), Some(Ok(())));
    let more = host.charged_heap(a).expect("live") as i64 - count as i64;
    host.kill(b);
    assert!(host.kill(a));
    more
}

/// What a template and its copies are to each other: only `InOneDomain` are
/// they not in two domains.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shared {
    Published,
    Withdrawn,
    Not,
    InOneDomain,
}

/// One round of [`template_dropped_under_two_domains`].
fn a_template_ends_before_its_copies(how: Shared) {
    let mut host = Host::new();
    let template = spawn(&mut host, "scoped", &[b"write", b"1", b"/data"]);
    until_asleep_with(&mut host, template, b"ready\n");
    assert!(host.write_file(template, b"/data", &alloc::vec![7; 1 << 20]));
    assert!(host.freeze(template));
    if matches!(how, Shared::Published | Shared::Withdrawn) {
        assert_eq!(host.publish(template, false), Ok(()));
    }
    let [a, b] = [0; 2].map(|_| {
        let id = host
            .spawn_from_template(template, true, true)
            .expect("copy");
        match how {
            Shared::InOneDomain => id,
            _ => elsewhere(&mut host, id),
        }
    });
    let one = host.domain(a) == host.domain(b);
    assert_eq!(one, how == Shared::InOneDomain);
    assert!(how != Shared::Withdrawn || host.withdraw(template));
    assert!(host.drop_template(template));
    assert!(host.kill(b), "b ends before a writes");
    let free = memory::free_bytes();
    until_asleep_with(&mut host, a, b"written\n");
    let copied = free.saturating_sub(memory::free_bytes());
    // Of its memory and its file.
    let least = match how {
        Shared::Published | Shared::Withdrawn => 2 * MIB,
        Shared::Not => MIB, // its memory is a copy already
        Shared::InOneDomain => 0,
    };
    assert!(
        (least..least + NOISE).contains(&copied),
        "{how:?}: writes copied {copied} bytes"
    );
    assert!(host.wake(a));
    host.run(|h| h.finished(a).is_some());
    assert_eq!(ended(&host, a), (Ending::Exit(0), "written\n".into()));
}

/// A copy a cell of another domain asked for is one more of them: it writes
/// to its file as the copies the host placed do.
fn a_template_a_cell_copied_ends() {
    let mut host = Host::new();
    let args: &[&[u8]] = &[b"write", b"1", b"/data", b"wait"];
    let template = spawn(&mut host, "scoped", args);
    until_asleep_with(&mut host, template, b"ready\n");
    assert!(host.write_file(template, b"/data", &alloc::vec![7; 1 << 20]));
    assert!(host.freeze(template));
    let asker = spawn(&mut host, "asker", &[b"kinds"]);
    let quota = Quota {
        memory: 48 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, quota, 4));
    host.grant_kernel(asker, rhizo_control::cell::kernel::ALL)
        .expect("kernel endpoint");
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    host.run(|h| {
        let said = h.output(asker).unwrap_or(b"");
        said.windows(11).any(|w| w == b"template 0 ")
    });
    let copy = host.tree().iter().find(|n| n.label().as_bytes() == b"t");
    let copy = copy.expect("a copy").id();
    assert_ne!(host.domain(copy), host.domain(template));
    assert!(host.drop_template(template));
    // The asker's other children: once the copy wrote it all, the next cell
    // to end gives the template's file back.
    host.run(|h| h.tree().children(asker).all(|c| c == copy));
    let free = memory::free_bytes();
    assert!(host.write_file(copy, b"/go", b""));
    host.run(|h| h.output(copy) == Some(b"written\n"));
    let copied = free.saturating_sub(memory::free_bytes());
    assert!(copied >= MIB, "every write copied: {copied} bytes");
}

/// How copies of a template go from their parent to domains of their own.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Promoted {
    /// The host moves them, then their parent ends.
    Moved,
    AtTheEnd,
    /// At an end that goes over its cells in parts.
    ByParts,
}

/// Copies promoted to domains of their own are more of them, however they
/// went, and whether the template ended with their parent or later.
fn a_template_whose_copies_were_promoted_ends() {
    promoted_copies_write(Promoted::ByParts, true); // what the kernel keeps from then on
    let before = memory_balance();
    for how in [Promoted::Moved, Promoted::AtTheEnd, Promoted::ByParts] {
        for with_parent in [false, true] {
            let copied = promoted_copies_write(how, with_parent);
            assert!(
                (MIB..MIB + NOISE).contains(&copied),
                "{how:?}, with its parent {with_parent}: writes copied {copied} bytes"
            );
            assert_eq!(memory_balance(), before, "gone with its last copy");
        }
    }
}

/// What a cell's writes to a file of 1 MiB copied: one of two copies of a
/// template both promoted, the other ended since.
fn promoted_copies_write(how: Promoted, with_parent: bool) -> u64 {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    if how == Promoted::ByParts {
        host.end_by_parts();
    }
    let place = |host: &mut Host, id, parent, mib, on_parent_end| {
        let limits = Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: mib as u32,
            cells: mib as u32 - 1,
        };
        let spec = Spec {
            limits,
            on_parent_end,
            ..Spec::default()
        };
        host.place(id, parent, spec, 0).expect("placed");
    };
    let (cascade, promote) = (OnParentEnd::Cascade, OnParentEnd::Promote);
    let [top, parent] = [0; 2].map(|_| spawn(&mut host, "idle", &[]));
    place(&mut host, top, HOST, 64, cascade);
    place(&mut host, parent, top, 40, cascade);
    let args: &[&[u8]] = &[b"write", b"1", b"/data", b"wait"];
    let template = spawn(&mut host, "scoped", args);
    until_asleep_with(&mut host, template, b"ready\n");
    assert!(host.write_file(template, b"/data", &alloc::vec![7; 1 << 20]));
    let above = if with_parent { parent } else { top };
    place(&mut host, template, above, 4, cascade);
    assert!(host.freeze(template));
    let [a, b] = [0; 2].map(|_| {
        let id = host
            .spawn_from_template(template, true, true)
            .expect("copy");
        place(&mut host, id, parent, 4, promote);
        id
    });
    if how == Promoted::ByParts {
        walks::place_many(&mut host, parent);
    }
    if how == Promoted::Moved {
        for id in [a, b] {
            host.reparent(id, HOST, Actor::Host).expect("moved");
        }
    }
    assert!(host.kill(parent));
    while host.go_on_walks().is_some() {
        host.step();
    }
    assert!(host.domain(a) != host.domain(b) && host.domain(a) != host.domain(top));
    assert_eq!(host.drop_template(template), !with_parent);
    assert!(host.kill(b), "b ends before a writes");
    let free = memory::free_bytes();
    assert!(host.write_file(a, b"/go", b""));
    host.run(|h| h.output(a) == Some(b"written\n"));
    free.saturating_sub(memory::free_bytes())
}

/// A cell and its fork, both promoted at their parent's end, at once or in
/// parts, share no block of the file they shared, and write it in place: a
/// template they came from that is gone holds none of it. What a template
/// there holds, one frozen from another fork, neither copies until it writes.
fn promoted_cells_have_files_of_their_own() {
    own_files_written(true, Origin::Gone); // what the kernel keeps from then on
    let before = memory_balance();
    for by_parts in [false, true] {
        for origin in [Origin::None, Origin::Gone, Origin::Fork] {
            let copied = own_files_written(by_parts, origin);
            let each = if origin == Origin::Fork { MIB } else { 0 };
            assert!(
                (copied.iter()).all(|c| (each..each + NOISE).contains(c)),
                "by parts {by_parts}, template {origin:?}: writes copied {copied:?} bytes"
            );
            assert_eq!(memory_balance(), before);
        }
    }
}

/// The template whose blocks two cells about to be promoted have.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Origin {
    None,
    /// The one they are copies of, dropped before.
    Gone,
    /// One made of a fork of them, which outlives the move.
    Fork,
}

/// What the writes of two such cells to a file of 1 MiB copied.
fn own_files_written(by_parts: bool, origin: Origin) -> [u64; 2] {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let parent = walks::root_for_many(&mut host);
    let args: &[&[u8]] = &[b"write", b"1", b"/data", b"wait"];
    let mut a = spawn(&mut host, "scoped", args);
    until_asleep_with(&mut host, a, b"ready\n");
    assert!(host.write_file(a, b"/data", &alloc::vec![7; 1 << 20]));
    if origin == Origin::Gone {
        assert!(host.freeze(a));
        let copy = host.spawn_from_template(a, true, true).expect("copy");
        assert!(host.drop_template(a));
        a = copy;
    }
    walks::place_kept(&mut host, a, parent, walks::limits(6, 0));
    let b = host.fork(a, 1).expect("fork")[0];
    let template = (origin == Origin::Fork).then(|| host.fork(a, 1).expect("fork")[0]);
    if let Some(id) = template {
        assert!(host.freeze(id));
        assert!(host.write_file(a, b"/own", b"x")); // or it has nothing to look at
    }
    let ns = WALK_NS.load(Ordering::Relaxed);
    if by_parts {
        walks::place_many(&mut host, parent);
        WALK_NS.store(0, Ordering::Relaxed); // a block or a cell a part
    }
    assert!(host.kill(parent));
    let places = places_stopped_at(&mut host);
    WALK_NS.store(ns, Ordering::Relaxed);
    assert!(
        !by_parts || origin == Origin::Fork || places.len() >= 256,
        "stopped at {places:?}"
    );
    assert_ne!(host.domain(a), host.domain(b));
    if let Some(id) = template {
        assert!(host.drop_template(id));
    }
    [a, b].map(|id| {
        let free = memory::free_bytes();
        assert!(host.write_file(id, b"/go", b""));
        if origin != Origin::Gone {
            host.wake(id); // a template's copy woke already
        }
        host.run(|h| {
            assert!(h.finished(id).is_none(), "{:?}", ended(h, id));
            h.output(id).is_some_and(|o| o.ends_with(b"written\n"))
        });
        free.saturating_sub(memory::free_bytes())
    })
}

/// Goes on with the open walks to the end; the places in files its parts
/// stopped at. The last stays once a cell is done, and counts once.
fn places_stopped_at(host: &mut Host) -> Vec<(u32, usize)> {
    let mut places = Vec::new();
    while host.go_on_walks().is_some() {
        host.step();
        places.extend(host.copying_files());
    }
    places.dedup();
    places
}

/// The search for what to copy stops too: among 512 blocks of a promoted
/// cell's file that a template has, after 256 that nobody else has.
fn the_search_for_what_to_copy_stops() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let parent = walks::root_for_many(&mut host);
    let args: &[&[u8]] = &[b"write", b"1", b"/data", b"wait"];
    let a = spawn(&mut host, "scoped", args);
    until_asleep_with(&mut host, a, b"ready\n");
    assert!(host.write_file(a, b"/data", &alloc::vec![7; 3 << 20]));
    walks::place_kept(&mut host, a, parent, walks::limits(8, 0));
    let template = host.fork(a, 1).expect("fork")[0];
    assert!(host.freeze(template));
    assert!(host.write_file(a, b"/go", b""));
    host.wake(a);
    until_asleep_with(&mut host, a, b"ready\nwritten\n");
    walks::place_many(&mut host, parent);
    let ns = WALK_NS.swap(0, Ordering::Relaxed);
    assert!(host.kill(parent));
    let places = places_stopped_at(&mut host);
    WALK_NS.store(ns, Ordering::Relaxed);
    let among = places.iter().filter(|p| p.0 == a && p.1 > 256).count();
    assert!(among >= 8, "stopped at {places:?}");
}

/// Copies of a template that are kept at their parent's end count then what
/// they did before: one that changed nothing, one that wrote over a file (its
/// record and tables), and one that made another (its directory's names too).
/// No other directory is copied. The template ends, and they read it all.
fn kept_copies_count_only_what_they_changed() {
    const DIRS: usize = 40;
    let path = |dir: usize, n: usize| alloc::format!("/dir{dir}/a file {n}");
    for (by_parts, below) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut host = Host::new();
        host.look_every(Some(1_000_000)); // cells that stop wake nobody
        let parent = walks::root_for_many(&mut host);
        let template = with_unread_input(&mut host);
        for (dir, n) in (0..DIRS).flat_map(|dir| (0..20).map(move |n| (dir, n))) {
            assert!(host.write_file(template, path(dir, n).as_bytes(), b"template's"));
        }
        let spec = Spec {
            limits: walks::limits(6, 0),
            ..Spec::default()
        };
        if below {
            host.place(template, parent, spec.clone(), 0)
                .expect("placed");
        }
        assert!(host.freeze(template));
        let copies = [0; 3].map(|_| {
            let id = (host.spawn_from_template(template, true, true)).expect("copy");
            let spec = Spec {
                on_parent_end: OnParentEnd::Promote,
                ..spec.clone()
            };
            host.place(id, parent, spec, 0).expect("placed");
            id
        });
        let [_, wrote, made] = copies;
        assert!(host.write_file(wrote, path(3, 3).as_bytes(), b"its own"));
        assert!(host.write_file(made, b"/dir5/new", b"its own"));
        let before = copies.map(|id| host.charged_heap(id).expect("live"));
        assert!(before[0] < before[1] && before[1] < before[2], "{before:?}");
        if by_parts {
            walks::place_many(&mut host, parent);
        }
        assert!(host.kill(parent));
        walks::go_on(&mut host, |_| false);
        let after = copies.map(|id| host.charged_heap(id).expect("kept"));
        assert_eq!(after, before, "by parts {by_parts}, below {below}");
        assert_eq!(host.drop_template(template), !below);
        for (at, &id) in copies.iter().enumerate() {
            for (dir, n) in (0..DIRS).flat_map(|dir| (0..20).map(move |n| (dir, n))) {
                let own = at == 1 && (dir, n) == (3, 3);
                let text = if own { &b"its own"[..] } else { b"template's" };
                let read = host.read_file(id, path(dir, n).as_bytes());
                assert_eq!(read, Some(Ok(text.to_vec())), "copy {at}: {dir}, {n}");
            }
            // A directory it did not change counts when it does.
            let names = (0..20).map(|n| path(9, n).len() as u64).sum::<u64>();
            assert!(host.write_file(id, b"/dir9/new", b"x"));
            let now = host.charged_heap(id).expect("live");
            assert!(now > after[at] + names, "copy {at}: {now}");
            assert!(host.kill(id), "the others have it all");
        }
    }
}

/// Two copies of a template with a limit, which changed nothing, share what is
/// set aside for its blocks. Kept at their parent's end, in domains of their
/// own, each has its part alone: what one writes takes nothing of the other's.
fn kept_copies_that_changed_nothing_part_their_counts() {
    const BLOCKS: u64 = 64;
    for by_parts in [false, true] {
        let mut host = Host::new();
        host.look_every(Some(1_000_000)); // cells that stop wake nobody
        let parent = walks::root_for_many(&mut host);
        let template = spawn(&mut host, "idle", &[]);
        let data = alloc::vec![7; (BLOCKS * FRAME_SIZE) as usize];
        assert!(host.write_file(template, b"/data", &data));
        let spec = Spec {
            limits: walks::limits(6, 0),
            on_parent_end: OnParentEnd::Promote,
            ..Spec::default()
        };
        host.place(template, parent, spec.clone(), 0)
            .expect("placed");
        assert!(host.freeze(template));
        let copies = [0; 2].map(|_| {
            let id = (host.spawn_from_template(template, true, true)).expect("copy");
            host.place(id, parent, spec.clone(), 0).expect("placed");
            id
        });
        let [a, b] = copies.map(|id| host.file_pot(id).expect("shares it"));
        assert_eq!(a, b, "one for both");
        let counted = copies.map(|id| host.counted_frames(id).expect("live"));
        if by_parts {
            walks::place_many(&mut host, parent);
        }
        assert!(host.kill(parent));
        walks::go_on(&mut host, |_| false);
        assert_ne!(host.domain(copies[0]), host.domain(copies[1]));
        let [a, b] = copies.map(|id| host.file_pot(id).expect("the template's blocks"));
        assert_ne!(a.0, b.0, "by parts {by_parts}: still one for both");
        assert!(a.1 >= BLOCKS && a.1 == b.1, "{a:?} {b:?}");
        let now = copies.map(|id| host.counted_frames(id).expect("kept"));
        assert_eq!(now, counted, "by parts {by_parts}");
        assert!(host.write_file(copies[0], b"/data", b"its own"));
        let wrote = host.file_pot(copies[0]).map_or(0, |pot| pot.1);
        assert!(wrote <= a.1 - BLOCKS, "{wrote} of {}", a.1);
        assert_eq!(host.file_pot(copies[1]), Some(b), "by parts {by_parts}");
        for id in copies {
            assert!(host.kill(id));
        }
    }
}

/// A cell at its limit, and its fork, are kept at their parent's end. The fork
/// counts its tables and their names then, which it had not, past its limit.
fn promoted_cells_at_their_limit_are_kept() {
    for by_parts in [false, true] {
        let mut host = Host::new();
        host.look_every(Some(1_000_000)); // cells that stop wake nobody
        let parent = walks::root_for_many(&mut host);
        let a = spawn(&mut host, "idle", &[]);
        assert!(host.write_file(a, b"/data", &alloc::vec![7; 1 << 20]));
        for n in 0..200 {
            let path = alloc::format!("/a file with a long name, to count {n}");
            assert!(host.write_file(a, path.as_bytes(), b""));
        }
        walks::place_kept(&mut host, a, parent, walks::limits(6, 0));
        let b = host.fork(a, 1).expect("fork")[0];
        for id in [a, b] {
            let used = host.counted_frames(id).expect("live");
            let quota = Quota {
                memory: used * FRAME_SIZE,
                sockets: 0,
                ..Quota::DEFAULT
            };
            assert!(host.set_limits(id, quota, 0), "all it holds");
        }
        if by_parts {
            walks::place_many(&mut host, parent);
        }
        crate::audit::forget();
        let heap = host.charged_heap(b).expect("live");
        let more = host.uncounted_files(b).expect("live");
        assert!(more > 200 * 40, "{more}");
        assert!(host.kill(parent));
        walks::go_on(&mut host, |_| false);
        assert_eq!(walks::told_unkept(), [], "by parts {by_parts}");
        assert_ne!(host.domain(a), host.domain(b));
        // But for the directories every cell starts with, which stay shared.
        let new = spawn(&mut host, "idle", &[]);
        let [left, new] = [b, new].map(|id| host.uncounted_files(id).expect("live"));
        assert!(left > 0 && left < new, "{left} of {new}");
        let now = host.charged_heap(b);
        assert_eq!(now, Some(heap + more - left), "by parts {by_parts}");
        for id in [a, b] {
            assert!(host.finished(id).is_none() && host.kill(id));
        }
    }
}

/// Between two parts of the copies of a promoted cell's files, its fork
/// writes the file: the cell keeps the bytes of before. Killed there, it
/// gives back all it took.
fn a_promoted_cell_is_written_beside_and_killed_half_way() {
    half_way(true); // what the kernel keeps from then on
    let before = memory_balance();
    for killed in [false, true] {
        half_way(killed);
        assert_eq!(memory_balance(), before, "killed {killed}");
    }
}

fn half_way(killed: bool) {
    const SIZE: usize = 1 << 20;
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let parent = walks::root_for_many(&mut host);
    let a = spawn(&mut host, "idle", &[]);
    assert!(host.write_file(a, b"/data", &alloc::vec![7; SIZE]));
    walks::place_kept(&mut host, a, parent, walks::limits(6, 0));
    let b = host.fork(a, 1).expect("fork")[0];
    walks::place_many(&mut host, parent);
    let ns = WALK_NS.swap(0, Ordering::Relaxed); // a block or a cell a part
    assert!(host.kill(parent));
    walks::go_on(&mut host, |h| {
        h.copying_files().is_some_and(|(_, block)| block >= 100)
    });
    let (id, _) = host.copying_files().expect("half way");
    let other = if id == a { b } else { a };
    assert!(host.write_file(other, b"/data", &alloc::vec![9; SIZE]));
    if killed {
        assert!(host.kill(id));
    }
    walks::go_on(&mut host, |_| false);
    WALK_NS.store(ns, Ordering::Relaxed);
    let is = |h: &mut Host, id, byte| {
        let file = h.read_file(id, b"/data").expect("live").expect("there");
        file.len() == SIZE && file.iter().all(|&b| b == byte)
    };
    assert!(is(&mut host, other, 9), "what it wrote");
    match killed {
        true => assert!(host.finished(id).is_some()),
        false => assert!(is(&mut host, id, 7), "as it was"),
    }
    for id in [a, b] {
        assert!(host.finished(id).is_some() || host.kill(id));
    }
}

/// How a fork comes to another domain than its source's.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Move {
    /// The host places it, just made.
    Placed,
    /// The host moves it and a cell below it.
    Moved,
    /// Its parent, which is its source's too, makes it a root.
    Promoted,
}

/// A fork in another domain than its source shares no block with it: neither
/// copies what it writes.
fn moved_cells_have_files_of_their_own() {
    moved_files_written(Move::Moved); // what the kernel keeps from then on
    let before = memory_balance();
    for way in [Move::Placed, Move::Moved, Move::Promoted] {
        let copied = moved_files_written(way);
        assert!(
            copied.iter().all(|&c| c < NOISE),
            "{way:?}: writes copied {copied:?} bytes"
        );
        assert_eq!(memory_balance(), before, "{way:?}");
    }
}

/// What the writes of a cell and of its fork, in another domain by now, to a
/// file of 1 MiB copied.
fn moved_files_written(way: Move) -> [u64; 2] {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let args: &[&[u8]] = &[b"write", b"1", b"/data", b"wait"];
    let a = spawn(&mut host, "scoped", args);
    until_asleep_with(&mut host, a, b"ready\n");
    assert!(host.write_file(a, b"/data", &alloc::vec![7; 1 << 20]));
    let spec = |mib, cells| Spec {
        limits: walks::limits(mib, cells),
        ..Spec::default()
    };
    let [here, there] = [0; 2].map(|_| spawn(&mut host, "idle", &[]));
    for id in [here, there] {
        host.place(id, HOST, spec(36, 8), 0).expect("placed");
    }
    let b = if way == Move::Placed {
        host.fork(a, 1).expect("fork")[0]
    } else {
        host.adopt(a, here, spec(16, 2), Actor::Host)
            .expect("placed");
        host.fork(a, 1).expect("fork")[0]
    };
    match way {
        Move::Placed => host.place(b, there, spec(6, 0), 0).expect("placed"),
        Move::Moved => {
            let below = spawn(&mut host, "idle", &[]);
            host.adopt(below, b, spec(2, 0), Actor::Host)
                .expect("placed");
            host.reparent(b, there, Actor::Host).expect("moved");
        }
        Move::Promoted => {
            let by = host.tree().get(b).expect("there").parent();
            host.reparent(b, HOST, Actor::Cell(by)).expect("promoted");
        }
    }
    assert_ne!(host.domain(a), host.domain(b));
    [a, b].map(|id| {
        let free = memory::free_bytes();
        assert!(host.write_file(id, b"/go", b""));
        host.wake(id);
        host.run(|h| {
            assert!(h.finished(id).is_none(), "{:?}", ended(h, id));
            (h.output(id)).is_some_and(|o| o.ends_with(b"written\n"))
        });
        free.saturating_sub(memory::free_bytes())
    })
}

/// A new cell, and a copy of a template, that changed no file copy nothing of
/// them in another domain, and count no more for them.
fn a_copy_that_changed_no_file_is_placed_as_it_is() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let template = spawn(&mut host, "idle", &[]);
    for n in 0..100 {
        assert!(host.write_file(template, alloc::format!("/{n}").as_bytes(), b"x"));
    }
    assert!(host.freeze(template));
    let copy = host
        .spawn_from_template(template, true, true)
        .expect("copy");
    let new = spawn(&mut host, "idle", &[]);
    for id in [new, copy] {
        let heap = host.charged_heap(id);
        host.place(id, HOST, Spec::default(), 0).expect("placed");
        assert_eq!(host.charged_heap(id), heap);
        assert_eq!(host.files_shared(id), Some(true));
    }
}

/// Such a copy, placed in another domain before its template ends or after,
/// reads every file and directory as the template had them.
fn a_placed_copy_outlives_its_template() {
    for ended in [false, true] {
        let mut host = Host::new();
        let template = spawn(&mut host, "idle", &[]);
        let path = |n: u32| alloc::format!("/{}/{n}", n % 7);
        let text = |n: u32| alloc::vec![n as u8; 50 * n as usize];
        for n in 0..100 {
            assert!(host.write_file(template, path(n).as_bytes(), &text(n)));
        }
        assert!(host.freeze(template));
        assert_eq!(host.publish(template, false), Ok(()));
        let [stays, id] =
            [0; 2].map(|_| (host.spawn_from_template(template, true, true)).expect("copy"));
        assert!(!ended || host.drop_template(template));
        let heap = host.charged_heap(id);
        host.place(id, HOST, Spec::default(), 0).expect("placed");
        assert_eq!(host.charged_heap(id), heap, "ended {ended}: it copied");
        assert!(ended || host.drop_template(template));
        assert!(host.write_file(stays, path(1).as_bytes(), b"another's"));
        assert!(host.kill(stays));
        for n in 0..100 {
            let read = host.read_file(id, path(n).as_bytes());
            assert_eq!(read, Some(Ok(text(n))), "ended {ended}: {n}");
        }
        assert!(host.write_file(id, b"/1/new", b"x"));
        assert_eq!(host.read_file(id, path(8).as_bytes()), Some(Ok(text(8))));
    }
}

/// A fork without a limit whose files have no room for copies is refused its
/// new place before one is made, and is what it was.
fn a_cell_whose_files_do_not_fit_stays_where_it_is() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let [a, hog] = [0; 2].map(|_| spawn(&mut host, "idle", &[]));
    for path in [b"/a", b"/b", b"/c"] {
        assert!(host.write_file(a, path, &alloc::vec![7; 8 << 20]));
    }
    let b = host.fork(a, 1).expect("fork")[0];
    let quota = Quota {
        memory: memory::free_for_cells() * FRAME_SIZE - 12 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(hog, quota, 0));
    let (domain, free) = (host.domain(b), memory::free_bytes());
    let placed = host.place(b, HOST, Spec::default(), 0);
    assert_eq!(placed, Err(rhizo_cap::Error::NoMemory));
    assert_eq!(host.domain(b), domain);
    let copied = free.saturating_sub(memory::free_bytes());
    assert!(copied < MIB, "copied {copied} bytes");
    assert!(host.kill(hog));
    host.place(b, HOST, Spec::default(), 0).expect("placed");
    let file = host.read_file(b, b"/c").expect("live").expect("there");
    assert!(file.len() == 8 << 20 && file.iter().all(|&b| b == 7));
}

/// A subtree whose top has copies of its files by the time the cell below it
/// finds no memory for a directory's stays where it is, with its limits; the
/// copies count for the top, and go with it. With memory it moves.
fn a_subtree_refused_at_its_second_cell_stays_whole() {
    refused_at_the_second(true); // what the kernel keeps from then on
    let before = memory_balance();
    for moves in [false, true] {
        refused_at_the_second(moves);
        assert_eq!(memory_balance(), before, "moved then: {moves}");
    }
}

fn refused_at_the_second(moves: bool) {
    let mut host = Host::new();
    host.look_every(Some(1_000_000)); // cells that stop wake nobody
    let spec = |mib, cells| Spec {
        limits: walks::limits(mib, cells),
        ..Spec::default()
    };
    let [here, there, top, below, hog] = [0; 5].map(|_| spawn(&mut host, "idle", &[]));
    host.place(here, HOST, spec(50, 8), 0).expect("placed");
    host.place(there, HOST, spec(24, 4), 0).expect("placed");
    assert!(host.write_file(top, b"/data", &alloc::vec![7; 1 << 20]));
    for n in 0..8000 {
        let path = alloc::format!("/a name long enough to take memory in a directory {n}");
        assert!(host.write_file(below, path.as_bytes(), b""));
    }
    host.adopt(top, here, spec(20, 2), Actor::Host)
        .expect("placed");
    // Its fork stays behind, and that of the cell below it goes along.
    host.fork(top, 1).expect("fork");
    host.adopt(below, top, spec(8, 0), Actor::Host)
        .expect("placed");
    let fork = host.fork(below, 1).expect("fork")[0];
    // Room for their pages' tables only: the kernel's memory is to hold the
    // copy of a directory.
    for id in [below, fork] {
        let quota = Quota {
            memory: (host.counted_frames(id).expect("live") + 8) * FRAME_SIZE,
            sockets: 0,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(id, quota, 0));
    }
    let shape = |h: &Host| -> Vec<_> {
        let of = |id| {
            let n = h.tree().get(id).expect("there");
            (n.parent(), n.limits(), h.domain(id))
        };
        [here, top, below].map(of).to_vec()
    };
    let was = shape(&host);
    let counted = host.counted_frames(top).expect("live");
    crate::cell::drop_images(); // free memory with no image kept loaded
    let quota = Quota {
        memory: (memory::free_for_cells() - 48) * FRAME_SIZE,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(hog, quota, 0));
    let shared = |h: &mut Host, id| h.files_shared(id).expect("live");
    assert!(shared(&mut host, top) && shared(&mut host, below));
    let moved = host.reparent(top, there, Actor::Host);
    assert_eq!(moved, Err(rhizo_cap::Error::NoMemory));
    assert!(!shared(&mut host, top), "the first has its own");
    assert!(shared(&mut host, below), "the second was refused");
    assert_eq!(shape(&host), was);
    // Its file counted already; its tables' names do now, as at a write.
    let counts = host.counted_frames(top).expect("live");
    assert!(
        (counted..counted + 8).contains(&counts),
        "{counted}, {counts}"
    );
    if moves {
        assert!(host.kill(hog));
        host.reparent(top, there, Actor::Host).expect("moved");
        assert_eq!(host.domain(top), host.domain(there));
        assert_eq!(host.domain(top), host.domain(below));
    }
    for id in [top, there, here] {
        assert!(host.kill(id));
    }
    assert!(moves || host.kill(hog));
    assert!(host.tree().is_empty());
}

/// Spec `isolation`, "A template with a limit ends": what is set aside and
/// what is free when it is dropped are what they are for one no copy of which
/// ever went to another domain, however much of its file the copies that live
/// wrote.
fn a_template_with_a_limit_ends_with_its_files_held() {
    ends_with_a_limit(true, 2, 1); // what the kernel keeps from then on
    let before = (memory::RESERVE.frames(), memory_balance());
    for (wrote, idle) in [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)] {
        let [held, not] = [true, false].map(|out| ends_with_a_limit(out, wrote, idle));
        // The list of what is held takes a frame or two.
        let list = not[1] - held[1];
        assert!(
            held[0] == not[0] && (0..=2).contains(&list),
            "{wrote} copies wrote half, {idle} nothing: {held:?}, not {not:?}"
        );
        let after = (memory::RESERVE.frames(), memory_balance());
        assert_eq!(after, before, "all came back");
    }
}

/// The frames more set aside, and free, when a template of 8 MiB with a file
/// of 2 MiB is dropped, `wrote` copies of which wrote half of the file and
/// `idle` nothing. One more ended before, in another domain if `out`.
fn ends_with_a_limit(out: bool, wrote: usize, idle: usize) -> [i64; 2] {
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 48 * MIB,
        sockets: 128,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 8));
    let template = spawn(&mut host, "scoped", &[b"write", b"1", b"/data"]);
    until_asleep_with(&mut host, template, b"ready\n");
    assert!(host.write_file(template, b"/data", &alloc::vec![7; 2 << 20]));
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
    let placed = host.adopt(template, parent, spec, Actor::Host);
    placed.expect("placed");
    assert!(host.freeze(template));
    let copy = |host: &mut Host| {
        host.spawn_from_template(template, true, true)
            .expect("copy")
    };
    let gone = copy(&mut host);
    if out {
        elsewhere(&mut host, gone);
    }
    assert!(host.kill(gone));
    for _ in 0..wrote {
        let id = copy(&mut host);
        until_asleep_with(&mut host, id, b"written\n");
    }
    for _ in 0..idle {
        copy(&mut host); // it runs no more
    }
    let now = || [memory::RESERVE.frames(), memory::free_bytes() / FRAME_SIZE];
    let was = now();
    assert!(host.drop_template(template));
    let is = now();
    [0, 1].map(|i| is[i] as i64 - was[i] as i64)
}

/// Spec `fork`: a page two page tables share is marked copy-on-write in both.
/// A published template that moves takes tables of its own and keeps its pages,
/// however it moves; a copy that stays and one made later both run as before.
fn a_moved_template_keeps_its_pages() {
    for way in ["host", "asked", "ended", "ended in parts"] {
        let mut host = Host::new();
        let template = writer_template(&mut host, b"2");
        let top = walks::root_for_many(&mut host);
        let parent = spawn(&mut host, "idle", &[]);
        walks::place_kept(&mut host, parent, top, walks::limits(48, 40));
        if way == "ended in parts" {
            walks::place_many(&mut host, parent);
        }
        walks::place_kept(&mut host, template, parent, walks::limits(6, 0));
        assert_eq!(host.publish(template, false), Ok(()));
        let copy = |host: &mut Host| host.spawn_from_template(template, true, true);
        let stays = copy(&mut host).expect("a copy");
        (host.reparent(stays, top, Actor::Host)).expect("in its domain");
        match way {
            "host" => (host.reparent(template, HOST, Actor::Host)).expect("moved"),
            "asked" => (host.reparent(template, HOST, Actor::Cell(parent))).expect("moved"),
            _ => assert!(host.kill(parent)),
        }
        walks::go_on(&mut host, |_| false);
        assert_ne!(host.domain(template), host.domain(top), "{way}: moved");
        assert_eq!(host.domain(stays), host.domain(top), "{way}: stays");
        until_asleep_with(&mut host, stays, b"written\n");
        let later = copy(&mut host).expect("a copy");
        until_asleep_with(&mut host, later, b"written\n");
        for id in [later, top] {
            host.kill_tree(id, Actor::Host).expect("ended");
        }
        assert!(host.drop_template(template));
    }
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

/// A parent with a cell under it that has two children sharing 2 MiB, which
/// a third, suspended, holds too: (parent, the cell, the two, the snapshot).
fn sharing_subtree(host: &mut Host) -> (u32, u32, [u32; 2], Snapshot) {
    let parent = spawn(host, "idle", &[]);
    let quota = |mib| Quota {
        memory: mib * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota(24), 8));
    let spec = |mib, cells| Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: 1 << 40,
            sockets: 4 * (cells + 1),
            cells,
        },
        ..Spec::default()
    };
    let top = spawn(host, "idle", &[]);
    host.adopt(top, parent, spec(16, 3), Actor::Host)
        .expect("placed");
    let source = spawn(host, "scoped", &[b"write", b"2"]);
    let child = Spec {
        limits: Limits {
            cpu_ns: 1 << 36,
            ..spec(4, 0).limits
        },
        ..Spec::default()
    };
    host.adopt(source, top, child, Actor::Host).expect("placed");
    until_asleep_with(host, source, b"ready\n");
    let copies = host.fork(source, 2).expect("fork");
    let third = host.suspend(copies[1]).expect("suspended");
    let pair = [source, copies[0]];
    let frames = pair.map(|id| host.frame_of(id, MMAP_BASE));
    assert_eq!(frames[0], frames[1], "shared copy-on-write");
    (parent, top, pair, third)
}

/// Limits `id` to `frames` frames more than it counts, or fewer.
fn leave(host: &mut Host, id: u32, frames: i64) {
    let used = host.charged_frames(id).expect("live");
    let quota = Quota {
        memory: used.saturating_add_signed(frames) * FRAME_SIZE,
        cpu_ns: 1 << 36,
        sockets: 4,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, 0));
}

/// Spec `cell-hierarchy`, "Refused before it copies": a subtree one of whose
/// cells cannot hold its copies, and one while less is free than a copy takes.
fn a_move_refused_copies_nothing() {
    let mut host = Host::new();
    let (parent, top, pair, third) = sharing_subtree(&mut host);
    let page = |h: &mut Host| pair.map(|id| h.frame_of(id, MMAP_BASE));
    let shared = page(&mut host);
    let copied = COPIED.load(Ordering::Relaxed);
    let refused = |h: &mut Host, why| {
        let aside = memory::RESERVE.frames();
        let moved = h.reparent(top, HOST, Actor::Cell(parent));
        assert_eq!(moved, Err(TreeError::NoMemory), "{why}");
        assert_eq!(COPIED.load(Ordering::Relaxed), copied, "{why}");
        assert_eq!(page(h), shared, "{why}");
        assert_eq!(memory::RESERVE.frames(), aside, "{why}");
    };
    leave(&mut host, pair[1], -64);
    refused(&mut host, "the second's limit");
    for id in pair {
        leave(&mut host, id, 16);
    }
    let mut held = Vec::new();
    // The same free memory, whatever ran before.
    crate::cell::drop_images();
    crate::heap::trim();
    while memory::free_for_cells() > MIB / FRAME_SIZE {
        held.push(memory::alloc_for_cell(1).expect("free"));
    }
    refused(&mut host, "memory for neither");
    for frame in held {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
    let moved = host.reparent(top, HOST, Actor::Cell(parent));
    assert_eq!(moved, Ok(()), "with memory");
    let own = page(&mut host);
    assert!(own[0] != own[1] && COPIED.load(Ordering::Relaxed) > copied);
    drop(third);
    for id in [top, parent] {
        host.kill_tree(id, Actor::Host).expect("ended");
    }
}

/// A parent, and a cell under it with a template and 8 copies of it, which
/// share 2 MiB among them: (parent, the cell, the template, the copies).
pub(super) fn template_family(host: &mut Host) -> (u32, u32, u32, Vec<u32>) {
    let parent = spawn(host, "idle", &[]);
    let quota = Quota {
        memory: 44 * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 14));
    let spec = |mib, cpu_ns, cells| Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns,
            sockets: 4 * (cells + 1),
            cells,
        },
        ..Spec::default()
    };
    let top = spawn(host, "idle", &[]);
    host.adopt(top, parent, spec(40, 1 << 40, 12), Actor::Host)
        .expect("placed");
    let template = spawn(host, "scoped", &[b"write", b"2"]);
    host.adopt(template, top, spec(3, 1 << 36, 0), Actor::Host)
        .expect("placed");
    until_asleep_with(host, template, b"ready\n");
    assert!(host.freeze(template));
    let copy = |_| host.spawn_from_template(template, false, false);
    let copies: Vec<u32> = (0..8).map(copy).map(|c| c.expect("a copy")).collect();
    assert_eq!(host.tree().subtree(top).expect("there").len(), 10);
    (parent, top, template, copies)
}

/// Whether each of `cells` has the page at [`MMAP_BASE`] to itself.
pub(super) fn apart(host: &mut Host, cells: &[u32]) -> bool {
    let mut pages: Vec<_> = (cells.iter())
        .map(|&id| host.frame_of(id, MMAP_BASE))
        .collect();
    pages.sort_unstable();
    pages.dedup();
    pages.len() == cells.len()
}

/// Spec `cell-hierarchy`, "A family that shares only within itself": a cell
/// gives its old pages back as it copies, so with room for one copy all of
/// them move, whether promoted or into another parent; with less, none copies.
fn a_family_moves_with_room_for_one_copy() {
    for promoted in [true, false] {
        let mut host = Host::new();
        let (parent, top, template, copies) = template_family(&mut host);
        let other = spawn(&mut host, "idle", &[]);
        let quota = Quota {
            memory: 44 * MIB,
            cpu_ns: u64::MAX - 1,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(other, quota, 14));
        let ask = |h: &mut Host| match promoted {
            true => h.reparent(top, HOST, Actor::Cell(parent)),
            false => h.reparent(top, other, Actor::Host),
        };
        let (aside, copied) = (memory::RESERVE.frames(), COPIED.load(Ordering::Relaxed));
        let mut held = Vec::new();
        // The same free memory, whatever ran before.
        crate::cell::drop_images();
        crate::heap::trim();
        while memory::free_for_cells() > MIB / FRAME_SIZE {
            held.push(memory::alloc_for_cell(1).expect("free"));
        }
        assert_eq!(ask(&mut host), Err(TreeError::NoMemory), "1 MiB free");
        assert_eq!(COPIED.load(Ordering::Relaxed), copied, "before it copies");
        assert_eq!(memory::RESERVE.frames(), aside, "nothing set aside");
        while memory::free_for_cells() < 2 * MIB / FRAME_SIZE {
            let frame = held.pop().expect("held");
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
        assert_eq!(ask(&mut host), Ok(()), "2 MiB free");
        assert!(apart(&mut host, &copies), "private copies");
        for frame in held {
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
        for id in [top, parent, other] {
            host.kill_tree(id, Actor::Host).expect("ended");
        }
        host.drop_template(template);
    }
}

/// Spec `cell-hierarchy`, "Asked again after a copy": what a refused move
/// copied is its cell's, which counts it, nothing stays set aside for the
/// rest, and the same move asked again copies the rest only.
fn a_move_asked_again_copies_the_rest() {
    let before = memory_balance();
    let mut host = Host::new();
    let (parent, top, pair, third) = sharing_subtree(&mut host);
    let ask = |h: &mut Host| {
        let was = COPIED.load(Ordering::Relaxed);
        let moved = h.reparent(top, HOST, Actor::Cell(parent));
        (moved, COPIED.load(Ordering::Relaxed) - was)
    };
    let counted = pair.map(|id| host.charged_frames(id).expect("live"));
    let free = memory::free_for_cells();
    COPIES_LEFT.store(1, Ordering::Relaxed);
    let (moved, one) = ask(&mut host);
    assert_eq!(moved, Err(TreeError::NoMemory));
    assert!(one >= 2 * MIB / FRAME_SIZE, "one copied: {one}");
    // It alone holds now what it counted, and set aside, beside the other.
    let now = memory::free_for_cells();
    assert!(now.abs_diff(free) < 32, "{free} free for cells, then {now}");
    for (id, was) in pair.into_iter().zip(counted) {
        let now = host.charged_frames(id).expect("live");
        assert!(now.abs_diff(was) < 32, "cell {id}: {was}, then {now}");
    }
    let (moved, none) = ask(&mut host);
    assert_eq!((moved, none), (Err(TreeError::NoMemory), 0));
    COPIES_LEFT.store(u64::MAX, Ordering::Relaxed);
    let (moved, rest) = ask(&mut host);
    assert_eq!((moved, rest), (Ok(()), one), "the other's only");
    drop(third);
    for id in [top, parent] {
        host.kill_tree(id, Actor::Host).expect("ended");
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `cell-hierarchy`, "Asked again after a copy": a template whose pages
/// are the host's, and which still shares them with a cell that stays, refuses
/// the move at its turn. Asked again, the cells copy nothing more, each time at
/// the cost of who asks, until memory holds the template's copies.
fn a_template_without_room_refuses_after_the_others_copied() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 24 * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 8));
    let spec = |mib, cells: u32| Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: 1 << (36 + 4 * cells.min(1)),
            sockets: 4 * (cells + 1),
            cells,
        },
        ..Spec::default()
    };
    let top = spawn(&mut host, "idle", &[]);
    host.adopt(top, parent, spec(16, 3), Actor::Host)
        .expect("placed");
    let template = spawn(&mut host, "scoped", &[b"write", b"2"]);
    until_asleep_with(&mut host, template, b"ready\n");
    assert!(host.freeze(template));
    host.adopt(template, top, spec(4, 0), Actor::Host)
        .expect("placed");
    let mut copy = || host.spawn_from_template(template, false, false);
    let copies = [copy().expect("a copy"), copy().expect("a copy")];
    assert_eq!(host.reparent(copies[1], parent, Actor::Host), Ok(()));
    assert!(!apart(&mut host, &copies), "shared copy-on-write");

    let mut held = Vec::new();
    // The same free memory, whatever ran before.
    crate::cell::drop_images();
    crate::heap::trim();
    while memory::free_for_cells() > MIB / FRAME_SIZE {
        held.push(memory::alloc_for_cell(1).expect("free"));
    }
    let ask = |h: &mut Host| {
        let copied = COPIED.load(Ordering::Relaxed);
        let ns = h.cpu_ns(parent).expect("live");
        let moved = h.reparent(top, HOST, Actor::Cell(parent));
        let ns = h.cpu_ns(parent).expect("live") - ns;
        assert!(ns > 0, "at the cost of who asks");
        (moved, COPIED.load(Ordering::Relaxed) - copied)
    };
    let (moved, copied) = ask(&mut host);
    assert_eq!(moved, Err(TreeError::NoMemory));
    assert!(copied >= 2 * MIB / FRAME_SIZE, "{copied} copied");
    assert!(apart(&mut host, &copies), "its own");
    let (aside, free) = (memory::RESERVE.frames(), memory::free_for_cells());
    for _ in 0..10 {
        assert_eq!(ask(&mut host), (Err(TreeError::NoMemory), 0), "again");
    }
    let now = (memory::RESERVE.frames(), memory::free_for_cells());
    assert_eq!(now, (aside, free), "nothing taken by asking");
    for frame in held {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
    let (moved, rest) = ask(&mut host);
    assert_eq!(moved, Ok(()), "with memory");
    assert!(rest.abs_diff(copied) < 32, "the template's alone: {rest}");
    for id in [top, parent] {
        host.kill_tree(id, Actor::Host).expect("ended");
    }
    host.drop_template(template);
}

/// Spec `cell-hierarchy`, "Refused, and charged": a cell that asks for a move
/// uses CPU time by it, also when it is refused; the host's costs nobody any.
fn who_asks_for_a_move_pays_for_it() {
    let mut host = Host::new();
    let (parent, top, pair, third) = sharing_subtree(&mut host);
    let cells = [parent, top, pair[0], pair[1]];
    let spent = |h: &mut Host| cells.map(|id| h.cpu_ns(id).expect("live"));
    let paid = |h: &mut Host, by| {
        let was = spent(h);
        let moved = h.reparent(top, HOST, by);
        let now = spent(h);
        // A cell that leaves its parent has paid there what it used.
        let none = was[1..].iter().zip(&now[1..]).all(|(was, now)| now <= was);
        assert!(none, "only who asks: {was:?}, then {now:?}");
        (moved, now[0] - was[0])
    };
    leave(&mut host, pair[1], -64);
    let (moved, ns) = paid(&mut host, Actor::Host);
    assert_eq!((moved, ns), (Err(TreeError::NoMemory), 0));
    let (moved, ns) = paid(&mut host, Actor::Cell(parent));
    assert_eq!(moved, Err(TreeError::NoMemory));
    assert!(ns > 0, "refused for nothing");
    leave(&mut host, pair[1], 64);
    let (moved, ns) = paid(&mut host, Actor::Cell(parent));
    assert_eq!(moved, Ok(()));
    assert!(ns > 0, "copied for nothing");
    drop(third);
    for id in [top, parent] {
        host.kill_tree(id, Actor::Host).expect("ended");
    }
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
