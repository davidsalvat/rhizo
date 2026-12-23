//! Volumes on disk (designs D2, D5, D6 and D7 of `add-volumes`): attached
//! by the host, and granted to cells. The cell is `cells/src/bin/volume.rs`.

use super::*;
use crate::cell::{
    VolumeError, abandon_volume_request, detach_volume, volume_result, volumes_change,
};
use crate::disk;
use alloc::string::String;
use rhizo_cap::{Actor, Egress, Error as CapError, HOST, Limits, Spec};
use rhizo_cell::quota::Quota;
use rhizo_cell::threads::Wait;
use rhizo_fs::store::attach::TableError;
use rhizo_fs::store::format::Shape;
use rhizo_snapshot::HandleKind;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(volume_memory_is_set_aside_and_given_back),
    ktest_case!(volume_refused_attach_changes_nothing),
    ktest_case!(volumes_share_a_quarter_of_memory),
    ktest_case!(volume_attach_abandoned_gives_all_back),
    ktest_case!(volume_outlives_its_cell),
    ktest_case!(volume_commits_without_being_asked),
    ktest_case!(volume_larger_than_the_quota),
    ktest_case!(volume_moves_missing_pages_short_of_memory),
    ktest_case!(volume_wakes_an_idle_boot_cpu),
    ktest_case!(volume_revoked),
    ktest_case!(volume_refused_changes_nothing),
    ktest_case!(volume_flows_between_its_cells),
    ktest_case!(volume_across_suspend),
    ktest_case!(volume_gone_while_suspended),
    ktest_case!(volume_stays_recorded_in_a_save_with_views),
    ktest_case!(volume_copies_only_read),
    ktest_case!(volume_in_a_template),
    ktest_case!(volume_is_not_passed_to_a_child),
    // Last: no test after it has a disk.
    ktest_case!(volume_attach_ends_with_the_disk),
];

const SMALL: Shape = Shape {
    blocks: 512,
    files: 1024,
    cache: 256,
};

/// Runs a sleeping cell until `stop`: the host's run loop is what polls
/// the disk.
fn run_until(host: &mut Host, stop: impl FnMut(&mut Host) -> bool) {
    let cell = spawn(host, "sleeper", &[b"20000"]);
    host.run(stop);
    assert!(host.kill(cell), "over while the cell sleeps");
}

/// Runs `cell`, in mode `rounds` and past the first, into an `fsync` that
/// does not end before the disk's answers are let go: from here on they are
/// held.
fn hold_in_fsync(host: &mut Host, cell: u32) {
    disk::hold_answers(true);
    run_until(host, |h| h.waits(cell) && !h.asleep(cell));
}

/// How the request under way ended, with the grant it made.
fn granted(host: &mut Host) -> Result<Option<u32>, VolumeError> {
    let mut result = None;
    run_until(host, |_| {
        result = result.or_else(volume_result);
        result.is_some()
    });
    result.expect("over")
}

fn wait(host: &mut Host) -> Result<(), VolumeError> {
    granted(host).map(|g| assert_eq!(g, None))
}

/// Grants live cell `cell` volume `name` at `/v`.
fn grant(host: &mut Host, name: &[u8], cell: u32, write: bool) -> Result<u32, VolumeError> {
    host.grant_volume(name, cell, b"/v", write, b"volume")?;
    granted(host).map(|g| g.expect("a grant"))
}

/// Runs `host` until the volumes no cell holds are detached: as much is set
/// aside as when `before` was taken.
fn detached(host: &mut Host, before: u64) {
    run_until(host, |_| memory::RESERVE.frames() == before);
}

fn create(name: &[u8], shape: Shape) -> Result<(), VolumeError> {
    let mut host = Host::new();
    host.create_volume(name, shape)?;
    wait(&mut host)
}

/// Makes volume `name`, or finds it as an earlier test left it.
fn have(name: &[u8], shape: Shape) {
    let made = create(name, shape);
    let exists = Err(VolumeError::Table(TableError::Exists));
    assert!(made == Ok(()) || made == exists, "{made:?}");
}

fn attach(name: &[u8]) -> Result<(), VolumeError> {
    let mut host = Host::new();
    host.attach_volume(name)?;
    wait(&mut host)
}

/// Frames set aside, and the kernel's memory.
fn balance() -> (u64, (u64, usize)) {
    (memory::RESERVE.frames(), memory_balance())
}

/// [`balance`] without the count of heap blocks: tables that cells use for
/// the first time keep one, and the host what remains of cells that ended
/// and what attaching a failed volume again needs.
fn taken() -> (u64, u64) {
    let (aside, (memory, _)) = balance();
    (aside, memory)
}

