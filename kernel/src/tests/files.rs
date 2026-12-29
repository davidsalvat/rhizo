//! Files (H8).

use super::*;
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(files_behave_as_on_linux_and_return_memory),
    ktest_case!(files_are_private_to_each_cell),
    ktest_case!(initial_files_are_given_at_spawn),
    ktest_case!(open_file_survives_suspend_and_resume),
    ktest_case!(forked_cells_have_their_own_files),
    ktest_case!(template_files_are_inherited),
    ktest_case!(file_data_takes_its_own_size),
    ktest_case!(device_files_are_as_on_linux),
    ktest_case!(links_are_as_on_linux),
    ktest_case!(links_cannot_pass_a_cells_memory),
    ktest_case!(calls_on_links_stay_in_a_shared_directory),
    ktest_case!(locks_are_as_on_linux),
    ktest_case!(locks_go_with_a_cells_files),
];

/// A real program using files through glibc prints what it prints on Linux,
/// and an ended cell's files and descriptors return all their memory.
fn files_behave_as_on_linux_and_return_memory() {
    assert_no_leak("libc_files");
    assert_no_leak("diary");
}

/// Spec `files`, "Device files": in `/dev` of a cell given no files.
fn device_files_are_as_on_linux() {
    assert_no_leak("devices");
}

fn files_are_private_to_each_cell() {
    let mut host = Host::new();
    let a = spawn(&mut host, "diary", &[b"first"]);
    let b = spawn(&mut host, "diary", &[b"second"]);
    host.run(|_| false);
    for id in [a, b] {
        // Both write `diary.txt`; each checks the file holds only its writes.
        assert_eq!(
            ended(&host, id),
            (Ending::Exit(0), "ready\nown ok\n".into())
        );
    }
}

fn initial_files_are_given_at_spawn() {
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/input.txt", b"from the host")
        .expect("put");
    let mut host = Host::new();
    let id = host
        .spawn_with_files(
            crate::cell::test_image("diary"),
            &[b"diary"],
            files,
            true,
            true,
        )
        .expect("spawn");
    host.run(|_| false);
    assert_eq!(
        ended(&host, id),
        (
            Ending::Exit(0),
            "input from the host\nready\nown ok\n".into()
        )
    );
}

/// Suspended after every step with `diary.txt` open, and resumed from the
/// snapshot's bytes: the descriptor, its offset and the data all come back.
fn open_file_survives_suspend_and_resume() {
    for mode in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let mut id = spawn(&mut host, "diary", &[]);
        let mut output = Vec::new();
        let mut resumes = 0;
        loop {
            host.step();
            if let Some(done) = host.finished(id) {
                assert_eq!(done.ending, Ending::Exit(0));
                output.extend_from_slice(&done.output);
                break;
            }
            let snapshot = host.suspend(id).expect("live");
            output.extend_from_slice(&host.finished(id).expect("suspended").output);
            let snapshot = Snapshot::from_bytes(
                snapshot.export(&DirectMap, crate::arch::mem::crc32c),
                crate::arch::user::MACHINE,
                crate::arch::mem::crc32c,
            )
            .expect("valid");
            id = host.resume(snapshot, mode, true, false).expect("resume");
            resumes += 1;
        }
        assert!(resumes >= 4, "suspended {resumes} times");
        assert_eq!(output, b"ready\nown ok\n");
    }
}

/// Spec `linux-abi`, "Calls on symbolic links".
fn links_are_as_on_linux() {
    assert_no_leak("links");
}

