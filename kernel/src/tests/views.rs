//! Shared file views (spec `files`, tasks 3.3 and 3.4 of
//! `add-cell-hierarchy`, design D11): snapshot views and live views the
//! host grants, across suspend, resume, fork, export and revocation, and
//! hostile cells that try to climb out of a view, write through a
//! read-only one, or signal through names. The cell is
//! `cells/src/bin/viewer.rs`.

use super::handles::until_printed;
use super::*;
use alloc::string::String;
use rhizo_cap::{Actor, Error as CapError, Object};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(views_across_suspend_and_fork),
    ktest_case!(a_view_number_is_never_used_twice),
    ktest_case!(a_template_loses_a_revoked_view),
    ktest_case!(a_child_has_no_view_of_its_template),
    ktest_case!(copies_without_a_view_keep_their_limits),
    ktest_case!(a_child_without_views_shares_its_files),
    ktest_case!(copies_past_the_grants_share_the_files),
    ktest_case!(a_view_is_taken_from_cells_without_memory),
    ktest_case!(a_view_is_taken_from_a_template_without_memory),
    ktest_case!(copies_of_an_owner_keep_their_own),
    ktest_case!(what_copies_share_of_a_templates_volume_stays),
    ktest_case!(a_lost_view_is_copied_within_memory),
    ktest_case!(a_restored_copy_has_each_view_in_its_place),
    ktest_case!(renames_do_not_signal),
    ktest_case!(climb_out_of_a_view),
    ktest_case!(write_through_read_only),
    ktest_case!(an_export_with_views_short_of_memory_is_refused),
    ktest_case!(a_view_too_deep_for_an_export_is_told),
    ktest_case!(links_of_another_stay_marked_in_a_file),
    ktest_case!(cells_add_to_a_number_under_a_lock),
    ktest_case!(a_killed_holder_frees_its_lock),
    ktest_case!(a_suspended_holder_loses_its_lock),
];

const MIB: u64 = 1 << 20;

/// File `path` of live cell `id`, as it reads it.
fn read(host: &mut Host, id: u32, path: &str) -> Result<Vec<u8>, rhizo_fs::Error> {
    host.read_file(id, path.as_bytes())
        .unwrap_or_else(|| panic!("cell {id} is not live"))
}

/// `snapshot` through its bytes, as a file the host loads.
fn loaded(bytes: Vec<u8>) -> Snapshot {
    Snapshot::from_bytes(bytes, arch::user::MACHINE, arch::mem::crc32c).expect("valid")
}

/// Whether the cell `snapshot` holds received something from another cell
/// (its sticky bit, design D22).
fn exposed(snapshot: &Snapshot) -> bool {
    snapshot.tree().exposed
}

/// Spec `files`, "Live view numbers are never used twice": past the last
/// one a directory is not shared, and stays its owner's as it was; the views
/// there are keep their files.
fn a_view_number_is_never_used_twice() {
    let last = crate::cell::set_last_view(u32::MAX - 1);
    let mut host = Host::new();
    let ids = [(); 3].map(|()| spawn(&mut host, "idle", &[]));
    for id in ids {
        until_printed(&mut host, id, "idle\n");
    }
    let [owner, other, reader] = ids;
    assert!(host.write_file(owner, b"/work/a", b"A"));
    assert!(host.write_file(other, b"/work/a", b"B"));
    let v = host.share_view(owner, b"/work", MIB).expect("the last one");
    let second = host.share_view(other, b"/work", MIB);
    assert_eq!(second, Err(CapError::NoMemory));
    assert_eq!(read(&mut host, other, "/work/a"), Ok(b"B".to_vec()));
    host.grant_view(v, reader, b"/r", false, b"work")
        .expect("granted");
    assert_eq!(read(&mut host, reader, "/r/a"), Ok(b"A".to_vec()));
    for id in ids {
        assert!(host.kill(id));
    }
    drop(host);
    crate::cell::set_last_view(last);
}