/// Takes the answers of every request in flight.
fn settle_disk() {
    while disk::busy() {
        disk::poll(crate::cell::now_ns());
    }
}

/// The blocks of the store's table.
fn table() -> Vec<u8> {
    use crate::sync::Global;
    use rhizo_virtio::blk::{BLOCK, Done, Op};
    static READ: Global<Vec<u8>> = Global::new(Vec::new());
    let read = Op::Read {
        block: 0,
        blocks: 4,
    };
    let answer = |done: &Done<'_, memory::DirectMap>, _| {
        let mut data = alloc::vec![0; 4 * BLOCK];
        for (i, b) in data.as_chunks_mut().0.iter_mut().enumerate() {
            done.block(i, b);
        }
        READ.with(|r| *r = data);
    };
    disk::submit(read, answer, 0).expect("a read");
    settle_disk();
    READ.with(core::mem::take)
}

/// Spec `volumes`, "Volume memory set aside": cells may take less by what
/// the volume needs while it is attached, and as before once it is not.
fn volume_memory_is_set_aside_and_given_back() {
    have(b"small", SMALL);
    let before = balance();
    let free = memory::free_for_cells();
    attach(b"small").expect("attached");
    let taken = free - memory::free_for_cells();
    let needs = SMALL.memory() / FRAME_SIZE;
    // Give or take what the kernel's heap keeps.
    assert!(taken.abs_diff(needs) < 64, "{taken} of {needs}");

    detach_volume(b"small").expect("detached");
    assert_eq!(detach_volume(b"small"), Err(VolumeError::Attached(false)));
    assert_eq!(balance(), before);
}

/// Spec `volumes`: a refused attach changes neither memory nor the disk.
fn volume_refused_attach_changes_nothing() {
    have(b"small", SMALL);
    attach(b"small").expect("attached");
    let on_disk = table();
    let before = balance();
    let none = Err(VolumeError::Table(TableError::NotFound));
    assert_eq!(attach(b"none"), none);
    assert_eq!(attach(b"small"), Err(VolumeError::Attached(true)));
    let mut host = Host::new();
    host.attach_volume(b"none").unwrap_err();
    drop(host);
    assert_eq!(balance(), before);
    assert!(table() == on_disk, "the store's table is as it was");
    detach_volume(b"small").expect("detached");
}

/// Spec `volumes`, "Too much for the machine": two volumes that each fit in
/// a quarter of the memory cells share, but not together.
fn volumes_share_a_quarter_of_memory() {
    let quarter = memory::shared_frames() / 4;
    let shape = Shape {
        cache: (quarter * 6 / 10) as u32,
        ..SMALL
    };
    have(b"large-1", shape);
    have(b"large-2", shape);
    let empty = balance();
    attach(b"large-1").expect("the first fits");
    let before = balance();
    let taken = shape.memory().div_ceil(FRAME_SIZE);
    assert_eq!(
        attach(b"large-2"),
        Err(VolumeError::NoMemory {
            needs: shape.memory(),
            left: (quarter - taken) * FRAME_SIZE,
        })
    );
    assert_eq!(balance(), before);
    detach_volume(b"large-1").expect("detached");
    attach(b"large-2").expect("fits alone");
    detach_volume(b"large-2").expect("detached");
    assert_eq!(balance(), empty);
}

/// An attach dropped after some of its steps, with a read in flight: by
/// request, and by its host's end.
fn volume_attach_abandoned_gives_all_back() {
    have(b"small", SMALL);
    let before = balance();
    for asked in [true, false] {
        let mut host = Host::new();
        host.attach_volume(b"small").expect("started");
        // At most three of its steps: the log alone takes more reads.
        for _ in 0..3 {
            host.poll_disk(crate::cell::now_ns());
        }
        assert_eq!(volume_result(), None, "half way");
        assert_eq!(
            host.attach_volume(b"small"),
            Err(VolumeError::Busy),
            "one at a time"
        );
        assert!(memory::RESERVE.frames() > before.0, "set aside");
        if asked {
            abandon_volume_request();
        }
        drop(host);
        assert_eq!(balance(), before, "asked: {asked}");
        // Its last read is still at the disk: nothing starts until it is
        // answered, and the answer is nobody's.
        assert_eq!(attach(b"small"), Err(VolumeError::Busy));
        settle_disk();
        attach(b"small").expect("attached after all");
        detach_volume(b"small").expect("detached");
        assert_eq!(balance(), before);
    }
}

