//! Suspend and resume (spec `snapshots`).

use super::*;
use rhizo_cell::MMAP_BASE;
use rhizo_mm::paging::PageSize;
use rhizo_snapshot::Data;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(suspend_resume_after_every_step_is_invisible_eager, 174),
    ktest_case!(suspend_resume_after_every_step_is_invisible_lazy),
    ktest_case!(suspend_between_parallel_runs_is_invisible),
    ktest_case!(blocking_writes_end_as_on_linux),
    ktest_case!(a_write_goes_on_in_a_resumed_cell_and_in_a_copy),
    ktest_case!(suspend_returns_all_memory),
    ktest_case!(lazy_resume_restores_only_touched_pages),
    ktest_case!(a_fork_short_of_frames_loses_no_page),
    ktest_case!(a_page_short_of_frames_is_restored_later),
    ktest_case!(suspended_cells_hold_no_kernel_resources),
    ktest_case!(a_suspended_fork_refers_to_its_template),
    ktest_case!(snapshot_of_another_architecture_is_rejected),
    ktest_case!(a_suspend_moves_frames_both_ways),
    ktest_case!(a_second_suspend_stores_only_what_changed),
    ktest_case!(a_tracked_save_marks_pages_clean),
    ktest_case!(untracked_cells_have_no_clean_pages),
    ktest_case!(a_tracked_cell_short_of_frames_suspends),
    ktest_case!(read_only_pages_changed_between_saves),
    ktest_case!(kept_pages_through_forks_and_saves),
    ktest_case!(a_one_word_write_diffs_one_small_page),
    ktest_case!(two_threads_write_one_clean_large_page),
    ktest_case!(dense_pages_join_at_the_next_tracked_save),
    ktest_case!(pages_written_sparsely_never_join),
    ktest_case!(a_page_wiped_in_part_never_joins),
    ktest_case!(a_joined_page_comes_back_counted_and_forked),
    ktest_case!(a_joined_run_refused_comes_back_page_by_page),
    ktest_case!(large_files_suspend_with_one_copy_of_room),
    ktest_case!(a_file_with_no_room_to_decode_is_refused),
    ktest_case!(a_file_of_holes_with_no_room_to_decode_is_refused),
    ktest_case!(a_file_read_in_parts_leaves_nothing_behind),
    ktest_case!(free_inodes_with_no_room_to_decode_are_refused),
    ktest_case!(names_with_no_room_to_decode_are_refused),
    ktest_case!(forged_socket_counts_are_refused_first),
    ktest_case!(forged_message_counts_are_refused_first),
    ktest_case!(a_file_puts_no_page_in_the_kv_range),
];

/// `snapshot` as a file read back: its pages held as bytes, restored lazily
/// (a snapshot the kernel took holds frames, mapped at resume, change
/// `incremental-suspend`).
fn from_file(snapshot: &Snapshot) -> Snapshot {
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid")
}

/// Reads a cell back from a file each time a test suspends it, after every
/// slice.
#[derive(Default)]
pub(super) struct Rounds {
    /// The last file up to its files section's end: threads, memory, files.
    file: Vec<u8>,
    /// The rest of the cell then.
    rest: alloc::string::String,
    /// Rounds that went through a file.
    pub(super) files: u32,
}

impl Rounds {
    /// `snapshot` as a file read back, and a dot on the console: a round is
    /// slow on a loaded machine, and xtask kills a VM silent for 30 s.
    ///
    /// Or `snapshot` itself, and no dot, if the file would hold the cell as
    /// the last one did, but for the number and generation each resume
    /// gives it. (It holds the CPU time used too, which the kernel counts
    /// only for a cell with a CPU quota: these have none.) A lazy resume from a file can spend a whole slice restoring
    /// pages, and reading the cell back again forgets them, so it might
    /// never run. This way they stay mapped; if it still does not run, that
    /// limit ends the test.
    pub(super) fn reload(&mut self, snapshot: Snapshot) -> Snapshot {
        let crc = crate::arch::mem::crc32c;
        let bytes = snapshot.export(&DirectMap, crc);
        let files = snapshot.files_bytes();
        let at = bytes.windows(files.len()).rposition(|w| w == files);
        let file = &bytes[..at.expect("its files") + files.len()];
        let mut tree = snapshot.tree();
        (tree.pid, tree.generation) = (0, 0);
        let rest = alloc::format!("{:?} {:?} {tree:?}", snapshot.sockets(), snapshot.handles());
        if file == self.file && rest == self.rest {
            return snapshot;
        }
        (self.file, self.rest) = (file.to_vec(), rest);
        self.files += 1;
        arch::console::BootConsole.write_bytes(b".");
        Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid")
    }
}

/// Runs `counter` to its end, suspending it after every scheduling step and
/// resuming it from the snapshot's bytes; its whole output must be the one
/// in `cells/expected.rs` (also Linux's, by the differential check).
fn suspend_resume_after_every_step(mode: Resume) {
    let expected = expected::PROGRAMS
        .iter()
        .find(|p| p.0 == "counter")
        .expect("counter")
        .1;
    let mut host = Host::new();
    let mut id = spawn(&mut host, "counter", &[]);
    let mut output = Vec::new();
    let mut rounds = Rounds::default();
    loop {
        host.step();
        if let Some(done) = host.finished(id) {
            assert_eq!(done.ending, Ending::Exit(0));
            output.extend_from_slice(&done.output);
            break;
        }
        let snapshot = host.suspend(id).expect("the counter is live");
        output.extend_from_slice(&host.finished(id).expect("suspended").output);
        id = host
            .resume(rounds.reload(snapshot), mode, true, false)
            .expect("resume");
    }
    assert!(
        rounds.files >= 40,
        "read back {} times: at each of the 40 steps at least",
        rounds.files
    );
    assert_eq!(alloc::string::String::from_utf8_lossy(&output), expected);
}

fn suspend_resume_after_every_step_is_invisible_eager() {
    suspend_resume_after_every_step(Resume::Eager);
}

fn suspend_resume_after_every_step_is_invisible_lazy() {
    suspend_resume_after_every_step(Resume::Lazy);
}

/// 1 MiB written to pipes and stream sockets in one call each, and calls a
/// handler, a send timeout and a reader that goes end with their count, with
/// the output Linux gives (`cells/expected.rs`).
fn blocking_writes_end_as_on_linux() {
    run_expected("writes");
}