/// Spec `files`, "Dataset handed over" and "Shared work directory", and
/// spec `snapshots` (format version 13): a snapshot view keeps what it
/// was given and refuses writes; a live view shares its owner's files
/// both ways (read-only for a reader), and its room, from its owner's
/// budget, bounds a receiver's writes. Both follow a receiver into its
/// copies and through suspend and resume, and the owner through its own
/// suspend; a viewer's exported snapshot holds its mount points empty,
/// or with `--with-views` the view as it was, read-only. Revoking a
/// receiver's grant empties its view and its copies'; the owner's end
/// ends the view. Receiving a view sets a cell's sticky bit.
fn views_across_suspend_and_fork() {
    let mut host = Host::new();
    let owner = spawn(&mut host, "idle", &[]);
    let receiver = spawn(&mut host, "idle", &[]);
    let reader = spawn(&mut host, "idle", &[]);
    let alone = spawn(&mut host, "idle", &[]);
    for id in [owner, receiver, reader, alone] {
        until_printed(&mut host, id, "idle\n");
    }
    assert!(host.write_file(owner, b"/work/a", b"A"));
    assert!(host.write_file(owner, b"/data/d", b"D"));
    assert!(host.write_file(owner, b"/small/s", b"S"));
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    assert_eq!(
        host.share_view(owner, b"/work", MIB),
        Ok(v),
        "the same view"
    );
    let g = host
        .grant_view(v, receiver, b"/w", true, b"work")
        .expect("granted");
    assert_eq!(
        host.grant_view(v, receiver, b"/w2", false, b"again"),
        Err(CapError::Exists)
    );
    assert_eq!(
        host.grant_view(v, reader, b"/r", false, b""),
        Err(CapError::Invalid)
    );
    host.grant_view(v, reader, b"/r", false, b"work")
        .expect("granted to the reader");
    host.grant_snapshot_view(owner, b"/data", receiver, b"/snap")
        .expect("a snapshot view");

    // Live: each holder sees the others' writes at once; the reader only
    // reads.
    assert!(host.write_file(receiver, b"/w/b", b"B"));
    assert_eq!(read(&mut host, owner, "/work/b"), Ok(b"B".to_vec()));
    assert_eq!(read(&mut host, reader, "/r/b"), Ok(b"B".to_vec()));
    assert!(!host.write_file(reader, b"/r/c", b"C"));
    // Snapshot: the owner's change does not reach it, and it is read-only.
    assert!(host.write_file(owner, b"/data/d", b"D2"));
    assert_eq!(read(&mut host, receiver, "/snap/d"), Ok(b"D".to_vec()));
    assert!(!host.write_file(receiver, b"/snap/e", b"E"));
    // The room set aside bounds what a receiver writes.
    let small = host
        .share_view(owner, b"/small", 16 * 1024)
        .expect("shared");
    host.grant_view(small, receiver, b"/tiny", true, b"tiny")
        .expect("granted");
    assert!(host.write_file(receiver, b"/tiny/t", b"T"));
    assert_eq!(read(&mut host, owner, "/small/t"), Ok(b"T".to_vec()));
    // A write past it is cut short where the room ends.
    host.write_file(receiver, b"/tiny/big", &[7; 64 * 1024]);
    let big = read(&mut host, owner, "/small/big").map(|b| b.len());
    assert!(big.is_ok_and(|n| n < 16 * 1024), "{big:?}");

    // A copy of the receiver shares its live view and keeps its snapshot
    // view, under a grant derived from its own.
    let copy = host.fork(receiver, 1).expect("forked")[0];
    assert!(host.held(copy).iter().any(|&(_, o)| o == Object::View(v)));
    assert!(host.write_file(copy, b"/w/c", b"C"));
    assert_eq!(read(&mut host, owner, "/work/c"), Ok(b"C".to_vec()));
    assert_eq!(read(&mut host, copy, "/snap/d"), Ok(b"D".to_vec()));

    // The receiver suspended and resumed: its views come back where they
    // were, the live one with what was written meanwhile.
    let snapshot = host.suspend(receiver).expect("suspended");
    assert!(exposed(&snapshot));
    assert!(host.write_file(owner, b"/work/d", b"meanwhile"));
    let receiver = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert_eq!(read(&mut host, receiver, "/w/d"), Ok(b"meanwhile".to_vec()));
    assert!(host.write_file(receiver, b"/w/e", b"E"));
    assert_eq!(read(&mut host, owner, "/work/e"), Ok(b"E".to_vec()));
    assert_eq!(read(&mut host, receiver, "/snap/d"), Ok(b"D".to_vec()));
    assert!(!host.write_file(receiver, b"/snap/e", b"E"));

    // The owner suspended: the receivers keep the volume; resumed, it
    // owns it again.
    let snapshot = host.suspend(owner).expect("suspended");
    assert!(exposed(&snapshot), "a writer's files reach it");
    assert!(host.write_file(receiver, b"/w/f", b"F"));
    let owner = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert_eq!(read(&mut host, owner, "/work/f"), Ok(b"F".to_vec()));
    assert!(host.write_file(owner, b"/work/g", b"G"));
    assert_eq!(read(&mut host, receiver, "/w/g"), Ok(b"G".to_vec()));

    // Exported: loaded from bytes, a viewer holds no live view (its mount
    // point empty, its snapshot view kept); with its views, a read-only
    // copy of the volume as it was.
    let snapshot = host.suspend(receiver).expect("suspended");
    let plain = loaded(snapshot.export(&DirectMap, arch::mem::crc32c));
    let with = loaded(host.export_with_views(&snapshot).expect("exported"));
    let plain = host
        .resume(plain, Resume::Eager, true, true)
        .expect("loaded");
    assert_eq!(
        read(&mut host, plain, "/w/a"),
        Err(rhizo_fs::Error::NotFound)
    );
    assert_eq!(read(&mut host, plain, "/snap/d"), Ok(b"D".to_vec()));
    let with = host
        .resume(with, Resume::Eager, true, true)
        .expect("loaded");
    assert!(host.write_file(owner, b"/work/a", b"after the save"));
    assert_eq!(read(&mut host, with, "/w/a"), Ok(b"A".to_vec()));
    assert_eq!(read(&mut host, with, "/w/g"), Ok(b"G".to_vec()));
    assert!(!host.write_file(with, b"/w/h", b"H"));
    let receiver = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert_eq!(
        read(&mut host, receiver, "/w/a"),
        Ok(b"after the save".to_vec())
    );

    // An owner's export holds the volume's files as its own.
    let snapshot = host.suspend(owner).expect("suspended");
    let own = loaded(snapshot.export(&DirectMap, arch::mem::crc32c));
    let own = host.resume(own, Resume::Eager, true, true).expect("loaded");
    assert_eq!(read(&mut host, own, "/work/b"), Ok(b"B".to_vec()));
    assert!(host.write_file(own, b"/work/b", b"private"));
    let owner = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert_eq!(read(&mut host, receiver, "/w/b"), Ok(b"B".to_vec()));

    // Revoked: the receiver's view and its copy's (derived) are empty.
    host.revoke(Actor::Host, g).expect("revoked");
    for id in [receiver, copy] {
        assert_eq!(read(&mut host, id, "/w/a"), Err(rhizo_fs::Error::NotFound));
    }
    assert_eq!(
        read(&mut host, reader, "/r/a"),
        Ok(b"after the save".to_vec())
    );
    // The owner's end ends the view.
    assert!(host.kill(owner));
    assert_eq!(
        read(&mut host, reader, "/r/a"),
        Err(rhizo_fs::Error::NotFound)
    );
    let snapshot = host.suspend(alone).expect("suspended");
    assert!(!exposed(&snapshot), "a cell given no view");
    for id in [receiver, reader, copy, plain, with, own] {
        assert!(host.kill(id));
    }
}

/// An `idle` owner of a file with the number 0, and the view of it that
/// [`locker`]s have at `/w`.
fn number(host: &mut Host) -> (u32, u32) {
    let owner = spawn(host, "idle", &[]);
    assert!(host.write_file(owner, b"/work/n", &[0; 8]));
    (
        owner,
        host.share_view(owner, b"/work", MIB).expect("shared"),
    )
}

/// A cell of `locks` with arguments `args`, which shares the number.
fn locker(host: &mut Host, view: u32, args: &[&[u8]]) -> u32 {
    let id = spawn(host, "locks", args);
    let granted = host.grant_view(view, id, b"/w", true, b"work");
    granted.expect("granted");
    id
}

/// What the number is, once every cell but its owner ended.
fn number_is(mut host: Host, owner: u32) -> u64 {
    let n = read(&mut host, owner, "/work/n").expect("the number");
    assert!(host.kill(owner));
    u64::from_le_bytes(n.try_into().expect("8 bytes"))
}