/// Spec `volumes`: what a cell wrote and synced, and what it only wrote
/// before it was killed, is there for the next cell, which may only read;
/// the volume is detached after each.
fn volume_outlives_its_cell() {
    for (name, mode, says) in [
        (&b"kept"[..], &b"keep"[..], "kept\n"),
        (b"left", b"change", "changed\n"),
    ] {
        have(name, SMALL);
        let before = taken();
        let mut host = Host::new();
        let writer = spawn(&mut host, "volume", &[mode]);
        grant(&mut host, name, writer, true).expect("granted");
        run_until(&mut host, |h| {
            h.finished(writer).is_some() || h.output(writer).is_some_and(|o| o == says.as_bytes())
        });
        if host.finished(writer).is_some() {
            assert_eq!(ended(&host, writer), (Ending::Exit(0), says.into()));
        } else {
            assert!(host.kill(writer));
        }
        detached(&mut host, before.0);

        let reader = spawn(&mut host, "volume", &[b"find"]);
        grant(&mut host, name, reader, false).expect("granted again");
        run_until(&mut host, |h| h.finished(reader).is_some());
        assert_eq!(ended(&host, reader), (Ending::Exit(0), "found\n".into()));
        detached(&mut host, before.0);
        drop(host);
        assert_eq!(taken(), before);
    }
}

/// Changes nobody syncs are committed after a while, with every cell asleep.
fn volume_commits_without_being_asked() {
    have(b"kept", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let cell = spawn(&mut host, "volume", &[b"change"]);
    grant(&mut host, b"kept", cell, true).expect("granted");
    run_until(&mut host, |h| {
        h.output(cell).is_some_and(|o| o == b"changed\n")
    });
    assert!(volumes_change(), "not yet");
    run_until(&mut host, |_| !volumes_change());
    assert!(host.kill(cell));
    assert_eq!(memory::RESERVE.frames(), before, "detached at once");
}

/// Spec `volumes`: a cell with a memory quota of 8 MiB writes and reads
/// back 24 MiB. What the volume caches meanwhile comes out of what was set
/// aside for it: no byte counts twice.
fn volume_larger_than_the_quota() {
    let shape = Shape {
        blocks: 8192,
        ..SMALL
    };
    have(b"wide", shape);
    let before = taken();
    attach(b"wide").expect("attached");
    let mut host = Host::new();
    let holder = spawn(&mut host, "idle", &[]);
    grant(&mut host, b"wide", holder, false).expect("granted");
    let (aside, free) = (memory::RESERVE.frames(), memory::free_for_cells());
    let cell = spawn(&mut host, "volume", &[b"large", b"24"]);
    let quota = Quota {
        memory: 8 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(cell, quota));
    grant(&mut host, b"wide", cell, true).expect("granted");
    run_until(&mut host, |h| h.finished(cell).is_some());
    assert_eq!(ended(&host, cell), (Ending::Exit(0), "large ok\n".into()));
    let cached = aside - memory::RESERVE.frames();
    assert!(cached >= 200, "{cached} frames of its cache in use");
    let moved = memory::free_for_cells().abs_diff(free);
    assert!(moved < 64, "{moved} frames of {cached} count twice");
    assert!(host.kill(holder));
    detached(&mut host, before.0);
    drop(host);
    assert_eq!(taken(), before);
}

/// A write and a read of a volume, from and into pages of a cell loaded
/// lazily that are not there yet: each is brought in from what the cell's
/// limit set aside, while another cell has all the memory that is left.
fn volume_moves_missing_pages_short_of_memory() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let first = spawn(&mut host, "volume", &[b"missing"]);
    host.run(|h| h.output(first) == Some(b"ready\n"));
    let snapshot = host.suspend(first).expect("suspended");
    let bytes = cpu::reloaded(&snapshot);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let cell = host.resume(bytes, Resume::Lazy, true, false);
    let cell = cell.unwrap_or_else(|_| panic!("loaded"));
    let limit = Quota {
        memory: 4 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(cell, limit), "its memory is set aside");
    grant(&mut host, b"small", cell, true).expect("granted");

    let hog = spawn(&mut host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    assert_eq!(memory::free_for_cells(), 0, "none left for others");
    let pages = |host: &mut Host| host.pending_pages(cell).expect("live");
    let missing = pages(&mut host);
    assert!(missing >= 50, "two buffers of 25 pages, of {missing}");
    assert!(host.write_file(cell, b"/go", b""));
    host.run(|h| h.finished(cell).is_some());
    assert_eq!(ended(&host, cell), (Ending::Exit(0), "moved\n".into()));
    assert!(host.kill(hog));
    detached(&mut host, before);
}

/// A cell kept off the boot CPU, which has nothing else to do than wait for
/// what the cell asks the disk: a wake-up lost costs seconds each time.
/// First alone, when the run must not end while the disk works for it, then
/// beside a cell that never stops on another CPU, when nothing but the
/// request itself wakes the boot CPU. That part needs the CPUs: sharing one,
/// the boot CPU never idles, and each round waits several slices of the
/// other cell instead (task 3.4 of `add-volumes`).
fn volume_wakes_an_idle_boot_cpu() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let cpus = crate::smp::count();
    let alone_on = |host: &mut Host, cell, cpu: usize| {
        if cpus > 3 {
            host.reparent_on(cell, HOST, 1 << cpu, Actor::Host)
                .expect("placed");
        }
    };
    for beside in [false, true] {
        if beside && cpus < 4 {
            break;
        }
        let spin = beside.then(|| spawn(&mut host, "spin", &[]));
        if let Some(spin) = spin {
            alone_on(&mut host, spin, 2);
        }
        let cell = spawn(&mut host, "volume", &[b"rounds", b"200"]);
        alone_on(&mut host, cell, 3);
        grant(&mut host, b"small", cell, true).expect("granted");
        host.run_until(crate::cell::now_ns() + 20_000_000_000, |h| {
            h.finished(cell).is_some()
        });
        let says = "going\nrounds ok\n".into();
        assert_eq!(ended(&host, cell), (Ending::Exit(0), says));
        assert!(spin.is_none_or(|id| host.kill(id)));
    }
    detached(&mut host, before);
}