/// `writes pipe` writes 1 MiB to a slow reader in one call. Each time all
/// its threads wait, the call is part done: the cell is suspended, saved,
/// loaded and resumed there, and once forked. The call returns the full count
/// in the cell and in its copy, every byte read once and in order (design D5
/// of `complete-blocking-calls`).
fn a_write_goes_on_in_a_resumed_cell_and_in_a_copy() {
    const DONE: &str = "pipe write: wrote 1048576, read 1048576 in order\n";
    let mut host = Host::new();
    let mut id = spawn(&mut host, "writes", &[b"pipe"]);
    let mut output = Vec::new();
    let mut rounds = Rounds::default();
    let mut copy = None;
    while host.finished(id).is_none() {
        host.step();
        if !host.waits(id) || rounds.files >= 4 {
            continue;
        }
        copy.get_or_insert_with(|| host.fork(id, 1).expect("fork")[0]);
        let snapshot = host.suspend(id).expect("live");
        output.extend_from_slice(&host.finished(id).expect("suspended").output);
        id = host
            .resume(rounds.reload(snapshot), Resume::Lazy, true, false)
            .expect("resume");
    }
    let (ending, last) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0));
    output.extend_from_slice(last.as_bytes());
    let output = alloc::string::String::from_utf8_lossy(&output);
    assert_eq!(output, alloc::format!("writing\n{DONE}"));
    // A slow machine may sleep past some of the 16 stops.
    assert!(rounds.files > 1, "resumed {} times", rounds.files);
    let copy = copy.expect("forked");
    host.run(|h| h.finished(copy).is_some());
    let (ending, output) = ended(&host, copy);
    assert_eq!(ending, Ending::Exit(0));
    assert!(output.ends_with(DONE), "{output}");
}

fn suspend_returns_all_memory() {
    fn cycle() -> Snapshot {
        let mut host = Host::new();
        let id = spawn(&mut host, "ballast", &[]);
        while host.output(id) != Some(b"filled\n") {
            host.step();
        }
        let snapshot = host.suspend(id).expect("live");
        assert_eq!(host.live(), 0);
        snapshot
    }
    drop(cycle()); // warm the heap up for the host's small allocations
    let before = free_or_in_heap();
    let snapshot = cycle();
    // Captured as the frames it holds, not copied (design D9 of
    // `incremental-suspend`).
    assert!(snapshot.held_bytes() > 8 << 20, "8 MiB of pages captured");
    assert!(snapshot.heap_bytes() < 64 << 10, "none copied");
    drop(snapshot);
    assert_eq!(
        free_or_in_heap(),
        before,
        "the suspended cell held nothing but its snapshot"
    );
}

fn lazy_resume_restores_only_touched_pages() {
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"one"]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let pages = snapshot.pages();
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    assert_eq!(
        host.pending_pages(id),
        Some(pages),
        "nothing restored before it runs"
    );
    while host.output(id) != Some(b"checked\n") {
        host.step();
    }
    let left = host.pending_pages(id).expect("still live");
    assert!(
        left > 0 && left < pages,
        "{left} of {pages} pages still in the snapshot"
    );
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "checked\n".into()));
}

/// A cell resumed lazily and forked while no frame is free: the fork is
/// refused and the cell keeps every page it has not restored yet, so it
/// reads back what it wrote once frames are free again. Freezing it is
/// refused too. Pages a fork failed to restore were dropped, and read as
/// zeros (a Node.js cell resumed from bytes jumped to address 0).
fn a_fork_short_of_frames_loses_no_page() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"one"]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let pages = snapshot.pages();
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    // No image kept loaded may give way to the fork: `ballast`'s, spare
    // once its cell is suspended, holds frames its snapshot does not.
    crate::cell::drop_images();
    // The frames taken are listed in themselves: the heap stays as it is.
    let mut taken = u64::MAX;
    while let Some(frame) = memory::alloc_for_cell(1) {
        DirectMap.write_u64(frame, taken);
        taken = frame;
    }
    let forked = host.fork(id, 1);
    let frozen = host.freeze(id);
    while taken != u64::MAX {
        let next = DirectMap.read_u64(taken);
        memory::with_frames(|f| f.free_contiguous(taken, 1));
        taken = next;
    }
    assert_eq!(forked, None, "no copy without its pages");
    assert!(!frozen, "no template without its pages");
    let left = host.pending_pages(id).expect("still live");
    assert!(left > 0 && left <= pages, "{left} of {pages} pages pending");
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "checked\n".into()));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A cell resumed lazily asks for permissions of 2 MiB still in its file
/// while there is memory for a part of them only: refused, and once there is
/// memory the same call succeeds and every page holds what it did. The part
/// restored stayed, so the page could not come back, and the second call
/// mapped zeros over the rest.
fn a_page_short_of_frames_is_restored_later() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "rewrite", &[b"same"]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = from_file(&host.suspend(id).expect("live"));
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    let until = |host: &mut Host, line: &[u8]| {
        while !host.output(id).is_some_and(|o| o.ends_with(line)) {
            assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
            host.step();
        }
    };
    until(&mut host, b"ok\n");
    // The frames taken are listed in themselves; 1 MiB is given back.
    let mut taken = u64::MAX;
    while let Some(frame) = memory::alloc_for_cell(1) {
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
    give(256);
    until(&mut host, b"ok\nshort\n");
    give(usize::MAX);
    host.run(|_| false);
    let out = "ok\nshort\nok\nchecked\n";
    assert_eq!(ended(&host, id), (Ending::Exit(0), out.into()));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A cell forked from a template and suspended before it writes refers to
/// the template's pages instead of copying them (spec `snapshots`, change
/// `add-shared-snapshots`); resumed, it writes its own copies, and the
/// template's pages stay as they were.
fn a_suspended_fork_refers_to_its_template() {
    let mut host = Host::new();
    let template = spawn(&mut host, "ballast", &[b"write", b"2"]);
    while host.output(template) != Some(b"filled\n") {
        host.step();
    }
    assert!(host.freeze(template));
    let checked = (Ending::Exit(0), "checked\n".into());
    for mode in [Resume::Lazy, Resume::Eager] {
        let id = host
            .spawn_from_template(template, true, false)
            .expect("fork");
        let snapshot = host.suspend(id).expect("live");
        let (heap, shared) = (snapshot.heap_bytes(), snapshot.shared_bytes());
        assert!(shared >= 2 << 20, "{shared} bytes shared");
        assert!(heap < 64 << 10, "{heap} bytes in the heap");
        let id = host.resume(snapshot, mode, true, false).expect("resume");
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(&host, id), checked, "{mode:?}");
    }
    let id = host
        .spawn_from_template(template, true, false)
        .expect("fork");
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), checked, "the template is unchanged");
}

fn suspended_cells_hold_no_kernel_resources() {
    let mut host = Host::new();
    let ids: Vec<u32> = (0..32).map(|_| spawn(&mut host, "chatter", &[])).collect();
    host.step();
    let snapshots: Vec<Snapshot> = ids
        .iter()
        .map(|&id| host.suspend(id).expect("live"))
        .collect();
    assert_eq!(
        host.live(),
        0,
        "no live cell, so no table, frame or tag held"
    );
    let resumed: Vec<u32> = snapshots
        .into_iter()
        .map(|s| host.resume(s, Resume::Lazy, true, false).expect("resume"))
        .collect();
    host.run(|_| false);
    for id in resumed {
        assert_eq!(host.finished(id).expect("ended").ending, Ending::Exit(0));
    }
}

fn snapshot_of_another_architecture_is_rejected() {
    let mut host = Host::new();
    let id = spawn(&mut host, "chatter", &[]);
    let mut bytes = host
        .suspend(id)
        .expect("live")
        .export(&DirectMap, crate::arch::mem::crc32c);
    let other: u16 = if crate::arch::user::MACHINE as u16 == 183 {
        62
    } else {
        183
    };
    bytes[12..14].copy_from_slice(&other.to_le_bytes());
    assert!(matches!(
        Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crate::arch::mem::crc32c),
        Err(FormatError::Machine { .. })
    ));
}