/// Spec `files`, "Two writers", with each kind of lock: they wait for each
/// other, and no addition is lost.
fn cells_add_to_a_number_under_a_lock() {
    for kind in [b"flock", b"range"] {
        let mut host = Host::new();
        let (owner, view) = number(&mut host);
        let ids = [(); 2].map(|()| locker(&mut host, view, &[b"count", kind]));
        host.run(|h| ids.iter().all(|&id| h.finished(id).is_some()));
        for id in ids {
            assert_eq!(ended(&host, id).1, "counted\n");
        }
        assert_eq!(number_is(host, owner), 2000);
    }
}

/// Spec `linux-abi`, "The holder is killed": the cell that waits gets the
/// lock, and not before, and so does a copy made while it waits. One that
/// loses its view meanwhile waits no more.
fn a_killed_holder_frees_its_lock() {
    for kind in [b"flock", b"range"] {
        let mut host = Host::new();
        let (owner, view) = number(&mut host);
        let holder = locker(&mut host, view, &[b"stay", kind]);
        until_printed(&mut host, holder, "holding\n");
        let waits = locker(&mut host, view, &[b"take", kind]);
        let revoked = locker(&mut host, view, &[b"take", kind]);
        host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
        assert_eq!(host.output(waits), Some(&b""[..]), "it waits");
        let copy = host.fork(waits, 1).expect("forked")[0];
        let (grant, _) = host.held(revoked)[0];
        host.revoke(Actor::Host, grant).expect("revoked");
        host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
        let lost = "taken Input/output error, added Input/output error\n";
        assert_eq!(ended(&host, revoked).1, lost);
        assert!(host.kill(holder));
        host.run(|h| [waits, copy].iter().all(|&id| h.finished(id).is_some()));
        for id in [waits, copy] {
            assert_eq!(ended(&host, id).1, "taken ok, added ok\n");
        }
        assert_eq!(number_is(host, owner), 2);
    }
}

/// Spec `snapshots`, "Suspended with a lock on a shared file": the cell that
/// waits gets the lock at the suspend, and what the first resumes with fails
/// until it opens the file again. So it does in a copy, whose source keeps
/// the lock.
fn a_suspended_holder_loses_its_lock() {
    const LOST: &str = "added Input/output error, taken ok, added ok\n";
    for kind in [b"flock", b"range"] {
        let mut host = Host::new();
        let (owner, view) = number(&mut host);
        let holder = locker(&mut host, view, &[b"keep", kind]);
        until_printed(&mut host, holder, "holding\n");
        let copy = host.fork(holder, 1).expect("forked")[0];
        let snapshot = host.suspend(holder).expect("suspended");
        let next = locker(&mut host, view, &[b"take", kind]);
        host.run(|h| h.finished(next).is_some());
        assert_eq!(ended(&host, next).1, "taken ok, added ok\n");
        let back = host.resume(snapshot, Resume::Eager, true, false);
        let back = back.expect("resumed");
        host.run(|h| [copy, back].iter().all(|&id| h.finished(id).is_some()));
        for id in [copy, back] {
            assert_eq!(ended(&host, id).1.replace("holding\n", ""), LOST);
        }
        assert_eq!(number_is(host, owner), 3);
    }
}

/// The last of two copies of a template, in different domains, writes a word
/// into each of the 256 blocks of a file on a volume that was the template's,
/// after the template ended and `other` was done to the first copy: the memory
/// the write takes, and the bytes the copy counts before it and more after it.
fn copied_of_a_volume(other: fn(&mut Host, u32)) -> (u64, [i64; 2]) {
    let mut host = Host::new();
    let argv: [&[u8]; 4] = [b"write", b"1", b"/work/data", b"wait"];
    let template = spawn(&mut host, "scoped", &argv);
    until_printed(&mut host, template, "ready\n");
    // Its copies go on from a wait that starts anew, not half way through.
    super::cells::step_until(&mut host, "the template to wait", |h| h.asleep(template));
    assert!(host.write_file(template, b"/work/data", &alloc::vec![7; MIB as usize]));
    host.share_view(template, b"/work", 2 * MIB)
        .expect("shared");
    let g = host.held(template).into_iter().next().expect("its own").0;
    host.revoke(Actor::Host, g).expect("its own alone now");
    assert!(host.freeze(template));
    assert_eq!(host.publish(template, false), Ok(()));
    let [first, last] = [(); 2].map(|()| {
        let id = (host.spawn_from_template(template, true, true)).expect("a copy");
        let mut spec = rhizo_cap::Spec::default();
        spec.limits.memory = 8 * MIB;
        host.place(id, rhizo_cap::HOST, spec, 0).expect("placed");
        id
    });
    assert_ne!(host.domain(first), host.domain(last));
    assert!(host.drop_template(template));
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
    other(&mut host, first);
    let counted = |host: &mut Host| (host.charged_frames(last).expect("live") * FRAME_SIZE) as i64;
    let before = counted(&mut host);
    let free = memory::free_bytes();
    assert!(host.write_file(last, b"/go", b""));
    until_printed(&mut host, last, "written\n");
    let taken = free.saturating_sub(memory::free_bytes());
    let more = counted(&mut host) - before;
    host.kill(first);
    assert!(host.kill(last));
    (taken, [before, more])
}

/// A published template with a view of its own ends, then the view of each of
/// its two copies, then these.
fn a_view_goes_before_its_copies() {
    let mut host = Host::new();
    let template = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, template, "idle\n");
    assert!(host.write_file(template, b"/work/data", &alloc::vec![7; MIB as usize]));
    host.share_view(template, b"/work", 2 * MIB)
        .expect("shared");
    assert!(host.freeze(template));
    assert_eq!(host.publish(template, false), Ok(()));
    let copies = [(); 2].map(|()| {
        let copy = host.spawn_from_template(template, true, true);
        copy.expect("a copy")
    });
    assert!(host.drop_template(template));
    for copy in copies {
        let g = host.held(copy).into_iter().next().expect("its own").0;
        host.revoke(Actor::Host, g).expect("revoked");
    }
    assert!(copies.into_iter().all(|copy| host.kill(copy)));
}