/// A cell that makes links with targets of 4,000 bytes until refused gets
/// `ENOSPC` at its memory limit, far from the bound on their number; one it
/// removes makes room for one, and all its memory comes back.
fn links_cannot_pass_a_cells_memory() {
    fn round() {
        let mut host = Host::new();
        let id = spawn(&mut host, "links", &[b"fill"]);
        let quota = Quota {
            memory: 8 << 20,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(id, quota, 1), "room for its limit");
        host.run(|h| h.finished(id).is_some());
        let refused = "ENOSPC\nok ok ENOSPC\n".into();
        assert_eq!(ended(&host, id), (Ending::Exit(0), refused));
    }
    round();
    let before = memory_balance();
    round();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `files`, "Links in shared directories", through the calls: a cell
/// makes links in a directory another shares with it. Those that lead out
/// open nothing for either, also with `O_CREAT`, which makes nothing outside;
/// not followed, they are links for both.
fn calls_on_links_stay_in_a_shared_directory() {
    let mut host = Host::new();
    let owner = spawn(&mut host, "links", &[b"open", b"/work"]);
    let other = spawn(&mut host, "links", &[b"plant", b"/w"]);
    assert!(host.write_file(owner, b"/work/a", b"in"));
    for id in [owner, other] {
        assert!(host.write_file(id, b"/secret", b"mine"));
    }
    let v = host.share_view(owner, b"/work", 1 << 20).expect("shared");
    host.grant_view(v, other, b"/w", true, b"work")
        .expect("granted");
    host.run(|_| false);
    let line = |(name, read, make): (&str, &str, &str)| {
        alloc::format!(
            "{name}: read {read}, O_CREAT {make}, O_NOFOLLOW ELOOP, \
             O_CREAT | O_NOFOLLOW ELOOP, O_CREAT | O_EXCL EEXIST, itself link\n"
        )
    };
    let (out, new) = (("out", "EXDEV", "EXDEV"), ("new", "EXDEV", "EXDEV"));
    let says = |up| [out, up, new, ("in", "ok", "ok")].map(line).concat();
    // Up from the root of a view is its root: the name is one of the view.
    assert_eq!(
        ended(&host, other),
        (Ending::Exit(0), says(("up", "ENOENT", "ok")))
    );
    assert_eq!(
        ended(&host, owner),
        (Ending::Exit(0), says(("up", "EXDEV", "EXDEV")))
    );
}

/// Spec `linux-abi`, "File lock calls" and "Waiting for a lock".
fn locks_are_as_on_linux() {
    assert_no_leak("locks");
}

/// Spec `snapshots`, "Locks across suspend and copies", on a cell's own
/// files: a copy has the same locks on its own, and a snapshot holds those of
/// `flock`, not the ranges.
fn locks_go_with_a_cells_files() {
    let mut host = Host::new();
    let id = spawn(&mut host, "locks", &[b"hold"]);
    while host.output(id) != Some(b"holding\n") {
        host.step();
    }
    let copy = host.fork(id, 1).expect("fork")[0];
    let snapshot = host.suspend(id).expect("live");
    let id = host.resume(snapshot, Resume::Eager, true, false);
    let id = id.expect("resume");
    host.run(|_| false);
    let rest = |id| ended(&host, id).1.replace("holding\n", "");
    assert_eq!(rest(copy), "flock EAGAIN\nrange EAGAIN\n");
    assert_eq!(rest(id), "flock EAGAIN\nrange ok\n");
}

/// Spawns `diary` and runs it until its file is written and it yields.
fn diary_ready(host: &mut Host, tag: &[u8]) -> u32 {
    let id = spawn(host, "diary", &[tag]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    id
}

fn forked_cells_have_their_own_files() {
    let mut host = Host::new();
    let parent = diary_ready(&mut host, b"shared");
    let children = host.fork(parent, 3).expect("fork");
    host.run(|_| false);
    assert_eq!(
        ended(&host, parent),
        (Ending::Exit(0), "ready\nown ok\n".into())
    );
    for child in children {
        // Each found the parent's `shared:` and only its own identifier.
        assert_eq!(ended(&host, child), (Ending::Exit(0), "own ok\n".into()));
    }
}

fn template_files_are_inherited() {
    let mut host = Host::new();
    let template = diary_ready(&mut host, b"template");
    assert!(host.freeze(template));
    let ids: Vec<u32> = (0..3)
        .map(|_| {
            host.spawn_from_template(template, true, true)
                .expect("spawn")
        })
        .collect();
    host.run(|_| false);
    for id in ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "own ok\n".into()));
    }
}

/// A cell holding a 16 MiB file uses less than 17 MiB, its own memory
/// included: a 4 KiB block takes one page, not two.
fn file_data_takes_its_own_size() {
    let mut host = Host::new();
    let warm = spawn(&mut host, "filer", &[]);
    host.run(|h| h.finished(warm).is_some()); // the heap grows its classes once
    let before = memory::free_bytes();
    let id = spawn(&mut host, "filer", &[b"16"]);
    while host.output(id) != Some(b"files ok\n") {
        host.step();
    }
    let used = before - memory::free_bytes();
    assert!(used >= 16 << 20, "the file is held: {used} bytes");
    assert!(used < 17 << 20, "{used} bytes for 16 MiB of file data");
    host.run(|_| false);
}