/// `counter` next to spinning cells, run on every CPU twenty slices (of
/// the boot CPU) at a time, then suspended and resumed from its snapshot's bytes, until it
/// ends: the host stops every CPU before it suspends, so the output is the
/// uninterrupted one (spec `multi-core`, a cell is stopped everywhere before
/// a snapshot).
fn suspend_between_parallel_runs_is_invisible() {
    let mut host = Host::new();
    let spinners: Vec<u32> = (0..crate::smp::count())
        .map(|_| spawn(&mut host, "spin", &[]))
        .collect();
    let mut id = spawn(&mut host, "counter", &[]);
    let mut output = Vec::new();
    loop {
        let mut slices = 0;
        host.run(|h| {
            slices += 1;
            slices > 20 || h.finished(id).is_some()
        });
        if let Some(done) = host.finished(id) {
            assert_eq!(done.ending, Ending::Exit(0));
            output.extend_from_slice(&done.output);
            break;
        }
        let snapshot = host.suspend(id).expect("the counter is live");
        output.extend_from_slice(&host.finished(id).expect("suspended").output);
        let bytes = snapshot.export(&DirectMap, crate::arch::mem::crc32c);
        let snapshot =
            Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crate::arch::mem::crc32c)
                .expect("valid");
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .expect("resume");
    }
    assert_eq!(
        alloc::string::String::from_utf8_lossy(&output),
        expected_output("counter")
    );
    for id in spinners {
        assert!(host.kill(id));
    }
}

/// Page tables a resume may build beyond those the cell had.
const TABLES: u64 = 16;

/// Spec `snapshots`, "Suspend copies no page" and "Frames given back on
/// resume" (change `incremental-suspend`): a cell with a memory limit that
/// wrote 8 MiB is suspended without taking a frame for its pages. Resumed
/// eagerly, every page is mapped at once and counted as before; lazily, a
/// page comes back on its first touch as the frame it was. Either way its
/// write after the resume takes no frame.
fn a_suspend_moves_frames_both_ways() {
    for mode in [Resume::Eager, Resume::Lazy] {
        moves_frames_both_ways(mode);
    }
}

fn moves_frames_both_ways(mode: Resume) {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"first"]);
    let quota = rhizo_cell::quota::Quota {
        memory: 32 << 20,
        ..rhizo_cell::quota::Quota::NONE
    };
    assert!(host.set_quota(id, quota));
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let charged = host.charged_frames(id).expect("live");
    let frame = host.frame_of(id, MMAP_BASE).expect("mapped");
    let free = memory::free_bytes();
    let snapshot = host.suspend(id).expect("live");
    assert!(snapshot.held_bytes() > 8 << 20, "its 8 MiB held");
    assert!(
        snapshot.heap_bytes() < 64 << 10,
        "{} bytes copied",
        snapshot.heap_bytes()
    );
    assert!(
        memory::free_bytes() + (64 << 10) >= free,
        "no frame taken for its pages"
    );
    let id = host.resume(snapshot, mode, true, false).expect("resume");
    // Its page tables are rebuilt (a resume from a file counts 7 more
    // frames here, this one 5).
    let counted = host.charged_frames(id).expect("live");
    if mode == Resume::Eager {
        assert_eq!(host.pending_pages(id), Some(0), "every page mapped at once");
        assert!(
            counted >= charged && counted <= charged + TABLES,
            "{counted} frames counted, {charged} before ({mode:?})"
        );
    } else {
        assert!(host.pending_pages(id) > Some(0), "pages wait for a touch");
    }
    while host.output(id) != Some(b"checked\n") {
        host.step();
    }
    assert_eq!(
        host.frame_of(id, MMAP_BASE),
        Some(frame),
        "its page given back as the frame it was ({mode:?})"
    );
    let after = host.charged_frames(id).expect("live");
    match mode {
        Resume::Eager => assert_eq!(after, counted, "its write took no frame"),
        Resume::Lazy => assert!(
            after <= charged + TABLES,
            "{after} frames counted, {charged} before"
        ),
    }
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "checked\n".into()));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `snapshots`, "Incremental suspend": a cell holding 8 MiB suspended,
/// resumed and suspended again after it wrote one word stores only what
/// changed, and its snapshot holds every page as written.
fn a_second_suspend_stores_only_what_changed() {
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"first"]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    while host.output(id) != Some(b"checked\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    assert!(
        snapshot.heap_bytes() < 64 << 10,
        "{} bytes stored",
        snapshot.heap_bytes()
    );
    // Its first page written once (1 + 1), the next as filled (2).
    let file = from_file(&snapshot);
    for (at, word) in [(MMAP_BASE, 2u64), (MMAP_BASE + FRAME_SIZE, 2)] {
        let page = file.page(file.find(at).expect("mapped"));
        let Data::Bytes(data) = page.data else {
            panic!("a file holds bytes");
        };
        let off = (at - page.virt) as usize;
        assert_eq!(data[off..off + 8], word.to_le_bytes(), "{at:#x}");
    }
    let id = host
        .resume(file, Resume::Eager, true, false)
        .expect("resume");
    host.run(|_| false);
    assert_eq!(ended(&host, id).0, Ending::Exit(0));
}

/// The pages of `snapshot` in ballast's 8 MiB that are not clean, by
/// address.
fn written(snapshot: &Snapshot) -> Vec<u64> {
    (0..snapshot.pages())
        .filter(|&i| !snapshot.clean(i))
        .map(|i| snapshot.page(i).virt)
        .filter(|virt| (MMAP_BASE..MMAP_BASE + (8 << 20)).contains(virt))
        .collect()
}

/// Spec `snapshots`, "First write clears the mark" and "Diff of one
/// request" (change `diff-save`), resumed both ways: a cell holding 8 MiB
/// saved with tracking, resumed, writing one word and suspended again has
/// exactly one page of its 8 MiB not clean, written in place, and a diff
/// of it holds that page, not the others.
fn a_tracked_save_marks_pages_clean() {
    let crc = crate::arch::mem::crc32c;
    for mode in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let id = spawn(&mut host, "ballast", &[b"first"]);
        while host.output(id) != Some(b"filled\n") {
            host.step();
        }
        let frame = host.frame_of(id, MMAP_BASE).expect("mapped");
        let mut snapshot = host.suspend(id).expect("live");
        let whole = snapshot.export_tracked(&DirectMap, crc, Some(7), None);
        assert_eq!(written(&snapshot), [], "all clean after the save");
        let id = host.resume(snapshot, mode, true, false).expect("resume");
        while host.output(id) != Some(b"checked\n") {
            host.step();
        }
        assert_eq!(
            host.frame_of(id, MMAP_BASE),
            Some(frame),
            "written in place ({mode:?})"
        );
        let mut snapshot = host.suspend(id).expect("live");
        assert!(
            snapshot.heap_bytes() < 64 << 10,
            "{} bytes copied",
            snapshot.heap_bytes()
        );
        let first = snapshot.find(MMAP_BASE).map(|i| snapshot.page(i).virt);
        assert_eq!(written(&snapshot), first.into_iter().collect::<Vec<_>>());
        let diff = snapshot.export_tracked(&DirectMap, crc, Some(8), Some(7));
        // The page written may be one of 2 MiB: of 8 MiB, at most it.
        assert!(
            diff.len() < whole.len() / 3,
            "a diff of {} bytes, {} whole ({mode:?})",
            diff.len(),
            whole.len()
        );
        let id = host.resume(snapshot, mode, true, false).expect("resume");
        host.run(|_| false);
        assert_eq!(ended(&host, id).0, Ending::Exit(0));
    }
}

