//! Fork and templates (spec `fork`).

use super::*;
use crate::cell::cell_frames;
use core::sync::atomic::Ordering;
use rhizo_cell::quota::Meter;
use rhizo_mm::LARGE_PAGE_SIZE;
use rhizo_mm::cow::Frames;
use rhizo_mm::paging::PageSize;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(forked_cells_see_only_their_own_writes),
    ktest_case!(children_outlive_their_parent_and_frames_return),
    ktest_case!(forks_of_forks),
    ktest_case!(fork_allocates_only_a_root),
    ktest_case!(copy_writing_one_byte_of_a_large_page_takes_one_page),
    ktest_case!(parts_of_a_split_page_come_back_one_by_one),
    ktest_case!(a_page_split_alone_comes_back_whole),
    ktest_case!(shared_runs_agree_with_each_frame),
    ktest_case!(a_templates_large_page_credits_nobody),
    ktest_case!(sharing_a_page_takes_no_memory),
    ktest_case!(spawn_from_template_runs_like_the_program),
    ktest_case!(wipeonfork_reads_zero_in_copies),
    ktest_case!(a_large_page_wiped_in_part_loses_nothing_else),
    ktest_case!(generation_changes_only_in_copies),
    ktest_case!(copies_made_in_the_middle_of_getrandom_share_no_bytes),
    ktest_case!(copy_pid_differs),
    ktest_case!(loads_of_a_copied_template_see_new_generations),
    ktest_case!(tainted_template_not_published),
    ktest_case!(copies_of_a_crowd_short_of_memory_fail),
];

/// Spawns `forkme` and runs it until it is ready to be forked.
pub(super) fn forkme_ready(host: &mut Host) -> u32 {
    let id = spawn(host, "forkme", &[]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    id
}

fn forked_cells_see_only_their_own_writes() {
    let mut host = Host::new();
    let parent = forkme_ready(&mut host);
    let children = host.fork(parent, 3).expect("fork");
    host.run(|_| false);
    assert_eq!(
        ended(&host, parent),
        (Ending::Exit(0), "ready\nown ok\n".into())
    );
    for child in children {
        // A child continues from the fork point: same output from there on.
        assert_eq!(ended(&host, child), (Ending::Exit(0), "own ok\n".into()));
    }
}

/// Runs `longcall copied` to the middle of its one `getrandom` and has
/// `copy` copy it there: the first bytes of its buffer are filled and the
/// last are not, before and after.
fn copied_in_getrandom<R>(host: &mut Host, copy: impl Fn(&mut Host, u32) -> R) -> (u32, R) {
    const LEN: u64 = 16 << 20;
    host.look_every(Some(1_000_000));
    let image = crate::cell::test_image("longcall");
    let id = host.spawn(image, &[b"longcall", b"copied"], true, false);
    let id = id.expect("spawn");
    let mut words = None;
    let mut copies = None;
    host.run(|h| {
        if words.is_none()
            && let Some(line) = h.output(id).and_then(|o| o.strip_suffix(b"\n"))
        {
            let line = core::str::from_utf8(line).expect("a number");
            let at: u64 = line.trim().parse().expect("its buffer");
            words = Some([at, at + LEN - 8].map(|w| h.watch(id, w, 1).expect("its own page")));
        }
        let middle = || {
            let filled = |w: &crate::cell::Watched| w.word(0).load(Ordering::Relaxed) != 0;
            words.as_ref().map(|[a, b]| (filled(a), filled(b))) == Some((true, false))
        };
        if middle() {
            copies = Some(copy(h, id));
            assert!(middle(), "copied after the call");
        }
        assert!(h.finished(id).is_none(), "never seen in the middle");
        copies.is_some()
    });
    host.look_every(None);
    (id, copies.expect("copied"))
}

/// A cell copied while its `getrandom` is cut between two pieces, live and
/// through a template: neither it nor any copy is given a piece another has
/// (spec `scheduling`, "A cell copied in the middle").
fn copies_made_in_the_middle_of_getrandom_share_no_bytes() {
    let mut pieces = alloc::collections::BTreeSet::new();
    let mut all_new = |host: &mut Host, ids: &[u32]| {
        host.run(|_| false);
        for &id in ids {
            let (ending, output) = ended(host, id);
            assert_eq!(ending, Ending::Exit(0), "{output}");
            let words = output.split_ascii_whitespace().rev().take(1024);
            let new = words.filter(|word| pieces.insert(word.parse::<u64>().expect("a word")));
            assert_eq!(new.count(), 1024, "a piece of cell {id} is not its own");
        }
    };
    let mut host = Host::new();
    let (parent, copies) = copied_in_getrandom(&mut host, |h, id| h.fork(id, 2).expect("fork"));
    all_new(&mut host, &[parent, copies[0], copies[1]]);
    let mut host = Host::new();
    let (template, ()) = copied_in_getrandom(&mut host, |h, id| assert!(h.freeze(id)));
    let copies = [(); 2].map(|()| {
        let copy = host.spawn_from_template(template, true, false);
        copy.expect("from the template")
    });
    all_new(&mut host, &copies);
}

fn children_outlive_their_parent_and_frames_return() {
    fn round() {
        let mut host = Host::new();
        let parent = forkme_ready(&mut host);
        let children = host.fork(parent, 2).expect("fork");
        assert!(host.kill(parent));
        host.run(|_| false);
        for child in children {
            assert_eq!(ended(&host, child), (Ending::Exit(0), "own ok\n".into()));
        }
    }
    round();
    let before = free_or_in_heap();
    round();
    assert_eq!(
        free_or_in_heap(),
        before,
        "every shared frame and table returned"
    );
}

fn forks_of_forks() {
    let mut host = Host::new();
    let parent = forkme_ready(&mut host);
    let child = host.fork(parent, 1).expect("fork")[0];
    let grandchildren = host.fork(child, 2).expect("fork of a fork");
    host.run(|_| false);
    for id in [child].into_iter().chain(grandchildren) {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "own ok\n".into()));
    }
}

