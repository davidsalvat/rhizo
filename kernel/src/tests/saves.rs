//! Saves read from a cell's own pages while the cell goes on (design D7 of
//! `speed-up-snapshot-transfers`, spec `snapshots`).

use super::*;
use crate::cell::Saved;
use rhizo_cell::MMAP_BASE;
use rhizo_cell::quota::RESERVE;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_save_is_of_the_cell_as_it_was_suspended),
    ktest_case!(a_save_keeps_pages_only_the_file_holds),
    ktest_case!(a_save_outlives_its_cell_and_its_template),
    ktest_case!(every_way_out_gives_back_what_was_set_aside),
    ktest_case!(a_resume_refused_leaves_the_save_and_the_cell),
    ktest_case!(a_resume_asks_for_the_files_the_save_has),
    ktest_case!(a_saved_cell_changes_domain_without_a_copy),
];

/// Where the cell goes on, of a save: in the middle of its checksum, or
/// between that and its first byte.
const WHEN: [bool; 2] = [false, true];

/// The file `snapshot` is saved in at once.
fn whole(snapshot: &Snapshot) -> Vec<u8> {
    snapshot.export(&DirectMap, crate::arch::mem::crc32c)
}

/// A save of `snapshot`, its checksum taken, or a step of it unless
/// `summed`.
fn begun(snapshot: &mut Snapshot, summed: bool) -> Saved {
    let mut saved = Saved::of_cell(snapshot, |s| s.outgoing()).expect("it fits");
    while saved.sum(Some(snapshot), 0).is_none() && summed {}
    saved
}

/// The rest of `saved`: the file it sends.
fn sent(saved: &mut Saved, theirs: Option<&Snapshot>) -> Vec<u8> {
    let crc = saved.sum(theirs, u64::MAX).expect("all read");
    let mut file = Vec::new();
    while saved.sent() < saved.len() {
        // Uneven, as a socket takes them.
        let mut take = |b: &[u8]| {
            let n = b.len().min(100_003);
            file.extend_from_slice(&b[..n]);
            n
        };
        saved.send(theirs, &mut take).expect("unchanged");
    }
    assert!(file.ends_with(&crc.to_le_bytes()), "the checksum recorded");
    file
}

/// Frees what `saved` holds as the control kernel does.
fn freed(mut saved: Saved) {
    let mut below = saved.pages();
    while !saved.free(&mut below, 0) {}
}

/// Resumes the cell of `snapshot`, which `saved` reads.
fn resumed(host: &mut Host, saved: &mut Saved, snapshot: Snapshot, how: Resume) -> u32 {
    let own = host.beside(saved, snapshot).expect("both fit");
    let id = host.resume(own, how, true, false).expect("resume");
    saved.keep(host.take_lent().expect("lent"));
    id
}

/// Saves suspended `snapshot`, resumes the cell meanwhile and lets `go` end
/// it: the file is the one a save at once makes.
fn goes_on(
    host: &mut Host,
    mut snapshot: Snapshot,
    summed: bool,
    how: Resume,
    go: impl FnOnce(&mut Host, u32),
) {
    let file = whole(&snapshot);
    let mut saved = begun(&mut snapshot, summed);
    let id = resumed(host, &mut saved, snapshot, how);
    go(host, id);
    assert!(sent(&mut saved, None) == file, "the file is of before");
    freed(saved);
}

/// `name` run until it printed `said`, and suspended.
fn stopped(host: &mut Host, name: &str, args: &[&[u8]], said: &[u8]) -> Snapshot {
    let id = spawn(host, name, args);
    while host.output(id) != Some(said) {
        host.step();
    }
    host.suspend(id).expect("live")
}