/// Spec `snapshots`, "Untracked cells": a cell never saved with tracking
/// and writing every page after a resume has no clean page.
fn untracked_cells_have_no_clean_pages() {
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"write"]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    assert!((0..snapshot.pages()).all(|i| !snapshot.clean(i)));
    let id = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    while host.output(id) != Some(b"checked\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    assert_eq!(snapshot.export_id(), 0);
    assert!((0..snapshot.pages()).all(|i| !snapshot.clean(i)));
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    host.run(|_| false);
    assert_eq!(ended(&host, id).0, Ending::Exit(0));
}

/// A cell saved with tracking and resumed has every page clean: short of
/// frames, it still suspends, its clean pages' frames passing to the
/// snapshot as a writable page's do, none counted as a copy.
fn a_tracked_cell_short_of_frames_suspends() {
    let before = memory_balance();
    let crc = crate::arch::mem::crc32c;
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[b"first"]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let mut snapshot = host.suspend(id).expect("live");
    drop(snapshot.export_tracked(&DirectMap, crc, Some(7), None));
    let id = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    // The frames taken are listed in themselves; 1 MiB is given back,
    // room for its read-only pages, not for its 8 MiB.
    let mut taken = u64::MAX;
    while let Some(frame) = memory::alloc_for_cell(1) {
        DirectMap.write_u64(frame, taken);
        taken = frame;
    }
    for _ in 0..256 {
        let next = DirectMap.read_u64(taken);
        memory::with_frames(|f| f.free_contiguous(taken, 1));
        taken = next;
    }
    let snapshot = host.suspend(id);
    while taken != u64::MAX {
        let next = DirectMap.read_u64(taken);
        memory::with_frames(|f| f.free_contiguous(taken, 1));
        taken = next;
    }
    let snapshot = snapshot.expect("suspended: its clean pages need no copy");
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "checked\n".into()));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// `diff`, a diff of `snapshot` against `base` (a whole file), rebuilt as
/// the host does: page for page, what a whole save of `snapshot` holds,
/// the cell's memory. Returns the rebuilt file.
fn rebuilt_is_whole(snapshot: &Snapshot, base: &[u8], diff: &[u8]) -> Vec<u8> {
    let crc = crate::arch::mem::crc32c;
    let machine = crate::arch::user::MACHINE;
    let named = rhizo_snapshot::name_base(diff, &[1; 64], crc).expect("a diff");
    let rebuilt = rhizo_snapshot::rebuild(&named, base, crc).expect("rebuilt");
    let got = Snapshot::from_bytes(rebuilt.clone(), machine, crc).expect("valid");
    let whole = from_file(snapshot);
    assert_eq!(got.pages(), whole.pages());
    for i in 0..whole.pages() {
        assert_eq!(got.page(i), whole.page(i), "page {i}");
    }
    rebuilt
}

/// The pages of `snapshot` that are not writable, not write-or-execute
/// and not clean, by address: what a diff of it holds that the cell could
/// not write.
fn read_only_changed(snapshot: &Snapshot) -> Vec<u64> {
    let fixed = |i| {
        let f = snapshot.page(i).flags;
        !f.is_writable() && !f.contains(PageFlags::WRITE_OR_EXEC)
    };
    (0..snapshot.pages())
        .filter(|&i| !snapshot.clean(i) && fixed(i))
        .map(|i| snapshot.page(i).virt)
        .collect()
}