fn fork_allocates_only_a_root() {
    let mut host = Host::new();
    let parent = spawn(&mut host, "ballast", &[b"all", b"8"]);
    while host.output(parent) != Some(b"filled\n") {
        host.step();
    }
    // Warm up: the same fork once, ended again, so the host's queues already
    // have room for the child and the heap does not grow during the measure.
    let warm = host.fork(parent, 1).expect("fork")[0];
    assert!(host.kill(warm));
    let before = memory::free_bytes();
    host.fork(parent, 1).expect("fork");
    assert_eq!(
        before - memory::free_bytes(),
        4096,
        "one root table, nothing else"
    );
}

/// A copy that writes one byte of a 2 MiB page takes one 4 KiB frame for
/// it (design D1 of `cow-small-pages`): against a copy that only reads the
/// page, four frames more, which are the two tables on the path to it made
/// the copy's own, the table that splits the 2 MiB page, and the page
/// written. Copying the 2 MiB page whole took 2 MiB.
fn copy_writing_one_byte_of_a_large_page_takes_one_page() {
    /// Memory a copy of a template of `ballast mode 8` takes until it
    /// checked, the second time (the first warms the heap up).
    fn taken(host: &mut Host, mode: &[u8]) -> u64 {
        let template = spawn(host, "ballast", &[mode, b"8"]);
        while host.output(template) != Some(b"filled\n") {
            host.step();
        }
        assert!(host.freeze(template));
        let mut taken = 0;
        for _ in 0..2 {
            let before = memory::free_bytes();
            let id = host
                .spawn_from_template(template, true, false)
                .expect("a copy");
            while host.output(id) != Some(b"checked\n") {
                host.step();
            }
            taken = before - memory::free_bytes();
            assert!(host.kill(id));
            host.run(|_| false);
        }
        taken
    }
    let mut host = Host::new();
    let read = taken(&mut host, b"one");
    let written = taken(&mut host, b"first");
    assert_eq!(
        written - read,
        4 * 4096,
        "two tables made its own, the splitting table and the page"
    );
}