/// Spec `snapshots`, "A cell resumed during its save": each way a page is
/// written once the cell goes on. By the cell: every page, one of a 2 MiB
/// page, one made writable again, mapped again, wiped, run. By the kernel:
/// for a system call, into a file it maps, and a signal's frame.
fn a_save_is_of_the_cell_as_it_was_suspended() {
    let before = memory_balance();
    let aside = RESERVE.frames();
    let ends = |host: &mut Host, id| {
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(host, id), (Ending::Exit(0), "checked\n".into()));
    };
    for summed in WHEN {
        for how in [Resume::Eager, Resume::Lazy] {
            for mode in [&b"write"[..], b"first"] {
                let mut host = Host::new();
                let snapshot = stopped(&mut host, "ballast", &[mode], b"filled\n");
                goes_on(&mut host, snapshot, summed, how, ends);
            }
        }
        for mode in [
            &b"mprotect"[..],
            b"remap",
            b"kernel",
            b"wx",
            b"file",
            b"wipe",
        ] {
            let mut host = Host::new();
            let snapshot = stopped(&mut host, "keeper", &[mode, b"await"], b"ready\n");
            goes_on(&mut host, snapshot, summed, Resume::Lazy, |host, id| {
                while !host.output(id).is_some_and(|o| o.ends_with(b"done\n")) {
                    host.step();
                    assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
                }
                // It wipes for a copy or a resume: one more.
                let snapshot = host.suspend(id).expect("live");
                snapshots::keeper_end(host, snapshot, Resume::Lazy);
            });
        }
        let mut host = Host::new();
        let target = signals::target_root(&mut host);
        let snapshot = host.suspend(target).expect("live");
        goes_on(&mut host, snapshot, summed, Resume::Lazy, |host, id| {
            host.signal(id, 15);
            host.run(|h| h.finished(id).is_some());
            signals::one_sigterm(host, id, 128);
        });
    }
    assert_eq!(RESERVE.frames(), aside, "nothing set aside");
    assert_eq!(memory_balance(), before, "every frame back");
}

/// As above for pages kept in the kernel heap, of a cell whose file was read
/// in one piece and that never resumed, one in the KV range among them, which
/// the cell never has.
fn a_save_keeps_pages_only_the_file_holds() {
    let crc = crate::arch::mem::crc32c;
    for summed in WHEN {
        let mut host = Host::new();
        let snapshot = stopped(&mut host, "ballast", &[b"write", b"2"], b"filled\n");
        let file = snapshots::with_kv_page(&whole(&snapshot));
        host.drop_snapshot(&snapshot);
        let mut loaded =
            Snapshot::from_bytes(file, crate::arch::user::MACHINE, crc).expect("valid");
        loaded.cap_quota(rhizo_cell::quota::Quota::DEFAULT); // as the control kernel does
        goes_on(&mut host, loaded, summed, Resume::Lazy, |host, id| {
            host.run(|h| h.finished(id).is_some());
            assert_eq!(ended(host, id), (Ending::Exit(0), "checked\n".into()));
        });
    }
}