/// `keeper` run with `mode` to `ready`, saved there with tracking (export
/// id 7) and resumed `how`: its identifier and the file.
fn keeper_saved(host: &mut Host, mode: &[u8], how: Resume) -> (u32, Vec<u8>) {
    let crc = crate::arch::mem::crc32c;
    let id = spawn(host, "keeper", &[mode, b"await"]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    let mut snapshot = host.suspend(id).expect("live");
    let base = snapshot.export_tracked(&DirectMap, crc, Some(7), None);
    assert_eq!(read_only_changed(&snapshot), [], "every page kept but wx");
    (
        host.resume(snapshot, how, true, false).expect("resume"),
        base,
    )
}

/// Runs `id` until it printed `done`, suspends it and checks its diff
/// against `base`; returns the snapshot and the read-only pages it holds
/// as changed. The cell waits there until [`keeper_end`].
fn keeper_done(host: &mut Host, id: u32, base: &[u8]) -> (Snapshot, Vec<u64>) {
    let crc = crate::arch::mem::crc32c;
    while !host.output(id).is_some_and(|o| o.ends_with(b"done\n")) {
        host.step();
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
    }
    let mut snapshot = host.suspend(id).expect("live");
    let changed = read_only_changed(&snapshot);
    let diff = snapshot.export_tracked(&DirectMap, crc, None, Some(7));
    rebuilt_is_whole(&snapshot, base, &diff);
    (snapshot, changed)
}

/// Spec `snapshots`, "Unchanged read-only pages" and "Changed behind
/// read-only permissions" (change `smaller-diffs`, design D3): `keeper`,
/// saved with tracking, changes its read-only pages each way it can, and
/// the diff rebuilt against the first save is the cell's memory, page for
/// page. A page changed is not kept, and nothing else is: with nothing
/// changed, a diff holds no read-only page. A page marked to be wiped
/// (change `wiped-pages-are-never-clean`) is changed too.
fn read_only_pages_changed_between_saves() {
    let cases: &[(&[u8], Resume, bool)] = &[
        (b"none", Resume::Eager, false),
        (b"none", Resume::Lazy, false),
        (b"mprotect", Resume::Eager, true),
        (b"mprotect", Resume::Lazy, true),
        (b"protnone", Resume::Eager, true),
        (b"remap", Resume::Eager, true),
        (b"kernel", Resume::Eager, false),
        (b"wx", Resume::Eager, false),
        (b"file", Resume::Eager, false),
        (b"wipe", Resume::Eager, true),
        (b"wipe", Resume::Lazy, true),
    ];
    for &(mode, how, one) in cases {
        let mut host = Host::new();
        let (id, base) = keeper_saved(&mut host, mode, how);
        let (snapshot, changed) = keeper_done(&mut host, id, &base);
        let what = core::str::from_utf8(mode).unwrap();
        assert_eq!(changed.len(), one as usize, "{what} {how:?}: {changed:x?}");
        keeper_end(&mut host, snapshot, how);
    }
}

/// Which save a kept page refers to (design D2 of `smaller-diffs`): a
/// fork of a tracked cell, its copies each changing a read-only page; an
/// ordinary save between two tracked ones; and a second tracked save,
/// against which a diff of nothing changed holds no read-only page. Each
/// diff rebuilt is the cell's memory.
fn kept_pages_through_forks_and_saves() {
    let crc = crate::arch::mem::crc32c;
    let mut host = Host::new();
    let (id, base) = keeper_saved(&mut host, b"mprotect", Resume::Eager);
    let child = host.fork(id, 1).expect("forked")[0];
    for cell in [id, child] {
        let (snapshot, changed) = keeper_done(&mut host, cell, &base);
        assert_eq!(changed.len(), 1, "{changed:x?}");
        keeper_end(&mut host, snapshot, Resume::Eager);
    }
    let (id, base) = keeper_saved(&mut host, b"none", Resume::Lazy);
    let (mut snapshot, _) = keeper_done(&mut host, id, &base);
    drop(snapshot.export(&DirectMap, crc));
    let diff = snapshot.export_tracked(&DirectMap, crc, Some(8), Some(7));
    let second = rebuilt_is_whole(&snapshot, &base, &diff);
    let id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    host.step();
    let mut snapshot = host.suspend(id).expect("live");
    assert_eq!(read_only_changed(&snapshot), []);
    let diff = snapshot.export_tracked(&DirectMap, crc, None, Some(8));
    rebuilt_is_whole(&snapshot, &second, &diff);
    keeper_end(&mut host, snapshot, Resume::Lazy);
}

/// `ballast` run with `mode` to `filled`, saved there with tracking
/// (export id 7) and resumed `how`, then run to `checked` and suspended:
/// the snapshot, its diff against the first save checked whole, and the
/// diff's length.
fn ballast_diffed(host: &mut Host, mode: &[u8], how: Resume) -> (Snapshot, usize) {
    diffed(host, "ballast", mode, how)
}

/// [`ballast_diffed`] of cell `name`, which prints as `ballast` does.
fn diffed(host: &mut Host, name: &str, mode: &[u8], how: Resume) -> (Snapshot, usize) {
    let crc = crate::arch::mem::crc32c;
    let id = spawn(host, name, &[mode]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let mut snapshot = host.suspend(id).expect("live");
    let base = snapshot.export_tracked(&DirectMap, crc, Some(7), None);
    let id = host.resume(snapshot, how, true, false).expect("resume");
    while host.output(id) != Some(b"checked\n") {
        host.step();
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
    }
    let mut snapshot = host.suspend(id).expect("live");
    let diff = snapshot.export_tracked(&DirectMap, crc, None, Some(7));
    rebuilt_is_whole(&snapshot, &base, &diff);
    (snapshot, diff.len())
}

/// Resumes `ballast`'s `snapshot` `how` and runs it to its end.
fn ballast_end(host: &mut Host, snapshot: Snapshot, how: Resume) {
    let id = host.resume(snapshot, how, true, false).expect("resume");
    host.run(|_| false);
    assert_eq!(ended(host, id).0, Ending::Exit(0));
}

/// The 4 KiB pages from `MMAP_BASE`, `pages` of them.
fn small_pages(pages: u64) -> Vec<u64> {
    (0..pages).map(|i| MMAP_BASE + i * FRAME_SIZE).collect()
}

/// Spec `snapshots`, "One byte of a 2 MiB page" (change `smaller-diffs`,
/// design D1): a cell holding 8 MiB in 2 MiB pages, saved with tracking,
/// resumed and writing one word, has one 4 KiB page changed, and the diff
/// holds it, not its 2 MiB page.
fn a_one_word_write_diffs_one_small_page() {
    for how in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let (snapshot, diff) = ballast_diffed(&mut host, b"first", how);
        assert_eq!(written(&snapshot), small_pages(1), "{how:?}");
        let at = snapshot.find(MMAP_BASE).expect("mapped");
        assert_eq!(snapshot.page(at).size, PageSize::Small, "{how:?}");
        assert!(diff < 256 << 10, "a diff of {diff} bytes ({how:?})");
        ballast_end(&mut host, snapshot, how);
    }
}

/// Design D1 of `smaller-diffs`, on several CPUs: two threads of a cell
/// saved with tracking write pages of the same clean 2 MiB page at once.
/// Every write is kept; the diff holds the 4 KiB pages written, and
/// rebuilt is the cell's memory.
fn two_threads_write_one_clean_large_page() {
    for how in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        for (mode, pages) in [(&b"two"[..], 16), (b"twomany", 80)] {
            let (snapshot, _) = diffed(&mut host, "copies", mode, how);
            assert_eq!(written(&snapshot), small_pages(pages), "{how:?}");
            ballast_end(&mut host, snapshot, how);
        }
    }
}

/// `copies rounds` with `args`, saved with tracking at `filled` and after
/// each of its three rounds, then resumed `how` (with a memory limit of
/// `limit` MiB, if any, checked to count as much after each resume but
/// the first as before the suspend): for each round, whether the first 2 MiB was one
/// page when suspended, and the bytes of it written since the save before.
fn rounds(host: &mut Host, args: &[&[u8]], how: Resume, limit: Option<u64>) -> Vec<(bool, u64)> {
    let crc = crate::arch::mem::crc32c;
    let mut id = spawn(host, "copies", &[&[&b"rounds"[..]][..], args].concat());
    let mut out = Vec::new();
    for save in 1..=4 {
        let line: &[u8] = if save == 1 { b"filled\n" } else { b"round\n" };
        while host.output(id) != Some(line) {
            host.step();
            assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
        }
        if let Some(mib) = limit {
            let quota = rhizo_cell::quota::Quota {
                memory: mib << 20,
                ..rhizo_cell::quota::Quota::DEFAULT
            };
            assert!(host.set_quota(id, quota));
        }
        let before = host.counted_frames(id).expect("live");
        let mut snapshot = host.suspend(id).expect("live");
        let first = MMAP_BASE..MMAP_BASE + (2 << 20);
        let bytes = written(&snapshot)
            .into_iter()
            .filter(|at| first.contains(at))
            .map(|at| {
                snapshot
                    .page(snapshot.find(at).expect("mapped"))
                    .size
                    .bytes()
            })
            .sum();
        let at = snapshot.find(MMAP_BASE).expect("mapped");
        let whole = snapshot.page(at).size == PageSize::Large;
        if save > 1 {
            out.push((whole, bytes));
        }
        let since = (save > 1).then_some(save - 1);
        drop(snapshot.export_tracked(&DirectMap, crc, Some(save), since));
        id = host.resume(snapshot, how, true, false).expect("resume");
        // From the second: its program's pages, shared until its first
        // suspend, are its own from then on.
        if limit.is_some() && save > 1 {
            let after = host.counted_frames(id).expect("live");
            let diff = after.abs_diff(before);
            assert!(diff <= 2, "save {save}: {before} then {after} ({how:?})");
        }
    }
    host.run(|_| false);
    assert_eq!(ended(host, id).0, Ending::Exit(0), "{args:?}");
    out
}

/// Spec `snapshots`, "A large page written densely" (change
/// `smaller-diffs`, design D1): a 2 MiB page with `JOIN` or more of its
/// pages written since the last tracked save is one page again after the
/// next, so the round after holds it whole; the save after that marks it
/// clean, and the next write splits it again.
fn dense_pages_join_at_the_next_tracked_save() {
    let join = rhizo_snapshot::JOIN as u64;
    for pages in [join, 512] {
        let n = alloc::format!("{pages}");
        for how in [Resume::Eager, Resume::Lazy] {
            let mut host = Host::new();
            let got = rounds(&mut host, &[n.as_bytes()], how, None);
            let split = pages * FRAME_SIZE;
            let want = [(false, split), (true, 2 << 20), (false, split)];
            assert_eq!(got, want, "{pages} pages, {how:?}");
        }
    }
}