/// Spec `volumes`: a cell whose grant is revoked, running or in a call that
/// waits for the disk, finds `EIO` in its calls and goes on; another holder
/// keeps the volume, which goes with its last grant.
fn volume_revoked() {
    have(b"small", SMALL);
    let before = taken();
    let mut host = Host::new();
    let other = spawn(&mut host, "idle", &[]);
    grant(&mut host, b"small", other, false).expect("granted");
    for i in 0..=20 {
        let cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
        let g = grant(&mut host, b"small", cell, true).expect("granted");
        run_until(&mut host, |h| h.output(cell).is_some_and(|o| !o.is_empty()));
        // At another point of a round each time; the last, in an `fsync`.
        if i < 20 {
            host.run_until(crate::cell::now_ns() + i * 37_000, |_| false);
        } else {
            hold_in_fsync(&mut host, cell);
        }
        host.revoke(Actor::Host, g).expect("revoked");
        disk::hold_answers(false);
        run_until(&mut host, |h| h.finished(cell).is_some());
        let says = "going\neio\n".into();
        assert_eq!(ended(&host, cell), (Ending::Exit(0), says));
        assert!(memory::RESERVE.frames() > before.0, "still attached");
    }
    assert!(host.kill(other));
    detached(&mut host, before.0);
    drop(host);
    assert_eq!(taken(), before);
}

/// Spec `volumes`: a grant refused leaves the cell, the memory and the
/// volumes as they were; one attached only for it is detached.
fn volume_refused_changes_nothing() {
    have(b"small", SMALL);
    let mut host = Host::new();
    let cell = spawn(&mut host, "idle", &[]);
    let other = spawn(&mut host, "idle", &[]);
    let before = taken();
    let invalid = VolumeError::Grant(CapError::Invalid);
    let refusals = |host: &mut Host| {
        let mut refused = |at: &[u8], cell, label: &[u8], e| {
            let asked = host.grant_volume(b"small", cell, at, true, label);
            assert_eq!(asked.and_then(|()| granted(host).map(|_| ())), Err(e));
        };
        refused(
            b"/v",
            12345,
            b"volume",
            VolumeError::Grant(CapError::NotFound),
        );
        refused(b"/v", cell, b"", invalid);
        refused(b"/", cell, b"volume", VolumeError::Grant(CapError::Exists));
    };
    refusals(&mut host);
    assert_eq!(
        grant(&mut host, b"none", cell, true),
        Err(VolumeError::Table(TableError::NotFound))
    );
    assert!(host.held(cell).is_empty());
    assert_eq!(taken(), before);

    // With the volume in use by another cell, it stays attached.
    grant(&mut host, b"small", other, true).expect("granted");
    let in_use = taken();
    refusals(&mut host);
    assert_eq!(
        grant(&mut host, b"small", other, true),
        Err(VolumeError::Grant(CapError::Exists))
    );
    assert!(host.held(cell).is_empty());
    assert_eq!(taken(), in_use);
    assert!(host.kill(other));
    detached(&mut host, before.0);
}