/// Spec `snapshots`, "A cell killed during its save": its pages stay until
/// the file is whole, as a template's do, and what was set aside for its
/// writes does not.
fn a_save_outlives_its_cell_and_its_template() {
    let before = memory_balance();
    let aside = RESERVE.frames();
    for summed in WHEN {
        let mut host = Host::new();
        let mut snapshot = stopped(&mut host, "ballast", &[b"write"], b"filled\n");
        let file = whole(&snapshot);
        let mut saved = begun(&mut snapshot, summed);
        assert!(RESERVE.frames() - aside >= 2048, "its 8 MiB");
        host.drop_snapshot(&snapshot);
        saved.keep(snapshot);
        assert_eq!(RESERVE.frames(), aside, "its pages are the save's");
        assert!(saved.held_bytes() >= 8 << 20, "and shown as such");
        assert!(sent(&mut saved, None) == file, "killed");
        freed(saved);

        let id = spawn(&mut host, "ballast", &[b"write"]);
        while host.output(id) != Some(b"filled\n") {
            host.step();
        }
        assert!(host.freeze(id));
        let snapshot = host.template_snapshot(id).expect("a template");
        let file = whole(&snapshot);
        let mut saved = Saved::of_template(snapshot).expect("it fits");
        while saved.sum(None, 0).is_none() && summed {}
        let copy = host.spawn_from_template(id, true, false).expect("a copy");
        assert!(host.drop_template(id));
        host.run(|h| h.finished(copy).is_some());
        assert_eq!(ended(&host, copy).0, Ending::Exit(0));
        assert!(sent(&mut saved, None) == file, "a template's");
        freed(saved);
    }
    assert_eq!(RESERVE.frames(), aside, "nothing set aside");
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Design D7, "What is set aside": whatever ends a save, and whoever has the
/// snapshot then, nothing stays set aside and no frame is lost.
fn every_way_out_gives_back_what_was_set_aside() {
    let before = memory_balance();
    let aside = RESERVE.frames();
    let start = |host: &mut Host| stopped(host, "ballast", &[b"write"], b"filled\n");
    let ends = |host: &mut Host, id| {
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(host, id), (Ending::Exit(0), "checked\n".into()));
    };
    for summed in WHEN {
        // Cut while the cell is suspended: its host left, was too slow, or
        // the record could not be kept.
        let mut host = Host::new();
        let mut snapshot = start(&mut host);
        drop(begun(&mut snapshot, summed));
        assert_eq!(RESERVE.frames(), aside, "cut");
        // Done, the cell suspended all the while.
        let file = whole(&snapshot);
        let mut saved = begun(&mut snapshot, summed);
        assert!(sent(&mut saved, Some(&snapshot)) == file);
        saved.settle();
        assert_eq!(RESERVE.frames(), aside, "done");
        // Cut once the cell was resumed: it goes on, and what was set aside
        // is what its writes take.
        let mut saved = begun(&mut snapshot, summed);
        let id = resumed(&mut host, &mut saved, snapshot, Resume::Lazy);
        freed(saved);
        ends(&mut host, id);
        assert_eq!(RESERVE.frames(), aside, "cut after a resume");
        // Cut once the cell was killed.
        let mut snapshot = start(&mut host);
        let mut saved = begun(&mut snapshot, summed);
        host.drop_snapshot(&snapshot);
        saved.keep(snapshot);
        drop(saved);
        assert_eq!(RESERVE.frames(), aside, "cut after a kill");
        // The cell ends, killed as it runs, before the save does.
        let mut snapshot = start(&mut host);
        let mut saved = begun(&mut snapshot, summed);
        let id = resumed(&mut host, &mut saved, snapshot, Resume::Lazy);
        assert!(host.kill(id));
        freed(saved);
        assert_eq!(RESERVE.frames(), aside, "killed after a resume");
    }
    // No memory for what the cell may write: refused before a byte.
    let mut host = Host::new();
    let mut snapshot = start(&mut host);
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    while host.output(hog) != Some(b"exhausted\n") {
        host.step();
    }
    let held = RESERVE.frames();
    assert!(Saved::of_cell(&mut snapshot, |s| s.outgoing()).is_none());
    assert_eq!(RESERVE.frames(), held, "refused");
    assert!(host.kill(hog));
    let id = host.resume(snapshot, Resume::Lazy, true, false);
    ends(&mut host, id.expect("resume"));
    drop(host);
    assert_eq!(RESERVE.frames(), aside, "nothing set aside");
    assert_eq!(memory_balance(), before, "every frame back");
}