/// Spec `snapshots`, "A large page written in one place per save": below
/// `JOIN` pages a round, a 2 MiB page stays in 4 KiB pages save after
/// save, and each diff holds only the pages written.
fn pages_written_sparsely_never_join() {
    for pages in [1, rhizo_snapshot::JOIN as u64 - 1] {
        let n = alloc::format!("{pages}");
        for how in [Resume::Eager, Resume::Lazy] {
            let mut host = Host::new();
            let got = rounds(&mut host, &[n.as_bytes()], how, None);
            assert_eq!(
                got,
                [(false, pages * FRAME_SIZE); 3],
                "{pages} pages, {how:?}"
            );
        }
    }
}

/// Design D1 of `smaller-diffs` with a wipe range (design D22 of
/// `add-cell-hierarchy`): a part of a clean 2 MiB page cannot be marked,
/// and once its first write split it, a page with a part marked is never
/// joined, however much of the rest is written; every page but the
/// marked one keeps its contents.
fn a_page_wiped_in_part_never_joins() {
    for how in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let got = rounds(&mut host, &[b"512", b"wipe"], how, None);
        assert!(got.iter().all(|&(whole, _)| !whole), "{got:?} ({how:?})");
    }
}

/// Design D1 of `smaller-diffs` with a memory limit (change
/// `count-restored-cells`): a page joined at the resume counts as its
/// frames, before and after it comes back, and a fork of the cell while
/// its pages are still coming back keeps them all.
fn a_joined_page_comes_back_counted_and_forked() {
    for how in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let got = rounds(&mut host, &[b"512"], how, Some(32));
        assert!(got[1].0, "joined ({how:?})");
    }
    // Forked at once after a lazy resume that joins.
    let crc = crate::arch::mem::crc32c;
    let mut host = Host::new();
    let id = spawn(&mut host, "copies", &[b"rounds", b"512"]);
    let mut id = id;
    for line in [&b"filled\n"[..], b"round\n"] {
        while host.output(id) != Some(line) {
            host.step();
        }
        let mut snapshot = host.suspend(id).expect("live");
        let save = if line == b"filled\n" { 1 } else { 2 };
        let since = (save > 1).then_some(save - 1);
        drop(snapshot.export_tracked(&DirectMap, crc, Some(save), since));
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .expect("resume");
    }
    let copy = host.fork(id, 1).expect("a copy")[0];
    host.run(|_| false);
    for cell in [id, copy] {
        assert_eq!(ended(&host, cell).0, Ending::Exit(0));
    }
}

/// A run a tracked save joined that cannot come back whole (design D1 of
/// `smaller-diffs`): one of its frames is shared when the cell is resumed
/// (as a fork or a volume may share it), so the first fault in the run, or
/// the eager resume, finds it refused; its pages come back one by one, the
/// page is still in 4 KiB pages at the next save, and the cell reads back
/// every page it wrote.
fn a_joined_run_refused_comes_back_page_by_page() {
    use crate::cell::KernelFrames;
    use rhizo_mm::cow::Frames;
    let crc = crate::arch::mem::crc32c;
    for how in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let mut id = spawn(&mut host, "copies", &[b"rounds", b"512"]);
        let mut shared = None;
        for save in 1..=3 {
            let line: &[u8] = if save == 1 { b"filled\n" } else { b"round\n" };
            while host.output(id) != Some(line) {
                host.step();
                assert!(host.finished(id).is_none(), "{:?}", ended(&host, id));
            }
            let mut snapshot = host.suspend(id).expect("live");
            let at = snapshot.find(MMAP_BASE).expect("mapped");
            if save == 3 {
                assert_eq!(snapshot.page(at).size, PageSize::Small, "{how:?}");
            }
            let since = (save > 1).then_some(save - 1);
            drop(snapshot.export_tracked(&DirectMap, crc, Some(save), since));
            if save == 2 {
                assert!(snapshot.joined(at).is_none(), "not before give_back");
                let Data::Frame(phys) = snapshot.page(at + 7).data else {
                    panic!("a frame");
                };
                KernelFrames.share(phys, PageSize::Small);
                shared = Some(phys);
            }
            id = host.resume(snapshot, how, true, false).expect("resume");
        }
        host.run(|_| false);
        assert_eq!(ended(&host, id).0, Ending::Exit(0), "{how:?}");
        KernelFrames.free(shared.expect("shared"), PageSize::Small);
    }
}

/// Resumes `keeper`'s `snapshot` `how`, lets it check its pages and runs
/// it to its end.
fn keeper_end(host: &mut Host, snapshot: Snapshot, how: Resume) {
    let id = host.resume(snapshot, how, true, false).expect("resume");
    assert!(host.write_file(id, b"/check", b""));
    while host.finished(id).is_none() {
        host.step();
    }
    assert_eq!(ended(host, id), (Ending::Exit(0), "".into()));
}

/// An idle cell holding an 8 MiB file, and the kernel's frames that cells
/// may not take: their reserve, which the kernel heap draws on.
fn idle_with_large_file(host: &mut Host) -> (u32, u64) {
    let id = spawn(host, "idle", &[]);
    while host.output(id) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.write_file(id, b"/big", &alloc::vec![7; 8 << 20]));
    (id, memory::with_frames(|f| memory::kept_frames(f)).unwrap())
}