/// A volume that one cell writes and another reads is a flow between them,
/// as a live view is (design D7): a grant, or a promotion, that would let a
/// cell with no egress reach one with more is refused.
fn volume_flows_between_its_cells() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 8));
    assert!(host.set_egress(root, Egress::Full));
    let child = spawn(&mut host, "idle", &[]);
    let narrow = Spec {
        limits: Limits {
            memory: 4 << 20,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        egress: Egress::None,
        ceiling: Some(Egress::None),
        ..Spec::default()
    };
    host.adopt(child, root, narrow, Actor::Host)
        .expect("placed");
    grant(&mut host, b"small", child, true).expect("granted");
    let g = grant(&mut host, b"small", root, false).expect("an ancestor may read it");
    let promoted = host.reparent(child, HOST, Actor::Host);
    assert_eq!(promoted, Err(CapError::Denied));
    host.revoke(Actor::Host, g).expect("revoked");
    host.reparent(child, HOST, Actor::Host).expect("promoted");
    assert_eq!(
        grant(&mut host, b"small", root, false),
        Err(VolumeError::Grant(CapError::Denied)),
        "what the child writes would leave the machine"
    );
    // What the root reserves for its children goes with it.
    assert!(host.kill(child) && host.kill(root));
    detached(&mut host, before);
}

/// A cell with a volume in mode `across`, up to where it waits for `/go`.
fn across(host: &mut Host) -> (u32, u32) {
    let cell = spawn(host, "volume", &[b"across"]);
    let g = grant(host, b"small", cell, true).expect("granted");
    run_until(host, |h| h.output(cell) == Some(b"ready\n"));
    (cell, g)
}

/// Lets `cell`, resumed, go on; what it says then.
fn goes_on(host: &mut Host, cell: u32) -> String {
    assert!(host.write_file(cell, b"/go", b""));
    run_until(host, |h| h.finished(cell).is_some());
    let (ending, says) = ended(host, cell);
    assert_eq!(ending, Ending::Exit(0), "{says}");
    says
}

fn resumed(host: &mut Host, snapshot: Snapshot, mode: Resume) -> u32 {
    let cell = host.resume(snapshot, mode, true, false);
    cell.unwrap_or_else(|_| panic!("resumed"))
}

/// Whether a thread of the cell waited for a commit.
fn in_fsync(snapshot: &Snapshot) -> bool {
    let mut threads = snapshot.threads(0);
    threads
        .iter_mut()
        .any(|t| matches!(t.wait, Wait::Commit { .. }))
}

/// Spec `snapshots`, "Suspended with files open": a cell suspended and
/// resumed reads on from its offset, reads the file it removed and works in
/// the same directory, while another cell takes the numbers of the files
/// that go; suspended again and again at any point of its calls, `fsync`
/// among them, it goes on as if it had not been.
fn volume_across_suspend() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (cell, _) = across(&mut host);
    // What it has open stays in memory, its own: past its limit it is not
    // suspended, and runs on.
    let limit = Quota {
        memory: 4096,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(cell, limit));
    assert!(host.suspend(cell).is_none(), "past its limit");
    assert!(host.set_quota(cell, Quota::DEFAULT));
    let snapshot = host.suspend(cell).expect("suspended");
    let other = spawn(&mut host, "volume", &[b"keep"]);
    grant(&mut host, b"small", other, true).expect("granted");
    run_until(&mut host, |h| h.finished(other).is_some());
    assert_eq!(ended(&host, other), (Ending::Exit(0), "kept\n".into()));
    assert!(memory::RESERVE.frames() > before, "still attached");
    let cell = resumed(&mut host, snapshot, Resume::Lazy);
    assert_eq!(goes_on(&mut host, cell), "across\n");
    detached(&mut host, before);

    // From its start on, while it writes blocks that no commit holds yet.
    let mut cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
    grant(&mut host, b"small", cell, true).expect("granted");
    let mut says = String::new();
    for i in 0..20 {
        host.run_until(crate::cell::now_ns() + i * 23_000, |_| false);
        let snapshot = host.suspend(cell).expect("suspended");
        says += &ended(&host, cell).1;
        let mode = [Resume::Lazy, Resume::Eager][i as usize % 2];
        cell = resumed(&mut host, snapshot, mode);
    }
    run_until(&mut host, |h| {
        !says.is_empty() || h.output(cell).is_some_and(|o| !o.is_empty())
    });
    assert!(host.kill(cell), "it goes on");
    says += &ended(&host, cell).1;
    assert_eq!(says, "going\n");
    detached(&mut host, before);

    let mut cell = spawn(&mut host, "volume", &[b"rounds", b"200"]);
    grant(&mut host, b"small", cell, true).expect("granted");
    run_until(&mut host, |h| h.output(cell) == Some(b"going\n"));
    hold_in_fsync(&mut host, cell);
    let snapshot = host.suspend(cell).expect("suspended");
    disk::hold_answers(false);
    assert!(in_fsync(&snapshot));
    let mut says = ended(&host, cell).1;
    cell = resumed(&mut host, snapshot, Resume::Lazy);
    for i in 0..60 {
        host.run_until(crate::cell::now_ns() + i * 23_000, |_| false);
        if host.finished(cell).is_some() {
            break;
        }
        let snapshot = host.suspend(cell).expect("suspended");
        says += &ended(&host, cell).1;
        let mode = [Resume::Lazy, Resume::Eager][i as usize % 2];
        cell = resumed(&mut host, snapshot, mode);
    }
    run_until(&mut host, |h| h.finished(cell).is_some());
    let (ending, last) = ended(&host, cell);
    says += &last;
    assert_eq!((ending, &says[..]), (Ending::Exit(0), "going\nrounds ok\n"));
    detached(&mut host, before);
}