/// A resume refused during a save changes neither: the cell is suspended as
/// it was, and the save goes on.
fn a_resume_refused_leaves_the_save_and_the_cell() {
    let before = memory_balance();
    let aside = RESERVE.frames();
    let mut host = Host::new();
    let mut snapshot = stopped(&mut host, "ballast", &[b"write"], b"filled\n");
    let file = whole(&snapshot);
    let mut saved = begun(&mut snapshot, true);
    let own = host.beside(&mut saved, snapshot).expect("both fit");
    let held = RESERVE.frames();
    assert!(held - aside >= 2048, "its 8 MiB");
    // No frame is left for its page tables; each names the one before.
    let mut taken = u64::MAX;
    crate::heap::trim();
    while let Some(frame) = memory::with_frames(|f| f.alloc()).flatten() {
        DirectMap.write_u64(frame, taken);
        taken = frame;
    }
    let refused = host.resume(own, Resume::Lazy, true, false);
    while taken != u64::MAX {
        let next = DirectMap.read_u64(taken);
        memory::with_frames(|f| f.free_contiguous(taken, 1));
        taken = next;
    }
    let own = refused.expect_err("no frame for its tables");
    let snapshot = host.take_lent().expect("lent");
    saved.undo(own, &snapshot);
    assert_eq!(RESERVE.frames(), held, "set aside, and once");
    // Again, now with memory.
    let id = resumed(&mut host, &mut saved, snapshot, Resume::Lazy);
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), (Ending::Exit(0), "checked\n".into()));
    assert!(sent(&mut saved, None) == file, "the file is of before");
    freed(saved);
    drop((host, file));
    assert_eq!(RESERVE.frames(), aside, "nothing set aside");
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Spec `snapshots`, "Resumed without room", during a save: the files that
/// the resume decodes are in the snapshot the save has, of a cell loaded from
/// bytes, where nobody noted their size. Refused, neither changes; resumed
/// later, with pages still to restore, the save reads those files on.
fn a_resume_asks_for_the_files_the_save_has() {
    let before = memory_balance();
    let aside = RESERVE.frames();
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    host.run(|h| h.output(id) == Some(b"idle\n"));
    let data = alloc::vec![7; 8 << 20];
    assert!(host.write_file(id, b"/a", &data));
    let snapshot = host.suspend(id).expect("live");
    let file = whole(&snapshot);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let crc = crate::arch::mem::crc32c;
    let mut snapshot =
        Snapshot::from_bytes(file.clone(), crate::arch::user::MACHINE, crc).expect("valid");
    snapshot.cap_quota(rhizo_cell::quota::Quota::DEFAULT); // as the control kernel does
    let mut saved = begun(&mut snapshot, false);
    // Another cell takes all but room for the rest of the snapshot.
    let room = alloc::vec![1_u8; 4 << 20];
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    drop(room);
    let held = RESERVE.frames();
    let own = host.beside(&mut saved, snapshot).expect("both fit");
    let refused = host.resume(own, Resume::Lazy, true, false);
    let own = refused.expect_err("no room for its files");
    let snapshot = host.take_lent().expect("lent");
    saved.undo(own, &snapshot);
    assert_eq!(RESERVE.frames(), held, "as it was");
    assert!(host.kill(hog));
    let id = resumed(&mut host, &mut saved, snapshot, Resume::Lazy);
    assert!(host.pending_pages(id).is_some_and(|n| n > 0), "pending");
    assert!(sent(&mut saved, None) == file, "the file is of before");
    freed(saved);
    assert!(matches!(host.read_file(id, b"/a"), Some(Ok(d)) if d == data));
    assert!(host.kill(id));
    drop((host, file, data));
    assert_eq!(RESERVE.frames(), aside, "nothing set aside");
    assert_eq!(memory_balance(), before, "every frame back");
}

/// Suspended, saved, moved into another domain and resumed there meanwhile:
/// its pages, which it shares with no cell, are not copied for that.
fn a_saved_cell_changes_domain_without_a_copy() {
    use rhizo_cap::Actor;
    let mut host = Host::new();
    let mut snapshot = stopped(&mut host, "ballast", &[b"write"], b"filled\n");
    let file = whole(&snapshot);
    let at = snapshot.find(MMAP_BASE).expect("its memory");
    let rhizo_snapshot::Data::Frame(frame) = snapshot.page(at).data else {
        panic!("a page the kernel copied");
    };
    let parent = spawn(&mut host, "idle", &[]);
    assert!(host.set_limits(parent, hierarchy::quota(64), 8));
    let mut saved = begun(&mut snapshot, true);
    let origin = snapshot.origin();
    host.adopt(origin, parent, hierarchy::child(32, 0), Actor::Host)
        .expect("moved");
    let own = host.beside(&mut saved, snapshot).expect("both fit");
    let id = host
        .resume(own, Resume::Eager, true, false)
        .expect("resume");
    saved.keep(host.take_lent().expect("lent"));
    assert_eq!(host.frame_of(id, MMAP_BASE), Some(frame), "the same page");
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), (Ending::Exit(0), "checked\n".into()));
    assert!(sent(&mut saved, None) == file, "the file is of before");
    freed(saved);
    assert!(host.kill(parent));
}