/// A copy that split the 2 MiB pages it shares and unmapped half of each
/// holds the other half once their source is gone, not the whole pages
/// (design D2 of `count-inherited-memory`).
fn parts_of_a_split_page_come_back_one_by_one() {
    const MIB: u64 = 1 << 20;
    let mut host = Host::new();
    let template = spawn(&mut host, "ballast", &[b"half", b"8"]);
    while host.output(template) != Some(b"filled\n") {
        host.step();
    }
    assert!(host.freeze(template));
    let copy = host
        .spawn_from_template(template, true, false)
        .expect("a copy");
    while host.output(copy) != Some(b"checked\n") {
        host.step();
    }
    let before = memory::free_bytes();
    assert!(host.drop_template(template));
    let freed = memory::free_bytes() - before;
    assert!(
        (4 * MIB..5 * MIB).contains(&freed),
        "{freed} bytes free again"
    );
    assert!(host.kill(copy));
    host.run(|_| false);
    let freed = memory::free_bytes() - before;
    assert!(freed >= 8 * MIB, "{freed} bytes free once both are gone");
}

/// The last holder of a 2 MiB page that splits it holds each frame alone.
fn a_page_split_alone_comes_back_whole() {
    crate::cell::split_a_page_alone(); // the counts have room now
    let before = memory::free_bytes();
    crate::cell::split_a_page_alone();
    assert_eq!(memory::free_bytes(), before, "every frame returned");
}

/// `is_shared_run` says what `is_shared` of each frame says (design D1 of
/// `smaller-diffs`), and every frame comes back.
fn shared_runs_agree_with_each_frame() {
    crate::cell::shared_runs_agree(); // the counts have room now
    let before = memory::free_bytes();
    crate::cell::shared_runs_agree();
    assert_eq!(memory::free_bytes(), before, "every frame returned");
}

/// A 2 MiB page kept for nobody credits no holder, whole or in pieces, and
/// its frames count again once they are freed (design D3 of
/// `count-inherited-memory`).
fn a_templates_large_page_credits_nobody() {
    const PIECES: u64 = LARGE_PAGE_SIZE / FRAME_SIZE;
    let cell = Meter::new(0, 1000);
    let mut frames = cell_frames(&cell);
    let own = frames.alloc().expect("within the limit");
    let mut rounds = [0; 2];
    for free in &mut rounds {
        let page = frames.frames.alloc_large().expect("a 2 MiB page");
        frames.frames.keep(page, PageSize::Large);
        frames.share(page, PageSize::Large);
        frames.share(page, PageSize::Large);
        // One holder in pieces, one whole, and the template's own.
        assert!(frames.split(page));
        frames.free_run(page, 9);
        frames.free(page + 9 * FRAME_SIZE, PageSize::Small);
        frames.free(page, PageSize::Large);
        frames.free(page, PageSize::Large);
        assert!(frames.is_kept(page + 10 * FRAME_SIZE), "a piece still held");
        assert!(!frames.is_kept(page), "a freed frame");
        frames.free_run(page + 10 * FRAME_SIZE, PIECES - 10);
        assert!(!frames.is_kept(page + 10 * FRAME_SIZE));
        // Never split.
        let page = frames.frames.alloc_large().expect("a 2 MiB page");
        frames.frames.keep(page, PageSize::Large);
        frames.free(page, PageSize::Large);
        assert!(!frames.is_kept(page) && !frames.is_kept(page + LARGE_PAGE_SIZE - FRAME_SIZE));
        assert_eq!(cell.used(), 1, "its own frame alone");
        *free = memory::free_bytes();
    }
    assert_eq!(rounds[0], rounds[1], "every frame returned");
    frames.free(own, PageSize::Small);
    assert_eq!(cell.used(), 0);
}