/// Spec `isolation`, "A volume of a template that ended": the last copy copies
/// the blocks it writes over, which it counts from its start, whatever the
/// other did before, and all is given back when it ends.
fn what_copies_share_of_a_templates_volume_stays() {
    let nothing = |_: &mut Host, _| {};
    let writes = |host: &mut Host, id| {
        assert!(host.write_file(id, b"/go", b""));
        until_printed(host, id, "written\n");
    };
    let ends = |host: &mut Host, id| assert!(host.kill(id));
    copied_of_a_volume(ends); // what the kernel keeps from then on
    let before = (memory_balance(), memory::RESERVE.frames());
    let seen = [nothing, writes, ends].map(copied_of_a_volume);
    a_view_goes_before_its_copies();
    let after = (memory_balance(), memory::RESERVE.frames());
    assert_eq!(after, before, "gone with its last copy");
    for (taken, counted) in seen {
        assert!(taken >= MIB, "blocks of its own: {seen:?}");
        // The file's blocks, and little beside: its pages at its start, and
        // what lists the blocks once it wrote them.
        let one_file = MIB as i64..=(MIB + (128 << 10)) as i64;
        assert!(counted.iter().all(|n| one_file.contains(n)), "{seen:?}");
        assert_eq!(counted, seen[0].1, "the same for each");
    }
}

/// An `idle` owner of file `/work/a`, a template that holds it at `/w`
/// (frozen, or loaded from a suspended cell) and the view's grant.
fn viewing_template(host: &mut Host, loaded: bool) -> (u32, u32, u32) {
    let [owner, holder] = [(); 2].map(|()| spawn(host, "idle", &[]));
    for id in [owner, holder] {
        until_printed(host, id, "idle\n");
    }
    assert!(host.write_file(owner, b"/work/a", b"A"));
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    let g = host
        .grant_view(v, holder, b"/w", true, b"work")
        .expect("granted");
    if !loaded {
        assert!(host.freeze(holder));
        return (owner, holder, g);
    }
    let snapshot = host.suspend(holder).expect("suspended");
    let template = host.load_template(snapshot);
    let template = template.unwrap_or_else(|_| panic!("a template"));
    let held = host.held(template).into_iter();
    let g = held.map(|(g, _)| g).next().expect("its grant again");
    (owner, template, g)
}

/// Whether `id` reaches the files of `owner`'s view through `/w`, or
/// neither reads nor changes them.
fn reaches(host: &mut Host, id: u32, owner: u32) -> bool {
    let reads = read(host, id, "/w/a") == Ok(b"A".to_vec());
    host.write_file(id, b"/w/new", b"N");
    let writes = read(host, owner, "/work/new").is_ok();
    assert_eq!(reads, writes, "one without the other");
    reads
}

/// Spec `files`, "Views do not escape", for a template that holds a live
/// view: copies share it while it is granted; once it is revoked, neither
/// those nor the ones made later have anything of it.
fn a_template_loses_a_revoked_view() {
    for loaded in [false, true] {
        let mut host = Host::new();
        let (owner, template, g) = viewing_template(&mut host, loaded);
        // A copy of the template, and one of its snapshot.
        let copies = |host: &mut Host| {
            let snapshot = host.template_snapshot(template).expect("its snapshot");
            let restored = host.resume(snapshot, Resume::Eager, true, false);
            [
                host.spawn_from_template(template, true, false)
                    .expect("a copy"),
                restored.unwrap_or_else(|_| panic!("resumed")),
            ]
        };
        let before = copies(&mut host);
        for id in before {
            assert!(reaches(&mut host, id, owner), "granted");
        }
        host.revoke(Actor::Host, g).expect("revoked");
        let after = copies(&mut host);
        for id in before.into_iter().chain(after) {
            assert_eq!(
                read(&mut host, id, "/w/a"),
                Err(rhizo_fs::Error::NotFound),
                "a view no grant is on"
            );
        }
        assert!(host.write_file(owner, b"/work/later", b"L"));
        assert!(read(&mut host, after[0], "/w/later").is_err());
        assert!(host.drop_template(template));
    }
}

/// Spec `files`, "Views do not escape", and design D13 of
/// `add-cell-hierarchy`: a cell that holds no view and makes a child from a
/// template that holds one gives it none.
fn a_child_has_no_view_of_its_template() {
    let mut host = Host::new();
    let (owner, template, _) = viewing_template(&mut host, false);
    let mut files = rhizo_fs::Fs::new();
    let hello = crate::cell::test_image("hello");
    files.put_file(b"/hello", hello).expect("a program");
    let asker = crate::cell::test_image("asker");
    let asker = host
        .spawn_with_files(asker, &[b"asker", b"kinds"], files, true, false)
        .expect("spawn asker");
    let budget = rhizo_cell::quota::Quota {
        memory: 48 << 20,
        sockets: 64,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 3), "a budget for children");
    host.grant_kernel(asker, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    // Its fork and `/hello` end, the template's copy sleeps on.
    host.run(|h| {
        let said = h.output(asker).unwrap_or_default();
        let mut lines = said.split_inclusive(|&b| b == b'\n');
        lines.any(|l| l.starts_with(b"template 0") && l.ends_with(b"\n"))
            && h.tree().children(asker).count() == 1
    });
    let child = host.tree().children(asker).next().expect("the copy");
    assert!(!reaches(&mut host, child, owner), "a view it was not given");
    assert!(host.drop_template(template));
}