/// Spec `snapshots`, "Volumes in snapshots" and "Loaded without its volume":
/// a cell whose grant is revoked while it is suspended, or loaded from bytes
/// with no volume, finds an empty directory and `EIO`; the volume, whose
/// last grant went or whose suspended cell was dropped, is detached.
fn volume_gone_while_suspended() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (cell, g) = across(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    let loaded = resumed(&mut host, cpu::reloaded(&snapshot), Resume::Eager);
    assert_eq!(goes_on(&mut host, loaded), "lost\n");
    assert!(memory::RESERVE.frames() > before, "still attached");
    host.revoke(Actor::Host, g).expect("revoked");
    detached(&mut host, before);
    let cell = resumed(&mut host, snapshot, Resume::Lazy);
    assert_eq!(goes_on(&mut host, cell), "lost\n");

    let (cell, _) = across(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    host.drop_snapshot(&snapshot);
    detached(&mut host, before);
    // What the cell had open on it would keep the volume's memory.
    drop(snapshot);

    // One in an `fsync` that no commit will end.
    let cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
    let g = grant(&mut host, b"small", cell, true).expect("granted");
    run_until(&mut host, |h| h.output(cell) == Some(b"going\n"));
    hold_in_fsync(&mut host, cell);
    let snapshot = host.suspend(cell).expect("suspended");
    disk::hold_answers(false);
    assert!(in_fsync(&snapshot));
    host.revoke(Actor::Host, g)
        .expect("revoked, whoever holds it now");
    let cell = resumed(&mut host, snapshot, Resume::Lazy);
    run_until(&mut host, |h| h.finished(cell).is_some());
    assert_eq!(ended(&host, cell).0, Ending::Exit(0));
    detached(&mut host, before);
}

/// Design D8: a save with the cell's views in it holds their files, and of
/// a volume its record alone, at the mount point that is now the first.
fn volume_stays_recorded_in_a_save_with_views() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (owner, cell) = (spawn(&mut host, "idle", &[]), spawn(&mut host, "idle", &[]));
    assert!(host.write_file(owner, b"/d/x", b"in memory"));
    let view = host.share_view(owner, b"/d", 4096).expect("shared");
    let granted = host.grant_view(view, cell, b"/w", false, b"view");
    granted.expect("granted");
    grant(&mut host, b"small", cell, true).expect("granted");
    let snapshot = host.suspend(cell).expect("suspended");
    let volumes = |s: &Snapshot| {
        let mut handles = s.handles().handles;
        handles.retain(|h| matches!(h.kind, HandleKind::Volume { .. }));
        handles
    };
    let mut recorded = volumes(&snapshot);
    assert_eq!((recorded.len(), recorded[0].socket), (1, Some(1)));
    let bytes = host.export_with_views(&snapshot).expect("saved");
    let crc = crate::arch::mem::crc32c;
    let saved = Snapshot::from_bytes(bytes, arch::user::MACHINE, crc).expect("valid");
    recorded[0].socket = Some(0);
    assert_eq!(volumes(&saved), recorded);
    let files = saved.files();
    assert_eq!(files.detached(), [(b"/v".to_vec(), true, false)]);
    assert!(files.stat(None, b"/w/x").is_ok());
    host.drop_snapshot(&snapshot);
    detached(&mut host, before);
}