/// With no frame left, the highest pages in memory, which nobody shared
/// before, can still be shared, split and kept: a fork cannot fail there.
fn sharing_a_page_takes_no_memory() {
    let mut page = None;
    let mut taken = u64::MAX;
    // Handed out from the lowest: the last is the highest.
    while let Some(next) = memory::with_frames(|f| f.alloc_large()).flatten() {
        if let Some(lower) = page.replace(next) {
            DirectMap.write_u64(lower, taken);
            taken = lower;
        }
    }
    let page = page.expect("a 2 MiB page");
    short_of_frames(0, || {
        let cell = Meter::new(0, 0);
        let mut frames = cell_frames(&cell).frames;
        frames.share(page, PageSize::Large);
        assert!(frames.split(page));
        frames.keep(page, PageSize::Large);
        frames.free_run(page, LARGE_PAGE_SIZE / FRAME_SIZE);
        frames.free(page, PageSize::Large);
    });
    while taken != u64::MAX {
        let next = DirectMap.read_u64(taken);
        memory::with_frames(|f| f.free_contiguous(taken, (LARGE_PAGE_SIZE / FRAME_SIZE) as usize));
        taken = next;
    }
}

fn spawn_from_template_runs_like_the_program() {
    let mut host = Host::new();
    let template = spawn(&mut host, "hello", &[]);
    assert!(host.freeze(template));
    let ids: Vec<u32> = (0..3)
        .map(|_| {
            host.spawn_from_template(template, true, true)
                .expect("spawn")
        })
        .collect();
    host.run(|_| false);
    for id in ids {
        assert_eq!(
            ended(&host, id),
            (Ending::Exit(0), "hello from a cell\n".into())
        );
    }
    assert!(host.finished(template).is_none(), "a template never runs");
}