/// Spec `isolation`, "Descriptor and socket quotas per cell": copies of a
/// cell that holds a view, whose files lose it, keep its
/// limits on descriptors and sockets, and so do copies of them: a child from a template that holds
/// the view, and the copy past the longest chain of grants.
fn copies_without_a_view_keep_their_limits() {
    let mut host = Host::new();
    let owner = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, owner, "idle\n");
    assert!(host.write_file(owner, b"/work/a", b"A"));
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    let holder = spawn(&mut host, "limits", &[b"wait"]);
    let quota = rhizo_cell::quota::Quota {
        files: 16,
        sockets: 3,
        ..rhizo_cell::quota::Quota::NONE
    };
    assert!(host.set_quota(holder, quota));
    until_printed(&mut host, holder, "ready\n");
    host.grant_view(v, holder, b"/w", true, b"work")
        .expect("granted");

    let mut copy = holder;
    while !host.held(copy).is_empty() {
        copy = host.fork(copy, 1).expect("forked")[0];
    }
    let copies = [copy, host.fork(copy, 1).expect("forked")[0]];

    let template = host.fork(holder, 1).expect("forked")[0];
    assert!(host.freeze(template));
    let mut files = rhizo_fs::Fs::new();
    let hello = crate::cell::test_image("hello");
    files.put_file(b"/hello", hello).expect("a program");
    let asker = crate::cell::test_image("asker");
    let asker = host
        .spawn_with_files(asker, &[b"asker", b"kinds"], files, true, false)
        .expect("spawn asker");
    let budget = rhizo_cell::quota::Quota {
        memory: 48 << 20,
        sockets: 64,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 3), "a budget for children");
    host.grant_kernel(asker, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    // Its fork and `/hello` end, the template's copy waits.
    host.run(|h| {
        let said = h.output(asker).unwrap_or_default();
        let mut lines = said.split_inclusive(|&b| b == b'\n');
        lines.any(|l| l.starts_with(b"template 0") && l.ends_with(b"\n"))
            && h.tree().children(asker).count() == 1
    });
    let child = host.tree().children(asker).next().expect("the copy");
    let sockets = host.tree().own(child).expect("live").sockets;

    let mut got = String::new();
    let mut want = String::new();
    for (id, sockets) in [(copies[0], 3), (copies[1], 3), (child, sockets)] {
        assert!(host.write_file(id, b"/go", b""));
        host.run(|h| h.finished(id).is_some());
        let (_, out) = ended(&host, id);
        got.push_str(out.rsplit_once("ready\n").map_or(&*out, |(_, o)| o));
        // The console's three and `/go`, which it keeps open.
        let limits = "errno 23 files 12 errno 24";
        want.push_str(&alloc::format!("nofile 16 sockets {sockets} {limits}\n"));
    }
    assert_eq!(got, want);
    assert!(host.drop_template(template));
}

/// A live view on a directory of a new cell, granted to `holder` at `/w`,
/// and an asker with a control handle on it as its template; returns the
/// asker.
fn asks_for_a_copy(host: &mut Host, holder: u32) -> u32 {
    let owner = spawn(host, "idle", &[]);
    until_printed(host, owner, "idle\n");
    assert!(host.write_file(owner, b"/work/a", b"A"));
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    host.grant_view(v, holder, b"/w", true, b"work")
        .expect("granted");
    assert!(host.freeze(holder));
    let asker = spawn(host, "asker", &[b"kinds"]);
    let budget = rhizo_cell::quota::Quota {
        memory: 48 << 20,
        sockets: 64,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 3), "a budget for children");
    host.grant_kernel(asker, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, holder, control, b"tpl")
        .expect("a control handle on the template");
    asker
}

/// Spec `isolation`, "Copies of shared files ask for memory": such a child
/// shares the files of its template, so it is made with less memory left
/// than they take.
fn a_child_without_views_shares_its_files() {
    let mut host = Host::new();
    let holder = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, holder, "idle\n");
    assert!(host.write_file(holder, b"/big", &alloc::vec![7; 8 << 20]));
    let asker = asks_for_a_copy(&mut host, holder);
    super::collusion::with_spare(6 << 20, || {
        host.run(|h| {
            let said = String::from_utf8_lossy(h.output(asker).unwrap_or_default());
            let answer = said.split_once("template ").map(|(_, rest)| rest);
            answer.is_some_and(|rest| rest.ends_with('\n'))
        });
    });
    let said = String::from_utf8_lossy(host.output(asker).unwrap_or_default()).into_owned();
    assert!(said.contains("template 0 "), "{said:?}");
    let child = host.tree().children(asker).next().expect("the copy");
    let big = read(&mut host, child, "/big").expect("the template's file");
    assert!(big.len() == 8 << 20 && big.iter().all(|&b| b == 7));
    assert_eq!(
        read(&mut host, child, "/w/a"),
        Err(rhizo_fs::Error::NotFound)
    );
}

/// Hostile (spec `isolation`, "Copies of shared files ask for memory"): the
/// copies of a view's owner past the longest chain of grants hold no grant.
/// They share its files, so with less memory left than those take they are
/// made, and each has them as they were, with nothing of what others write.
fn copies_past_the_grants_share_the_files() {
    const BIG: usize = 4 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let owner = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, owner, "idle\n");
    assert!(host.write_file(owner, b"/big", &alloc::vec![1; BIG]));
    assert!(host.write_file(owner, b"/work/big", &alloc::vec![2; BIG]));
    let v = host.share_view(owner, b"/work", 16 << 20).expect("shared");
    let reader = spawn(&mut host, "idle", &[]);
    host.grant_view(v, reader, b"/r", false, b"r")
        .expect("granted");
    let mut last = owner;
    loop {
        let next = host.fork(last, 1).expect("forked")[0];
        if host.held(next).is_empty() {
            assert!(host.kill(next));
            break;
        }
        last = next;
    }
    let ids = super::collusion::with_spare(6 << 20, || host.fork(last, 8).expect("forked"));
    for (i, &c) in ids.iter().enumerate() {
        assert!(host.held(c).is_empty(), "no grant");
        assert!(host.write_file(c, b"/work/mine", &[i as u8]));
    }
    assert!(host.write_file(last, b"/work/late", b"L"));
    assert!(read(&mut host, reader, "/r/late").is_ok(), "shared");
    assert!(read(&mut host, reader, "/r/mine").is_err());
    for (i, &c) in ids.iter().enumerate() {
        assert!(read(&mut host, c, "/work/late").is_err());
        assert_eq!(read(&mut host, c, "/work/mine"), Ok(alloc::vec![i as u8]));
        for (path, byte) in [("/big", 1), ("/work/big", 2)] {
            let data = read(&mut host, c, path).expect("its own");
            assert!(data.len() == BIG && data.iter().all(|&b| b == byte));
        }
    }
    drop(ids);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Hostile (spec `isolation`, "Views end without memory"): a cell with