/// Lets the cells and the disk go on for a while.
fn pause(host: &mut Host) {
    let cell = spawn(host, "sleeper", &[b"20000"]);
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    assert!(host.kill(cell), "over while the cell sleeps");
}

/// A cell with a volume in mode `share`, up to where it waits for `/go`.
fn sharer(host: &mut Host) -> (u32, u32) {
    let cell = spawn(host, "volume", &[b"share"]);
    let g = grant(host, b"small", cell, true).expect("granted");
    run_until(host, |h| h.output(cell) == Some(b"ready\n"));
    (cell, g)
}

/// Spec `fork`, "Two copies of a writer": forks of a cell read what it goes
/// on writing and change nothing, through its descriptors open for writing
/// too, a copy of a copy among them and one suspended and resumed; so does
/// one forked in any call on the volume, `fsync` among them.
fn volume_copies_only_read() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (source, _) = sharer(&mut host);
    let mut copies = host.fork(source, 2).expect("forked");
    copies.extend(host.fork(copies[0], 1).expect("a copy forked"));
    let snapshot = host.suspend(copies[1]).expect("suspended");
    copies[1] = resumed(&mut host, snapshot, Resume::Lazy);
    for &copy in &copies {
        assert!(host.write_file(copy, b"/go", b""));
    }
    // The copies try to write before it does.
    pause(&mut host);
    assert_eq!(goes_on(&mut host, source), "ready\nwrote\n");
    run_until(&mut host, |h| {
        copies.iter().all(|&c| h.finished(c).is_some())
    });
    for copy in copies {
        assert_eq!(ended(&host, copy), (Ending::Exit(0), "only reads\n".into()));
    }
    detached(&mut host, before);

    let writer = spawn(&mut host, "volume", &[b"rounds"]);
    grant(&mut host, b"small", writer, true).expect("granted");
    run_until(&mut host, |h| h.output(writer) == Some(b"going\n"));
    let mut copies = Vec::new();
    for i in 0..20 {
        host.run_until(crate::cell::now_ns() + i * 23_000, |_| false);
        copies.extend(host.fork(writer, 1).expect("forked"));
    }
    hold_in_fsync(&mut host, writer);
    copies.extend(host.fork(writer, 1).expect("forked"));
    disk::hold_answers(false);
    assert!(host.write_file(writer, b"/go", b""));
    run_until(&mut host, |h| {
        let mut all = copies.iter().chain([&writer]);
        all.all(|&c| h.finished(c).is_some())
    });
    let says = "going\nrounds ok\n".into();
    assert_eq!(ended(&host, writer), (Ending::Exit(0), says));
    for copy in copies {
        assert_eq!(ended(&host, copy), (Ending::Exit(0), "only reads\n".into()));
    }
    detached(&mut host, before);
}

/// Spec `fork`, "Copies read their source's volumes", for templates: a copy
/// of one, or of its snapshot, reads the volume and writes nothing, also of
/// one frozen in a call on the volume that ended since; the volume stays
/// attached for the template alone, and goes with its grant or with it.
fn volume_in_a_template() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (template, g) = sharer(&mut host);
    assert!(host.freeze(template));
    let (writer, _) = sharer(&mut host);
    assert_eq!(goes_on(&mut host, writer), "ready\nwrote\n");
    assert!(memory::RESERVE.frames() > before, "still attached");
    let copy = host
        .spawn_from_template(template, true, false)
        .expect("copy");
    assert_eq!(goes_on(&mut host, copy), "only reads\n");
    let snapshot = host.template_snapshot(template).expect("its snapshot");
    let copy = resumed(&mut host, snapshot, Resume::Lazy);
    assert_eq!(goes_on(&mut host, copy), "only reads\n");

    let snapshot = host.template_snapshot(template).expect("its snapshot");
    host.revoke(Actor::Host, g).expect("revoked");
    detached(&mut host, before);
    let copy = host
        .spawn_from_template(template, true, false)
        .expect("copy");
    assert_eq!(goes_on(&mut host, copy), "lost\n");
    let copy = resumed(&mut host, snapshot, Resume::Lazy);
    assert_eq!(goes_on(&mut host, copy), "lost\n");
    assert!(host.drop_template(template));

    // A suspended cell loaded as a template: it may write, its copies not.
    let (cell, _) = sharer(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    let template = host.load_template(snapshot);
    let template = template.unwrap_or_else(|_| panic!("a template"));
    let (writer, _) = sharer(&mut host);
    assert_eq!(goes_on(&mut host, writer), "ready\nwrote\n");
    let copy = host
        .spawn_from_template(template, true, false)
        .expect("copy");
    assert_eq!(goes_on(&mut host, copy), "only reads\n");
    assert!(host.drop_template(template));
    detached(&mut host, before);

    for i in 0..=5 {
        let cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
        grant(&mut host, b"small", cell, true).expect("granted");
        run_until(&mut host, |h| h.output(cell) == Some(b"going\n"));
        if i < 5 {
            host.run_until(crate::cell::now_ns() + i * 123_000, |_| false);
        } else {
            hold_in_fsync(&mut host, cell);
        }
        assert!(host.freeze(cell));
        disk::hold_answers(false);
        // The disk ends what it does for it.
        pause(&mut host);
        let copy = host.spawn_from_template(cell, true, false).expect("copy");
        run_until(&mut host, |h| h.finished(copy).is_some());
        assert_eq!(ended(&host, copy), (Ending::Exit(0), "only reads\n".into()));
        assert!(host.drop_template(cell));
        detached(&mut host, before);
    }
}