/// Suspending copies a cell's files into its snapshot once, encoded in
/// place: with room for one copy (12 MiB above the kernel's reserve), a
/// cell holding an 8 MiB file suspends, where encoding it apart (growing
/// to twice its size) and copying it ended the kernel; then it resumes
/// with its file.
fn large_files_suspend_with_one_copy_of_room() {
    let before = memory_balance();
    let mut host = Host::new();
    let (id, kept) = idle_with_large_file(&mut host);
    let room = kept as usize + (12 << 20) / FRAME_SIZE as usize;
    let snapshot = short_of_frames(room, || host.suspend(id));
    let snapshot = snapshot.expect("suspended: room for one copy of its files");
    let id = host
        .resume(snapshot, Resume::Eager, true, false)
        .expect("resume");
    let big = host.read_file(id, b"/big").expect("live").expect("kept");
    assert!(big.len() == 8 << 20 && big.iter().all(|&b| b == 7));
    drop(big);
    assert!(host.kill(id));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A file whose files the kernel has no room to decode (they are copied
/// as they are checked) is refused `NoMemory`, where decoding it ended the
/// kernel; with room, it reads. A file of 8 MiB of pages and few files
/// reads with 2 MiB of room: its pages are not copied.
fn a_file_with_no_room_to_decode_is_refused() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let pages = snapshot.export(&DirectMap, arch::mem::crc32c);
    drop(snapshot);
    assert!(pages.len() > 8 << 20);
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap() as usize;
    let room = kept + (2 << 20) / FRAME_SIZE as usize;
    let read = short_of_frames(room, || host.read_snapshot(pages).is_ok());
    assert!(read, "its pages need no room");
    let (id, _) = idle_with_large_file(&mut host);
    let snapshot = host.suspend(id).expect("live");
    let bytes = snapshot.export(&DirectMap, arch::mem::crc32c);
    drop(snapshot);
    let copy = bytes.clone();
    let read = short_of_frames(512, || host.read_snapshot(copy).err());
    assert_eq!(read, Some(FormatError::NoMemory));
    assert!(host.read_snapshot(bytes).is_ok(), "with room");
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A file, a cell's and a bundle's, read in parts (design D6 of
/// `speed-up-snapshot-transfers`): its pages move into frames, with none
/// left in the kernel's heap, and the cell loaded from it holds what it
/// held. One with a wrong last byte, or let go half way, leaves nothing;
/// one whose frames run short half way gives them back and reads whole.
fn a_file_read_in_parts_leaves_nothing_behind() {
    use crate::cell::{File, Read, Unread};
    let empty = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "ballast", &[]);
    while host.output(id) != Some(b"filled\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let file = snapshot.export(&DirectMap, arch::mem::crc32c);
    drop(snapshot);
    let members = [(None, file.clone())];
    let bundle = rhizo_snapshot::bundle::encode(arch::user::MACHINE, &members, arch::mem::crc32c);
    drop(members);
    let before = memory_balance();
    for bytes in [&file, &bundle] {
        let sum = arch::mem::crc32c(&bytes[..bytes.len() - 4]);
        let start = |host: &Host| host.start_reading(bytes.clone(), sum).expect("whole");
        let mut wrong = bytes.clone();
        *wrong.last_mut().unwrap() ^= 1;
        assert_eq!(
            host.start_reading(wrong, sum).err(),
            Some(Unread::Cell(FormatError::Checksum))
        );
        assert_eq!(memory_balance(), before, "a wrong last byte");
        // One step each time, then let go with some pages moved.
        let mut reading = start(&host);
        for _ in 0..4 {
            reading = match reading.on(0) {
                Ok(Read::Part(reading)) => reading,
                other => panic!("4 parts read 8 MiB: {other:?}"),
            };
        }
        drop(reading);
        assert_eq!(memory_balance(), before, "let go half way");
    }
    let whole = |mut reading: crate::cell::Reading| loop {
        reading = match reading.on(0) {
            Ok(Read::Part(reading)) => reading,
            Ok(Read::Whole(file)) => return file,
            Err(e) => panic!("{e:?}"),
        };
    };
    let sum = arch::mem::crc32c(&file[..file.len() - 4]);
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap() as usize;
    let room = kept + (6 << 20) / FRAME_SIZE as usize;
    let copy = file.clone();
    let short = short_of_frames(room, || {
        whole(host.start_reading(copy, sum).expect("whole"))
    });
    match short {
        File::Cell(s) => assert!(!s.refers() && s.heap_bytes() > 8 << 20),
        File::Tree(_) => panic!("a cell's file"),
    }
    let reading = host.start_reading(file.clone(), sum).expect("whole");
    let File::Cell(s) = whole(reading) else {
        panic!("a cell's file");
    };
    assert!(s.shared_bytes() > 8 << 20 && s.heap_bytes() < 1 << 20);
    assert_eq!(
        s.export(&DirectMap, arch::mem::crc32c),
        file,
        "the same file"
    );
    let id = host.load_template(s).expect("memory for a template");
    let read = host.template_snapshot(id).expect("a template");
    let again = host
        .resume(read, Resume::Eager, true, true)
        .expect("memory");
    host.drop_template(id);
    assert!(host.kill(again));
    let sum = arch::mem::crc32c(&bundle[..bundle.len() - 4]);
    let reading = host.start_reading(bundle.clone(), sum).expect("whole");
    let File::Tree(members) = whole(reading) else {
        panic!("a bundle");
    };
    let ids = host.load_members(members, &mut Binds::default());
    assert!(
        host.kill_tree(ids.expect("loaded")[0], rhizo_cap::Actor::Host)
            .is_ok()
    );
    drop((host, file, bundle));
    assert_eq!(memory_balance(), empty, "every frame back");
}

/// A small file full of holes (24 files of 256 MiB with one block each:
/// 1.7 MiB of snapshot, 12 MiB of block lists once decoded) is refused
/// `NoMemory`, alone and as a bundle, with room for its bytes and not for
/// its lists, where decoding it ended the kernel; with room for both, it
/// loads.
fn a_file_of_holes_with_no_room_to_decode_is_refused() {
    let before = memory_balance();
    let mut host = Host::new();
    let mut files = rhizo_fs::Fs::new();
    let create = rhizo_fs::OpenFlags {
        write: true,
        create: true,
        ..Default::default()
    };
    for i in 0..24 {
        let fd = files.open(None, &[b'/', b'a' + i], create, 1).unwrap();
        let end = Some(rhizo_fs::DATA_MAX - 1);
        assert_eq!(files.write(fd, b"x", end), Ok(1));
        files.close(fd).unwrap();
    }
    let image = crate::cell::test_image("idle");
    let id = host.spawn_with_files(image, &[b"idle"], files, true, false);
    let id = id.expect("spawn");
    while host.output(id) != Some(b"idle\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let bytes = snapshot.export(&DirectMap, arch::mem::crc32c);
    drop(snapshot);
    assert!(bytes.len() < 3 << 20, "{} bytes", bytes.len());
    let bundle = rhizo_snapshot::bundle::encode(
        arch::user::MACHINE,
        &[(None, bytes.clone())],
        arch::mem::crc32c,
    );
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap() as usize;
    let room = |mib: usize| kept + (mib << 20) / FRAME_SIZE as usize;
    let copy = bytes.clone();
    let read = short_of_frames(room(4), || host.read_snapshot(copy).err());
    assert_eq!(read, Some(FormatError::NoMemory));
    let loaded = short_of_frames(room(6), || {
        host.load_bundle(&bundle, &mut Binds::default()).is_ok()
    });
    assert!(!loaded, "a bundle of it");
    assert_eq!(host.live(), 0, "nothing made");
    let read = short_of_frames(room(32), || host.read_snapshot(bytes).is_ok());
    assert!(read, "with room");
    let ids = short_of_frames(room(40), || {
        host.load_bundle(&bundle, &mut Binds::default()).ok()
    });
    assert!(host.kill(ids.expect("a bundle, with room")[0]));
    drop((host, bundle));
    assert_eq!(memory_balance(), before, "every frame back");
}

/// The export of an idle cell, which holds no socket and no handle, with
/// `section` in place of its files (0), sockets (1) or handles (2).
fn forged(which: usize, section: &[u8]) -> alloc::vec::Vec<u8> {
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    while host.output(id) != Some(b"idle\n") {
        host.step();
    }
    let snapshot = host.suspend(id).expect("live");
    let mut bytes = snapshot.export(&DirectMap, arch::mem::crc32c);
    let old = snapshot.files_bytes().len();
    let at = bytes.windows(old).position(|w| w == snapshot.files_bytes());
    let mut at = at.expect("its files") - 8;
    drop(snapshot);
    let len = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    for _ in 0..which {
        at += 8 + len(at);
    }
    let old = at..at + 8 + len(at);
    let size = (section.len() as u64).to_le_bytes();
    bytes.splice(old, [&size[..], section].concat());
    let end = bytes.len() - 4;
    let crc = arch::mem::crc32c(&bytes[..end]);
    bytes[end..].copy_from_slice(&crc.to_le_bytes());
    bytes
}

/// What reading `bytes` fails with, if it does, with `mib` MiB free above
/// the kernel's reserve.
fn read_with_room(mib: usize, bytes: alloc::vec::Vec<u8>) -> Option<FormatError> {
    let host = Host::new();
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap() as usize;
    let room = kept + (mib << 20) / FRAME_SIZE as usize;
    short_of_frames(room, || host.read_snapshot(bytes).err())
}

/// The export of an idle cell with `inodes`, `slots` of them, as its inode
/// table and nothing open in place of its files: refused `NoMemory` with
/// room for its bytes and not for its table once decoded; with room, it
/// reads.
fn refused_with_no_room_for_inodes(slots: usize, inodes: &[u8]) {
    // Working directory, the inodes, no descriptions, descriptors or
    // objects, and no input.
    let ends = [&[0; 4], &(slots as u32).to_le_bytes()[..], inodes].concat();
    let bytes = forged(0, &[&ends[..], &[0; 12], &[0xff; 4]].concat());
    assert!(bytes.len() < 7 << 19, "{} bytes", bytes.len());
    let read = read_with_room(4, bytes.clone());
    assert_eq!(read, Some(FormatError::NoMemory));
    assert_eq!(read_with_room(64, bytes), None, "with room");
}

/// A sockets section of 1 MiB that says it has a million records is
/// refused before room is taken for them: 128 MiB, which ended the kernel.
fn forged_socket_counts_are_refused_first() {
    let mut section = alloc::vec![0; 4 + (1 << 20)];
    section[..4].copy_from_slice(&(1u32 << 20).to_le_bytes());
    let read = read_with_room(4, forged(1, &section));
    assert_eq!(read, Some(FormatError::BadSockets));
}

/// The same for a handles section of 12 MiB that says it has a message for
/// each 8 bytes, with no endpoint for them to wait on: 48 MiB.
fn forged_message_counts_are_refused_first() {
    let mut section = alloc::vec![0; 8 + (12 << 20)];
    section[4..8].copy_from_slice(&(3u32 << 19).to_le_bytes());
    let read = read_with_room(25, forged(2, &section));
    assert_eq!(read, Some(FormatError::BadHandles));
}

/// A free slot of the inode table is one byte in the file and 8 in the
/// kernel: 1 MiB of them ended it with 4 MiB free.
fn free_inodes_with_no_room_to_decode_are_refused() {
    let free = 1 << 20;
    // An empty root (its kind, one link, its parent and no names).
    let mut inodes = alloc::vec![0; 14 + free];
    (inodes[0], inodes[2]) = (1, 1);
    refused_with_no_room_for_inodes(1 + free, &inodes);
}

/// A name takes a few bytes in the file, and an entry and an allocation in
/// the kernel: 100,000 empty files ended it with 4 MiB free.
fn names_with_no_room_to_decode_are_refused() {
    let n = 100_000u32;
    let mut inodes = alloc::vec![1, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    inodes.extend_from_slice(&n.to_le_bytes());
    for i in 1..=n {
        inodes.extend_from_slice(&6u16.to_le_bytes());
        inodes.extend_from_slice(alloc::format!("{i:06}").as_bytes());
        inodes.extend_from_slice(&i.to_le_bytes());
    }
    for _ in 0..n {
        inodes.extend_from_slice(&[1, 1, 1, 0, 0, 0]);
        inodes.extend_from_slice(&[0; 12]); // size, blocks
    }
    refused_with_no_room_for_inodes(1 + n as usize, &inodes);
}

/// `file` with a page of ones at the start of the KV range, sealed again.
fn with_kv_page(file: &[u8]) -> Vec<u8> {
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().expect("4 bytes"));
    let u64_at = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().expect("8 bytes"));
    let ranges = usize::from(u16::from_le_bytes([file[14], file[15]]));
    let (pages, threads) = (u32_at(16) as usize, u32_at(20) as usize);
    // Its header, state, threads (107 words each) and ranges come first.
    let records = 24 + 64 + threads * 107 * 8 + ranges * 16;
    let data = records + pages * 24;
    let virt = |i: usize| u64_at(records + i * 24);
    let offset = |i: usize| u64_at(records + i * 24 + 8);
    // The stack is above the range: some page follows it.
    let next = (0..pages)
        .find(|&i| virt(i) > rhizo_cell::KV_BASE)
        .expect("a stack");
    let at = data + offset(next) as usize;
    let mut out = file[..records + next * 24].to_vec();
    out[16..20].copy_from_slice(&(pages as u32 + 1).to_le_bytes());
    // The stack's record, with its permissions, at the range's start.
    let mut record = file[records + next * 24..][..24].to_vec();
    record[..8].copy_from_slice(&rhizo_cell::KV_BASE.to_le_bytes());
    record[16] = 0; // 4 KiB
    out.extend_from_slice(&record);
    for i in next..pages {
        let mut record = file[records + i * 24..][..24].to_vec();
        record[8..16].copy_from_slice(&(offset(i) + 4096).to_le_bytes());
        out.extend_from_slice(&record);
    }
    out.extend_from_slice(&file[data..at]);
    out.extend_from_slice(&[1; 4096]);
    out.extend_from_slice(&file[at..file.len() - 4]);
    let sum = crate::arch::mem::crc32c(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

/// Hostile (spec `snapshots`, "Pages in the KV range of a file"): a file
/// without handles that holds a page in the range kept for a suspended
/// cell's model KV. The cell does not have it, loaded eagerly, lazily or
/// from a template, and takes the memory it takes without it.
fn a_file_puts_no_page_in_the_kv_range() {
    let crc = crate::arch::mem::crc32c;
    let mut host = Host::new();
    let id = spawn(&mut host, "peek", &[b"kv"]);
    let snapshot = host.suspend(id).expect("suspend");
    let plain = snapshot.export(&DirectMap, crc);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let forged = with_kv_page(&plain);
    let load = |file: &[u8]| {
        let mut s =
            Snapshot::from_bytes(file.to_vec(), crate::arch::user::MACHINE, crc).expect("valid");
        s.cap_quota(rhizo_cell::quota::Quota::DEFAULT); // as the control kernel does
        s
    };
    assert_eq!(load(&forged).pages(), load(&plain).pages() + 1);
    // Frames counted, and pages still in the file.
    let mut taken = Vec::new();
    for file in [&plain, &forged] {
        for mode in [Resume::Eager, Resume::Lazy] {
            let id = host.resume(load(file), mode, true, false).expect("resume");
            taken.push((host.counted_frames(id), host.pending_pages(id)));
            host.run(|_| false);
            assert_eq!(ended(&host, id).0, Ending::Fault, "{mode:?}");
        }
        let template = host
            .load_template(load(file))
            .unwrap_or_else(|_| panic!("not loaded"));
        let id = host
            .spawn_from_template(template, true, false)
            .expect("a copy");
        host.run(|_| false);
        assert_eq!(ended(&host, id).0, Ending::Fault, "a template's copy");
        assert!(host.drop_template(template));
    }
    assert_eq!(taken[..2], taken[2..], "the page is counted");
}