/// thousands of names that receives a view, and 200 copies of it, lose the
/// view with memory left for the tables of some. The others end, and nobody
/// has anything of the view.
fn a_view_is_taken_from_cells_without_memory() {
    const COPIES: usize = 200;
    // The log's own memory, which stays, before memory is measured.
    crate::audit::caused(crate::audit::Kind::Ended, 0, 0, b"");
    let before = memory_balance();
    let mut host = Host::new();
    let (owner, holder, g, mut ids) = many_names_and_a_view(&mut host, COPIES);
    ids.push(holder);
    crate::audit::forget();
    let revoked = super::collusion::with_spare(2 << 20, || host.revoke(Actor::Host, g));
    assert_eq!(revoked, Ok(()));
    let (ended, live): (Vec<u32>, Vec<u32>) =
        ids.iter().partition(|&&c| host.finished(c).is_some());
    let n = ended.len();
    assert!((1..COPIES).contains(&n), "{n} of {COPIES} ended");
    assert_eq!(without_memory(), n);
    for &c in &live {
        assert!(host.held(c).is_empty(), "no grant");
        assert_eq!(read(&mut host, c, "/w/a"), Err(rhizo_fs::Error::NotFound));
        assert!(read(&mut host, c, "/names/7").is_ok(), "its own files");
    }
    assert_eq!(read(&mut host, owner, "/work/a"), Ok(b"A".to_vec()));
    drop((ids, ended, live));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Hostile (spec `isolation`, "Views end without memory"): the same of a
/// template and its copy, with no memory left. Both go, and no cell starts
/// from the template any more.
fn a_view_is_taken_from_a_template_without_memory() {
    let mut host = Host::new();
    let (owner, holder, g, ids) = many_names_and_a_view(&mut host, 1);
    assert!(host.freeze(holder));
    crate::cell::drop_images();
    crate::audit::forget();
    let revoked = super::collusion::with_spare(0, || host.revoke(Actor::Host, g));
    assert_eq!(revoked, Ok(()));
    assert_eq!(without_memory(), 2);
    assert!(host.finished(ids[0]).is_some());
    assert!(host.tree().get(holder).is_none(), "the template");
    assert!(host.spawn_from_template(holder, true, false).is_none());
    assert_eq!(read(&mut host, owner, "/work/a"), Ok(b"A".to_vec()));
}

/// A cell with a live view, and another with 4,000 names of its own that
/// receives it at `/w`, forked `copies` times; returns the owner, the
/// receiver, its grant, and the copies.
fn many_names_and_a_view(host: &mut Host, copies: usize) -> (u32, u32, u32, Vec<u32>) {
    let [owner, holder] = [(); 2].map(|()| spawn(host, "idle", &[]));
    for id in [owner, holder] {
        until_printed(host, id, "idle\n");
    }
    assert!(host.write_file(owner, b"/work/a", b"A"));
    for i in 0..4000 {
        assert!(host.write_file(holder, alloc::format!("/names/{i}").as_bytes(), b""));
    }
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    let g = host
        .grant_view(v, holder, b"/w", true, b"work")
        .expect("granted");
    let ids = host.fork(holder, copies).expect("forked");
    (owner, holder, g, ids)
}

/// How many cells the audit records say ended for lack of memory.
fn without_memory() -> usize {
    core::iter::from_fn(crate::audit::take)
        .filter(|r| r.detail.starts_with(b"no memory"))
        .count()
}

/// Design D11 of `add-cell-hierarchy`, "as built": copies of a view's owner
/// share it while they are granted; the owner's grant revoked, the owner and
/// each copy (a fork made before or after, one suspended meanwhile, a
/// template and its copies) have the files as they were and nothing of what
/// the others write. A fork's own grant revoked does it for that fork alone.
fn copies_of_an_owner_keep_their_own() {
    let mut host = Host::new();
    let [owner, reader] = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    for id in [owner, reader] {
        until_printed(&mut host, id, "idle\n");
    }
    assert!(host.write_file(owner, b"/work/a", b"A"));
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    host.grant_view(v, reader, b"/r", false, b"r")
        .expect("granted");
    let forks = host.fork(owner, 4).expect("forked");
    let [fork, alone, asleep, template] = forks[..] else {
        panic!("four forks");
    };
    assert!(host.freeze(template));
    let own = |host: &mut Host, id| host.held(id).into_iter().next().expect("its own").0;

    let g = own(&mut host, alone);
    host.revoke(Actor::Host, g).expect("revoked");
    assert!(host.write_file(owner, b"/work/b", b"B"));
    assert_eq!(read(&mut host, fork, "/work/b"), Ok(b"B".to_vec()));
    assert_eq!(read(&mut host, reader, "/r/b"), Ok(b"B".to_vec()));
    assert!(read(&mut host, alone, "/work/b").is_err());
    assert!(host.write_file(alone, b"/work/alone", b"1"));

    let snapshot = host.template_snapshot(template).expect("its snapshot");
    let restored = host.resume(snapshot, Resume::Eager, true, false);
    let restored = restored.unwrap_or_else(|_| panic!("resumed"));
    assert_eq!(read(&mut host, restored, "/work/b"), Ok(b"B".to_vec()));
    let asleep = host.suspend(asleep).expect("suspended");
    let g = own(&mut host, owner);
    host.revoke(Actor::Host, g).expect("revoked");
    assert_eq!(
        read(&mut host, reader, "/r/a"),
        Err(rhizo_fs::Error::NotFound),
        "the view ended"
    );
    let asleep = host.resume(asleep, Resume::Eager, true, true);
    let asleep = asleep.expect("resumed");
    let late = host.fork(owner, 1).expect("forked")[0];
    let copy = host
        .spawn_from_template(template, true, false)
        .expect("a copy");
    let all = [owner, fork, alone, asleep, late, copy, restored];
    for (i, &id) in all.iter().enumerate() {
        assert!(host.held(id).is_empty(), "no grant");
        assert_eq!(read(&mut host, id, "/work/a"), Ok(b"A".to_vec()));
        assert!(host.write_file(id, b"/work/a", &[i as u8]));
        assert!(host.write_file(id, alloc::format!("/work/{i}").as_bytes(), b""));
    }
    for (i, &id) in all.iter().enumerate() {
        assert_eq!(read(&mut host, id, "/work/a"), Ok(alloc::vec![i as u8]));
        for j in 0..all.len() {
            let other = read(&mut host, id, &alloc::format!("/work/{j}"));
            assert_eq!(other.is_ok(), i == j, "cell {i} sees {j}'s");
        }
        assert_eq!(read(&mut host, id, "/work/b").is_ok(), id != alone);
    }
    assert!(host.drop_template(template));
}

/// Hostile (spec `isolation`, "Copies of shared files ask for memory"): the
/// copies of an owner that lost its view share its files until each adds
/// one. With little memory left those that do not fit are refused, with
/// nothing changed, and the end of a copy needs none.
fn a_lost_view_is_copied_within_memory() {
    const COPIES: usize = 200;
    let before = memory_balance();
    let mut host = Host::new();
    let owner = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, owner, "idle\n");
    for i in 0..1000 {
        let name = alloc::format!("/work/{i:0>200}");
        assert!(host.write_file(owner, name.as_bytes(), b""));
    }
    assert!(host.write_file(owner, b"/work/a", b"A"));
    host.share_view(owner, b"/work", MIB).expect("shared");
    let ids = host.fork(owner, COPIES).expect("forked");
    let own = host.held(owner)[0].0;
    host.revoke(Actor::Host, own).expect("revoked");
    // Its own tables first: what is left to copy is the view's.
    for &c in &ids {
        assert!(host.write_file(c, b"/own", b""));
    }
    let mut refused = Vec::new();
    super::collusion::with_spare(2 << 20, || {
        for &c in &ids {
            if !host.write_file(c, b"/work/new", b"new") {
                refused.push(c);
            }
        }
        for &c in refused.iter().step_by(2) {
            assert!(host.kill(c));
        }
    });
    let n = refused.len();
    assert!((1..COPIES).contains(&n), "{n} of {COPIES} refused");
    for &c in refused.iter().skip(1).step_by(2) {
        assert_eq!(read(&mut host, c, "/work/a"), Ok(b"A".to_vec()));
        assert!(read(&mut host, c, "/work/new").is_err());
        assert!(host.write_file(c, b"/work/new", b"new"));
    }
    drop((ids, refused));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A copy restored from the snapshot of a template that owns two views
/// shares each one where the template has it.
fn a_restored_copy_has_each_view_in_its_place() {
    let mut host = Host::new();
    let template = spawn(&mut host, "idle", &[]);
    until_printed(&mut host, template, "idle\n");
    let dirs = ["/a", "/b", "/c"];
    for dir in dirs {
        let file = alloc::format!("{dir}/name");
        assert!(host.write_file(template, file.as_bytes(), dir.as_bytes()));
    }
    // In another order than their mount points'.
    for dir in ["/c", "/a", "/b"] {
        host.share_view(template, dir.as_bytes(), MIB)
            .expect("shared");
    }
    assert!(host.freeze(template));
    let live = host
        .spawn_from_template(template, true, false)
        .expect("a copy");
    let snapshot = host.template_snapshot(template).expect("its snapshot");
    let restored = host.resume(snapshot, Resume::Eager, true, false);
    let restored = restored.unwrap_or_else(|_| panic!("resumed"));
    for dir in dirs {
        let name = alloc::format!("{dir}/name");
        assert_eq!(read(&mut host, restored, &name), Ok(dir.into()), "{dir}");
        let new = alloc::format!("{dir}/new");
        assert!(host.write_file(restored, new.as_bytes(), dir.as_bytes()));
        assert_eq!(read(&mut host, live, &new), Ok(dir.into()), "shared");
    }
    assert!(host.drop_template(template));
}

/// Spec `files`, "Renames do not signal": a cell renaming, creating and
/// removing names in a loop, and another with no view of its files
/// listing and looking up the same paths in its own tree, at once: the
/// second's listings never change.
fn renames_do_not_signal() {
    let mut host = Host::new();
    let churn = spawn(&mut host, "viewer", &[b"churn", b"200"]);
    let watch = spawn(&mut host, "viewer", &[b"watch", b"200"]);
    host.run(|h| h.finished(churn).is_some() && h.finished(watch).is_some());
    assert_eq!(ended(&host, churn), (Ending::Exit(0), "churned\n".into()));
    assert_eq!(
        ended(&host, watch),
        (Ending::Exit(0), "listings unchanged\n".into())
    );
}

/// An owner with `/work` (`a`, `sub/b`) shared as a live view, `/data`
/// (`a`, `sub`) and `/secret`, idle.
fn owner(host: &mut Host) -> u32 {
    let owner = spawn(host, "idle", &[]);
    until_printed(host, owner, "idle\n");
    for (path, data) in [
        (&b"/work/a"[..], &b"A"[..]),
        (b"/work/sub/b", b"B"),
        (b"/data/a", b"DA"),
        (b"/data/sub/b", b"DB"),
        (b"/secret", b"the owner's"),
    ] {
        assert!(host.write_file(owner, path, data));
    }
    owner
}

/// Spec `files`, "Climbing out": a receiver opening `../../secret` from
/// the root of a live view and of a snapshot view finds nothing outside
/// them (neither its own `/secret` nor the owner's), and renaming across
/// either view's edge fails with `EXDEV`.
fn climb_out_of_a_view() {
    let mut host = Host::new();
    let owner = owner(&mut host);
    let mut files = crate::cell::no_files();
    files
        .put_file(b"/secret", b"the receiver's")
        .expect("a file");
    let climber = host
        .spawn_with_files(
            crate::cell::test_image("viewer"),
            &[b"viewer", b"climb"],
            files,
            true,
            true,
        )
        .expect("spawn");
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    host.grant_view(v, climber, b"/v", true, b"work")
        .expect("granted");
    host.grant_snapshot_view(owner, b"/data", climber, b"/s")
        .expect("a snapshot view");
    host.run(|h| h.finished(climber).is_some());
    assert_eq!(
        ended(&host, climber),
        (Ending::Exit(0), "climb ok\n".into())
    );
    assert_eq!(
        read(&mut host, owner, "/secret"),
        Ok(b"the owner's".to_vec())
    );
    assert_eq!(read(&mut host, owner, "/work/a"), Ok(b"A".to_vec()));
    assert!(host.kill(owner));
}

/// Spec `files`, "Shared work directory" and "Dataset handed over": a
/// receiver of a read-only live view and of a snapshot view can neither
/// write, create, remove nor rename in them (`EROFS`), nor write through
/// a descriptor opened for reading; the owner's files are as they were.
fn write_through_read_only() {
    let mut host = Host::new();
    let owner = owner(&mut host);
    let writer = spawn(&mut host, "viewer", &[b"read-only"]);
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    host.grant_view(v, writer, b"/r", false, b"work")
        .expect("granted");
    host.grant_snapshot_view(owner, b"/data", writer, b"/s")
        .expect("a snapshot view");
    host.run(|h| h.finished(writer).is_some());
    assert_eq!(
        ended(&host, writer),
        (Ending::Exit(0), "read-only ok\n".into())
    );
    assert_eq!(read(&mut host, owner, "/work/a"), Ok(b"A".to_vec()));
    assert_eq!(read(&mut host, owner, "/data/a"), Ok(b"DA".to_vec()));
    assert_eq!(
        read(&mut host, owner, "/work/new"),
        Err(rhizo_fs::Error::NotFound)
    );
    assert!(host.kill(owner));
}

/// Spec `snapshots`, "Links another cell may have made" (format version 23):
/// a link another cell made in a directory `owner` shares does not lead
/// `owner` to a file of its own, nor when it is resumed, or loaded from a
/// file with its views or without, saved again, forked, or made a template.
fn links_of_another_stay_marked_in_a_file() {
    let mut host = Host::new();
    let ids = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    host.run(|h| ids.iter().all(|&id| h.output(id) == Some(b"idle\n")));
    let [owner, other] = ids;
    assert!(host.write_file(owner, b"/secret", b"mine"));
    assert!(host.write_file(owner, b"/work/in", b"in"));
    assert!(host.write_file(other, b"/theirs/a", b"A"));
    let v = host.share_view(owner, b"/work", MIB).expect("shared");
    let theirs = host.share_view(other, b"/theirs", MIB).expect("shared");
    let g = host.grant_view(v, other, b"/w", true, b"work");
    let g = g.expect("granted");
    // The first mount point: `/work` is numbered after it in a file.
    host.grant_view(theirs, owner, b"/a", false, b"a")
        .expect("granted");
    assert!(host.make_link(other, b"/secret", b"/w/out"));
    assert!(host.make_link(other, b"in", b"/w/own"));
    let refused = |host: &mut Host, id: u32| {
        let out = read(host, id, "/work/out");
        assert_eq!(out, Err(rhizo_fs::Error::CrossDevice));
        assert_eq!(read(host, id, "/work/own"), Ok(b"in".to_vec()));
        assert_eq!(read(host, id, "/secret"), Ok(b"mine".to_vec()));
    };
    refused(&mut host, owner);
    let snapshot = host.suspend(owner).expect("suspended");
    let with = host.export_with_views(&snapshot).expect("exported");
    let plain = snapshot.export(&DirectMap, arch::mem::crc32c);
    let owner = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    refused(&mut host, owner);
    for (file, views) in [(with, true), (plain, false)] {
        let id = host
            .resume(loaded(file), Resume::Eager, true, true)
            .expect("loaded");
        assert_eq!(read(&mut host, id, "/a/a").is_ok(), views);
        refused(&mut host, id);
        // Suspended with no view to come back to, and saved again.
        let snapshot = host.suspend(id).expect("suspended");
        let again = snapshot.export(&DirectMap, arch::mem::crc32c);
        let id = host
            .resume(snapshot, Resume::Eager, true, true)
            .expect("resumed");
        refused(&mut host, id);
        let copy = host.fork(id, 1).expect("forked")[0];
        assert!(host.write_file(copy, b"/work/in2", b"copy"));
        assert!(read(&mut host, id, "/work/in2").is_err(), "its own");
        let template = host.load_template(loaded(again));
        let template = template.unwrap_or_else(|_| panic!("a template"));
        let made = host.spawn_from_template(template, true, true);
        let made = made.expect("spawned");
        for id in [copy, made] {
            refused(&mut host, id);
            assert!(host.kill(id));
        }
        assert!(host.kill(id));
        assert!(host.drop_template(template));
    }
    // Revoked, the links stay where they are.
    host.revoke(Actor::Host, g).expect("revoked");
    refused(&mut host, owner);
    for id in [owner, other] {
        assert!(host.kill(id));
    }
}

/// Spec `control-plane`, "A shared directory whose path is too long": an
/// export with views says so; the cell is suspended, saved without them and
/// resumed as any other.
fn a_view_too_deep_for_an_export_is_told() {
    let mut host = Host::new();
    let ids = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    host.run(|h| ids.iter().all(|&id| h.output(id) == Some(b"idle\n")));
    let [owner, receiver] = ids;
    assert!(host.write_file(owner, b"/work/a", b"A"));
    let v = host.share_view(owner, b"/work", 1 << 20).expect("shared");
    let deep = [&b"/"[..], &[b'd'; rhizo_fs::NAME_MAX]]
        .concat()
        .repeat(rhizo_fs::PATH_MAX / 256);
    let at = |name: &[u8]| [&deep, name].concat();
    assert!(host.write_file(receiver, &at(b"/f"), b"F"));
    let granted = host.grant_view(v, receiver, &at(b"/w"), true, b"w");
    granted.expect("granted");
    let copy = host.fork(receiver, 1).expect("forked")[0];
    assert!(host.write_file(copy, &at(b"/w/c"), b"C"));
    let snapshot = host.suspend(receiver).expect("suspended");
    let export = host.export_with_views(&snapshot);
    assert_eq!(export, Err(rhizo_fs::Error::NameTooLong));
    loaded(snapshot.export(&DirectMap, arch::mem::crc32c));
    let receiver = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert!(host.write_file(receiver, &at(b"/w/b"), b"B"));
    assert_eq!(read(&mut host, owner, "/work/b"), Ok(b"B".to_vec()));
    assert_eq!(read(&mut host, owner, "/work/c"), Ok(b"C".to_vec()));
}

/// An export with views holds a first export, its files decoded and a
/// second export at once: with room for one copy of a cell's 8 MiB file
/// above the kernel's reserve, it is refused, where it ended the kernel;
/// with room, it is made.
fn an_export_with_views_short_of_memory_is_refused() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    while host.output(id) != Some(b"idle\n") {
        host.step();
    }
    assert!(host.write_file(id, b"/big", &alloc::vec![7; 8 << 20]));
    let snapshot = host.suspend(id).expect("live");
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap();
    let room = kept as usize + (12 << 20) / FRAME_SIZE as usize;
    let export = short_of_frames(room, || host.export_with_views(&snapshot));
    assert_eq!(
        export,
        Err(rhizo_fs::Error::NoMemory),
        "no room for its copies"
    );
    assert!(host.export_with_views(&snapshot).is_ok(), "with room");
    drop((snapshot, host));
    assert_eq!(memory_balance(), before, "every frame back");
}