/// What `copies` printed at its end (`page P generation G0 G1 pid W`) in
/// the source of a fork, then in each kind of copy (design D22 of
/// `add-cell-hierarchy`): the fork's child, a cell from a template of it,
/// an eager and a lazy resume, and a load of its snapshot's bytes.
fn copies_report() -> (alloc::string::String, Vec<alloc::string::String>) {
    let ready = |host: &mut Host| {
        let id = spawn(host, "copies", &[]);
        host.run_to_pause(id, b"ready", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
        id
    };
    let mut host = Host::new();
    let source = ready(&mut host);
    let mut copies = host.fork(source, 1).expect("fork");
    let template = ready(&mut host);
    assert!(host.freeze(template));
    copies.push(
        host.spawn_from_template(template, true, false)
            .expect("copy"),
    );
    for mode in [Resume::Eager, Resume::Lazy] {
        let id = ready(&mut host);
        let snapshot = host.suspend(id).expect("live");
        copies.push(host.resume(snapshot, mode, true, false).expect("resume"));
    }
    let id = ready(&mut host);
    let crc = crate::arch::mem::crc32c;
    let bytes = host.suspend(id).expect("live").export(&DirectMap, crc);
    let snapshot = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    copies.push(
        host.resume(snapshot, Resume::Eager, true, false)
            .expect("load"),
    );
    host.run(|_| false);
    let last = |id| {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        out.lines().last().unwrap_or_default().into()
    };
    (last(source), copies.into_iter().map(last).collect())
}

/// The words of `copies`' report after `key`, up to the next word that is
/// not a number or `same`/`changed`.
fn reported(line: &str, key: &str) -> alloc::string::String {
    let mut words = line.split(' ').skip_while(|&w| w != key).skip(1);
    let first = words.next().unwrap_or_default();
    match words.next() {
        Some(w) if w.bytes().all(|b| b.is_ascii_digit()) => alloc::format!("{first} {w}"),
        _ => first.into(),
    }
}

/// A page marked `MADV_WIPEONFORK` in which the cell wrote 1 reads 0 in
/// its fork, in a copy of its template, after a resume and after a load
/// of its snapshot; the source of the fork still reads 1 (spec
/// `linux-abi`, design D22 of `add-cell-hierarchy`).
fn wipeonfork_reads_zero_in_copies() {
    let (source, copies) = copies_report();
    assert_eq!(reported(&source, "page"), "1", "{source}");
    for copy in copies {
        assert_eq!(reported(&copy, "page"), "0", "{copy}");
    }
}

/// A 2 MiB page marked `MADV_WIPEONFORK` in part, however it came to be,
/// reads zero there and nowhere else in a fork and after a resume, and
/// neither is refused (spec `fork`, "Pages wiped in part stay split").
/// While `parts` writes, a suspended copy of it shares the page, which is
/// then split, and mapped whole again after enough writes.
fn a_large_page_wiped_in_part_loses_nothing_else() {
    fn until(host: &mut Host, id: u32, line: &[u8]) {
        while !host.output(id).expect("live").ends_with(line) {
            host.step();
        }
    }
    fn shared(host: &mut Host, id: u32) -> Snapshot {
        let copy = host.fork(id, 1).expect("fork")[0];
        host.suspend(copy).expect("live")
    }
    for mode in [&b"mark"[..], b"late", b"keep", b"refill"] {
        let what = core::str::from_utf8(mode).unwrap();
        for fork in [true, false] {
            let mut host = Host::new();
            let source = spawn(&mut host, "parts", &[mode]);
            until(&mut host, source, b"filled\n");
            let mut held = alloc::vec![shared(&mut host, source)];
            if mode == b"late" {
                until(&mut host, source, b"filled\nfilled\n");
                held.push(shared(&mut host, source));
            }
            until(&mut host, source, b"marked\n");
            let copy = if fork {
                host.fork(source, 1)
                    .unwrap_or_else(|| panic!("{what}: no fork"))[0]
            } else {
                let snapshot = host.suspend(source).expect("live");
                host.resume(snapshot, Resume::Eager, true, false)
                    .expect("resume")
            };
            host.run(|_| false);
            let end = (Ending::Exit(0), "wiped\n".into());
            assert_eq!(ended(&host, copy), end, "{what}, fork: {fork}");
            if fork {
                assert!(ended(&host, source).1.ends_with("held\n"), "{what}");
            }
        }
    }
}

/// `/run/rhizo/generation` keeps its value in the source of a fork, and
/// reads another one in every copy: one more in a copy made in the
/// kernel, a value drawn at random in a load of bytes (design D22 of
/// `add-cell-hierarchy`).
fn generation_changes_only_in_copies() {
    let (source, copies) = copies_report();
    assert_eq!(reported(&source, "generation"), "0 0", "{source}");
    let (loaded, made_here) = copies.split_last().expect("copies");
    for copy in made_here {
        assert_eq!(reported(copy, "generation"), "0 1", "{copy}");
    }
    let generation = reported(loaded, "generation");
    assert!(
        generation.starts_with("0 ") && generation != "0 0",
        "{loaded}"
    );
}

/// A copy's `getpid` is never its source's (design D22 of
/// `add-cell-hierarchy`).
fn copy_pid_differs() {
    let (source, copies) = copies_report();
    assert_eq!(reported(&source, "pid"), "same", "{source}");
    for copy in copies {
        assert_eq!(reported(&copy, "pid"), "changed", "{copy}");
    }
}

/// A template of a cell that connected to the host's echo server, or of
/// its fork, may be published only on the host's word that it holds no
/// secret; one of a cell that never reached the network card may be
/// (design D22 of `add-cell-hierarchy`). Not run without a card.
fn tainted_template_not_published() {
    let mut host = Host::new();
    let quiet = spawn(&mut host, "copies", &[]);
    host.run_to_pause(quiet, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(quiet));
    assert_eq!(host.may_publish(quiet, false), Some(true));
    assert_eq!(host.may_publish(quiet + 1000, true), None, "no template");
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    let id = spawn(
        &mut host,
        "copies",
        &[b"connect", port.as_bytes(), ip.as_bytes()],
    );
    assert!(host.set_egress(id, crate::wire::echo_egress()));
    while host.output(id) != Some(b"connected\n") {
        assert!(host.finished(id).is_none(), "{:?}", ended(&host, id));
        host.step();
    }
    let child = host.fork(id, 1).expect("fork")[0];
    // Records of earlier tests out of the way: nothing empties the ring
    // in a test build.
    crate::audit::forget();
    for template in [id, child] {
        assert!(host.freeze(template));
        assert_eq!(host.may_publish(template, false), Some(false), "refused");
        assert_eq!(host.may_publish(template, true), Some(true), "attested");
        // Both audited (design D18), naming the template and its domain.
        let domain = host.tree().root_of(template).expect("in the tree");
        for kind in [crate::audit::Kind::Publish, crate::audit::Kind::Attested] {
            let r = crate::audit::take().expect("an audit record");
            assert_eq!(
                (r.kind, r.cell, r.domain),
                (kind, template, domain),
                "{r:?}"
            );
        }
    }
}

/// Two loads of the bytes of a template that was itself a copy (it read
/// generation 1 before it was frozen) each read a generation that is not
/// 1 and not the other's, so each reseeds and draws its own numbers
/// (design D22 of `add-cell-hierarchy`: the bytes hold the template's
/// generation, and each load draws its own).
fn loads_of_a_copied_template_see_new_generations() {
    let mut host = Host::new();
    let first = spawn(&mut host, "copies", &[b"wait"]);
    host.run_to_pause(first, b"start", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(first));
    let copy = host.spawn_from_template(first, true, false).expect("copy");
    host.run_to_pause(copy, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(copy));
    let crc = crate::arch::mem::crc32c;
    let bytes = host
        .template_snapshot(copy)
        .expect("snapshot")
        .export(&DirectMap, crc);
    let loads: Vec<u32> = (0..2)
        .map(|_| {
            let snapshot = Snapshot::from_bytes(bytes.clone(), crate::arch::user::MACHINE, crc)
                .expect("valid");
            host.resume(snapshot, Resume::Eager, true, false)
                .expect("load")
        })
        .collect();
    host.run(|_| false);
    let seen: Vec<alloc::string::String> = loads
        .iter()
        .map(|&id| {
            let (ending, out) = ended(&host, id);
            assert_eq!(ending, Ending::Exit(0), "{out}");
            let generation = reported(&out, "generation");
            let (before, after) = generation.split_once(' ').expect("two values");
            assert_eq!(before, "1", "{out}");
            assert!(after != "1" && after != "0", "{out}");
            after.into()
        })
        .collect();
    assert_ne!(seen[0], seen[1], "two loads alike");
}

/// Runs `f` with every free frame taken but `keep`, the kernel's reserve
/// too, then gives them back. Nothing else comes free as `f` asks for more:
/// no image that earlier tests left loaded, and no block that a report of
/// free memory to the host holds.
pub(super) fn short_of_frames<T>(keep: usize, f: impl FnOnce() -> T) -> T {
    crate::cell::drop_images();
    crate::balloon::paused(|| short_of_all_frames(keep, f))
}

/// [`short_of_frames`], reports paused.
fn short_of_all_frames<T>(keep: usize, f: impl FnOnce() -> T) -> T {
    crate::heap::trim();
    // The frames taken are listed in themselves: the heap stays as it is.
    let mut taken = u64::MAX;
    while let Some(frame) = memory::with_frames(|f| f.alloc()).flatten() {
        DirectMap.write_u64(frame, taken);
        taken = frame;
    }
    let mut give = |n: usize| {
        for _ in 0..n {
            if taken == u64::MAX {
                break;
            }
            let next = DirectMap.read_u64(taken);
            memory::with_frames(|f| f.free_contiguous(taken, 1));
            taken = next;
        }
    };
    give(keep);
    let out = f();
    give(usize::MAX);
    out
}

/// A cell of 4,000 threads copied while the kernel could not hold another
/// table of them (3.4 MiB; 1 MiB free): its fork and a spawn from it as a template
/// fail as they do for lack of frames, instead of ending the kernel, and
/// leave nothing behind.
fn copies_of_a_crowd_short_of_memory_fail() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "threads", &[b"crowd"]);
    while host.output(id) != Some(b"crowd\n") {
        host.step();
    }
    let forked = short_of_frames(256, || host.fork(id, 1));
    assert_eq!(forked, None, "no copy without room for its threads");
    assert!(host.freeze(id), "a template");
    let spawned = short_of_frames(256, || host.spawn_from_template(id, false, false));
    assert_eq!(spawned, None, "no copy without room for its threads");
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}