/// Spec `cell-hierarchy`, "fork from inside" (design D13): a cell's child
/// made from a template that holds a volume the cell does not has none.
fn volume_is_not_passed_to_a_child() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (template, _) = sharer(&mut host);
    assert!(host.freeze(template));
    let mut files = rhizo_fs::Fs::new();
    let hello = crate::cell::test_image("hello");
    files.put_file(b"/hello", hello).expect("a program");
    let asker = crate::cell::test_image("asker");
    let asker = host.spawn_with_files(asker, &[b"asker", b"kinds"], files, true, false);
    let asker = asker.expect("spawn asker");
    let budget = Quota {
        memory: 48 << 20,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 3), "a budget for children");
    let spawns = rhizo_control::cell::kernel::SPAWN;
    host.grant_kernel(asker, spawns).expect("kernel endpoint");
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    host.run(|h| {
        let children: Vec<u32> = h.tree().children(asker).collect();
        for &child in &children {
            h.write_file(child, b"/go", b"");
        }
        let said = h.output(asker).unwrap_or_default();
        let mut lines = said.split_inclusive(|&b| b == b'\n');
        let made = lines.any(|l| l.starts_with(b"template") && l.ends_with(b"\n"));
        made && children.is_empty()
    });
    let mut theirs = host.take_finished().into_iter().map(|f| f.output);
    assert!(
        theirs.any(|o| o == b"lost\n"),
        "the child reached the volume"
    );
    assert!(host.kill(asker));
    host.run(|_| false);
    assert!(host.drop_template(template));
    detached(&mut host, before);
}

/// The disk given up under an attach, as after 30 s without an answer (but
/// not if it answered, however late the host looks): the attach fails and
/// gives back what it took, and every later request fails. So does every
/// call of a cell on a volume it holds, with `EIO`; the volume is detached
/// with its last grant.
fn volume_attach_ends_with_the_disk() {
    have(b"small", SMALL);
    have(b"kept", SMALL);
    let empty = taken();
    let late = || crate::cell::now_ns() + 31_000_000_000;
    let mut host = Host::new();
    let cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
    grant(&mut host, b"kept", cell, true).expect("granted");
    run_until(&mut host, |h| h.output(cell).is_some_and(|o| !o.is_empty()));
    let before = memory::RESERVE.frames();
    host.attach_volume(b"small").expect("started");
    let result = loop {
        settle_disk();
        host.poll_disk(late());
        if let Some(result) = volume_result() {
            break result;
        }
    };
    assert_eq!(result, Ok(None), "every request was answered");
    detach_volume(b"small").expect("detached");
    disk::hold_answers(true);
    host.attach_volume(b"small").expect("started");
    host.poll_disk(late());
    disk::hold_answers(false);
    assert_eq!(volume_result(), Some(Err(VolumeError::Disk)), "given up");
    assert_eq!(host.attach_volume(b"small"), Err(VolumeError::Disk));
    // Give or take what the volume in use held for its last requests.
    let moved = memory::RESERVE.frames().abs_diff(before);
    assert!(moved < 64, "{moved} frames of what it took are not back");

    run_until(&mut host, |h| h.finished(cell).is_some());
    let says = "going\neio\n".into();
    assert_eq!(ended(&host, cell), (Ending::Exit(0), says));
    drop(host);
    assert_eq!(taken(), empty, "detached all the same");

    let refused = || {
        assert_eq!(create(b"new", SMALL), Err(VolumeError::Disk));
        assert_eq!(attach(b"small"), Err(VolumeError::Disk));
        balance()
    };
    // The first one also forgets the store's table, not known to be whole.
    assert_eq!(refused(), refused());
}
