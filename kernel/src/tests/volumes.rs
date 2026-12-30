//! Volumes on disk (designs D2, D5, D6 and D7 of `add-volumes`): attached
//! by the host, and granted to cells. The cell is `cells/src/bin/volume.rs`.

use super::*;
use crate::cell::{
    VolumeBind, VolumeError, abandon_volume_request, detach_volume, hold_volume_sends,
    volume_asked, volume_commits, volume_number, volume_result, volumes_change, volumes_served,
};
use crate::disk;
use alloc::string::String;
use rhizo_cap::{Actor, Egress, Error as CapError, HOST, Limits, Object, Rights, Spec};
use rhizo_cell::quota::Quota;
use rhizo_cell::threads::Wait;
use rhizo_fs::store::attach::TableError;
use rhizo_fs::store::format::{Change, Log, Refused, Shape, Table, Writer};
use rhizo_snapshot::{Handle, HandleKind};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(volume_memory_is_set_aside_and_given_back),
    ktest_case!(volume_refused_attach_changes_nothing),
    ktest_case!(volumes_share_a_quarter_of_memory),
    ktest_case!(volume_attach_abandoned_gives_all_back),
    ktest_case!(volume_outlives_its_cell),
    ktest_case!(volume_commits_without_being_asked),
    ktest_case!(volume_commit_is_not_paid_by_another_domain),
    ktest_case!(volume_idle_is_not_asked_beside_a_commit),
    ktest_case!(volume_fails_with_a_flush_of_others),
    ktest_case!(volume_grows_under_its_cells),
    ktest_case!(volume_growth_refused_changes_nothing),
    ktest_case!(volumes_wait_for_the_disk_in_order),
    ktest_case!(volume_colluders),
    ktest_case!(volume_beside_an_fsync_storm),
    ktest_case!(volume_forged),
    ktest_case!(volume_commit_halves_the_slices_beside_it),
    ktest_case!(volume_commit_moves_no_cpu_share, 90),
    ktest_case!(volume_larger_than_the_quota),
    ktest_case!(volume_moves_missing_pages_short_of_memory),
    ktest_case!(volume_wakes_an_idle_boot_cpu),
    ktest_case!(volume_revoked),
    ktest_case!(volume_refused_changes_nothing),
    ktest_case!(volume_refused_without_a_view_number),
    ktest_case!(volume_flows_between_its_cells),
    ktest_case!(volume_across_suspend),
    ktest_case!(volume_gone_while_suspended),
    ktest_case!(volume_stays_recorded_in_a_save_with_views),
    ktest_case!(volume_copies_only_read),
    ktest_case!(volume_in_a_template),
    ktest_case!(volume_goes_with_the_last_copy_of_a_template),
    ktest_case!(volume_is_not_passed_to_a_child),
    ktest_case!(volume_bound_at_load),
    ktest_case!(volume_refused_at_load),
    ktest_case!(volume_bound_in_a_bundle),
    // Last: no test after it has a disk.
    ktest_case!(volume_attach_ends_with_the_disk),
];

const SMALL: Shape = Shape {
    blocks: 512,
    files: 1024,
    cache: 256,
};

/// A block of the disk.
type Block = [u8; FRAME_SIZE as usize];

/// As [`SMALL`], of few files.
const FEW: Shape = Shape {
    files: 128,
    ..SMALL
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
    run_until(host, |h| h.waits_on_disk(cell));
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

/// As [`wait`], with no cell running meanwhile.
fn polled(host: &mut Host) -> Result<Option<u32>, VolumeError> {
    loop {
        host.poll_disk(crate::cell::now_ns());
        if let Some(result) = volume_result() {
            return result;
        }
    }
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
    host.create_volume(name, shape, None)?;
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

/// Hostile (design D11): a commit that is due, of a volume whose cell ended,
/// is not begun by a cell of another domain that waits for its own volume's:
/// that takes milliseconds with interrupts masked. The boot CPU, kept from
/// it meanwhile, begins it.
fn volume_commit_is_not_paid_by_another_domain() {
    have(b"kept", SMALL);
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    hold_volume_sends(true);
    let writer = spawn(&mut host, "volume", &[b"change"]);
    grant(&mut host, b"kept", writer, true).expect("granted");
    run_until(&mut host, |h| h.output(writer) == Some(b"changed\n"));
    assert!(host.kill(writer));
    let other = spawn(&mut host, "volume", &[b"rounds", b"1"]);
    grant(&mut host, b"small", other, true).expect("granted");
    run_until(&mut host, |h| h.waits_on_disk(other));
    assert!(volume_commits(b"small"), "its own is begun by its call");
    assert!(!volume_commits(b"kept"), "begun by another domain's call");
    hold_volume_sends(false);
    run_until(&mut host, |h| h.finished(other).is_some());
    let says = "going\nrounds ok\n".into();
    assert_eq!(ended(&host, other), (Ending::Exit(0), says));
    detached(&mut host, before);
}

/// Hostile (task 3.4b of `add-volumes`): while a volume commits, the boot
/// CPU's polls ask it alone, not every volume attached: whatever cell that
/// CPU runs pays for them. The idle one still does its cell's `fsync` after.
fn volume_idle_is_not_asked_beside_a_commit() {
    have(b"kept", SMALL);
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let idle = spawn(&mut host, "volume", &[b"across"]);
    grant(&mut host, b"kept", idle, true).expect("granted");
    run_until(&mut host, |h| h.output(idle) == Some(b"ready\n"));
    run_until(&mut host, |_| !volumes_change());
    let busy = spawn(&mut host, "volume", &[b"rounds", b"200"]);
    grant(&mut host, b"small", busy, true).expect("granted");
    host.run_to_pause(busy, b"going", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    hold_in_fsync(&mut host, busy);
    let asked = [b"kept".as_slice(), b"small"].map(volume_asked);
    for _ in 0..100 {
        host.poll_disk(crate::cell::now_ns());
    }
    assert!(volume_commits(b"small"), "held");
    assert_eq!(volume_asked(b"kept"), asked[0], "idle, and asked");
    assert_eq!(volume_asked(b"small"), asked[1] + 100, "its commit goes on");
    disk::hold_answers(false);
    run_until(&mut host, |h| h.finished(busy).is_some());
    assert!(host.write_file(idle, b"/go", b""));
    run_until(&mut host, |h| h.finished(idle).is_some());
    assert_eq!(ended(&host, idle).1, "ready\nacross\n");
    detached(&mut host, before);
}

/// Spec `volumes`, "A failed flush is everybody's in doubt": a flush of the
/// store's table fails while a commit of a volume is written and has asked
/// for no flush, then the volume's own as a table is written. Each time both
/// fail; another volume, with nothing on its way to the disk, goes on. What
/// failed works when it is asked for again.
fn volume_fails_with_a_flush_of_others() {
    for (own, new) in [(false, &b"doubt0"[..]), (true, b"doubt1")] {
        have(b"kept", SMALL);
        have(b"small", SMALL);
        let before = memory::RESERVE.frames();
        let mut host = Host::new();
        let idle = spawn(&mut host, "volume", &[b"across"]);
        grant(&mut host, b"kept", idle, true).expect("granted");
        run_until(&mut host, |h| h.output(idle) == Some(b"ready\n"));
        run_until(&mut host, |_| !volumes_change());
        let busy = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
        grant(&mut host, b"small", busy, true).expect("granted");
        run_until(&mut host, |h| h.output(busy) == Some(b"going\n"));
        // Its writes are answered, and nobody sends its flush. If that was
        // sent already, the commit is over: the same with the next one.
        loop {
            hold_in_fsync(&mut host, busy);
            hold_volume_sends(true);
            disk::hold_answers(false);
            settle_disk();
            if volume_commits(b"small") {
                break;
            }
            hold_volume_sends(false);
            host.poll_disk(crate::cell::now_ns()); // wakes the cell
        }
        hold_volume_sends(!own);
        if own {
            disk::hold_answers(true);
            host.poll_disk(crate::cell::now_ns()); // sends it
        }
        host.create_volume(new, SMALL, None).expect("started");
        disk::fail_flush();
        disk::hold_answers(false);
        assert_eq!(polled(&mut host), Err(VolumeError::Disk), "own: {own}");
        hold_volume_sends(false);
        // Nor does it grow: its last commit is in doubt.
        let aside = memory::RESERVE.frames();
        host.grow_volume(b"small", None, None).expect("started");
        assert_eq!(polled(&mut host), Err(VolumeError::Disk));
        assert_eq!(memory::RESERVE.frames(), aside);
        run_until(&mut host, |h| h.finished(busy).is_some());
        let says = "going\neio\n".into();
        assert_eq!(ended(&host, busy), (Ending::Exit(0), says), "own: {own}");
        assert!(host.write_file(idle, b"/go", b""));
        run_until(&mut host, |h| h.finished(idle).is_some());
        assert_eq!(ended(&host, idle).1, "ready\nacross\n");
        detached(&mut host, before);

        let again = spawn(&mut host, "volume", &[b"rounds", b"1"]);
        grant(&mut host, b"small", again, true).expect("granted again");
        run_until(&mut host, |h| h.finished(again).is_some());
        assert_eq!(ended(&host, again).1, "going\nrounds ok\n");
        detached(&mut host, before);
        drop(host);
        have(new, SMALL);
    }
}

fn grow(
    host: &mut Host,
    name: &[u8],
    blocks: Option<u32>,
    files: Option<u32>,
) -> Result<(), VolumeError> {
    host.grow_volume(name, blocks, files)?;
    wait(host)
}

/// Spec `volumes`, "Full, then grown": a cell that was refused a block
/// writes on in the same file once its volume has grown, while another
/// reads. A growth whose table the disk failed leaves it full. No memory is
/// kept in the end, and it holds all of it once attached again.
fn volume_grows_under_its_cells() {
    have(b"grows", FEW);
    let before = taken();
    let mut host = Host::new();
    let writer = spawn(&mut host, "volume", &[b"fills", b"2"]);
    grant(&mut host, b"grows", writer, true).expect("granted");
    let mut said = String::from(" blocks=512 errno=28\n");
    run_until(&mut host, |h| h.output(writer) == Some(said.as_bytes()));
    let reader = spawn(&mut host, "volume", &[b"watch"]);
    grant(&mut host, b"grows", reader, false).expect("granted");
    run_until(&mut host, |h| h.output(reader) == Some(b"reading\n"));
    // What it wrote is durable: a flush that fails is not its own.
    run_until(&mut host, |_| !volumes_change());

    disk::fail_flush();
    let failed = grow(&mut host, b"grows", Some(1024), Some(256));
    assert_eq!(failed, Err(VolumeError::Disk));
    assert!(host.write_file(writer, b"/go0", b""));
    said += " blocks=512 errno=28\n";
    run_until(&mut host, |h| h.output(writer) == Some(said.as_bytes()));

    assert_eq!(grow(&mut host, b"grows", Some(1024), Some(256)), Ok(()));
    assert_eq!(grow(&mut host, b"grows", None, None), Ok(()), "as it is");
    let largest = grow(&mut host, b"grows", Some(1 << 20), None);
    assert!(matches!(
        largest,
        Err(VolumeError::Table(TableError::Largest(_)))
    ));
    assert!(host.write_file(writer, b"/go1", b""));
    run_until(&mut host, |h| h.finished(writer).is_some());
    said += " blocks=1024 errno=28\n";
    assert_eq!(ended(&host, writer), (Ending::Exit(0), said));
    assert!(host.write_file(reader, b"/go", b""));
    run_until(&mut host, |h| h.finished(reader).is_some());
    let all = "reading\n blocks=1024\n".into();
    assert_eq!(ended(&host, reader), (Ending::Exit(0), all));
    detached(&mut host, before.0);

    // Not attached, it grows too.
    assert_eq!(grow(&mut host, b"grows", Some(1100), None), Ok(()));
    assert_eq!(memory::RESERVE.frames(), before.0);
    let again = spawn(&mut host, "volume", &[b"full"]);
    grant(&mut host, b"grows", again, false).expect("granted again");
    run_until(&mut host, |h| h.finished(again).is_some());
    let all = " blocks=1024\n".into();
    assert_eq!(ended(&host, again), (Ending::Exit(0), all));
    detached(&mut host, before.0);
    drop(host);
    assert_eq!(taken(), before);
}

/// Spec `volumes`: a growth that memory has no room for says what it needs,
/// and leaves the free memory, the volume and the store as they were.
fn volume_growth_refused_changes_nothing() {
    let quarter = memory::shared_frames() / 4;
    // Files are what takes memory: 512 bytes each.
    let more = 32768 * 512 / FRAME_SIZE;
    let shape = Shape {
        cache: (quarter - more / 2) as u32,
        ..FEW
    };
    have(b"files", shape);
    let before = balance();
    attach(b"files").expect("attached");
    let (on_disk, with) = (table(), balance());
    let mut host = Host::new();
    let refused = grow(&mut host, b"files", None, Some(32768));
    drop(host);
    let Err(VolumeError::NoMemory { needs, left }) = refused else {
        panic!("{refused:?}");
    };
    let taken = shape.memory().div_ceil(FRAME_SIZE);
    assert_eq!(left, (quarter - taken) * FRAME_SIZE);
    assert!(needs > left && needs <= more * FRAME_SIZE, "{needs}");
    assert_eq!(balance(), with);
    assert!(table() == on_disk, "the store's table is as it was");
    drop(on_disk);
    detach_volume(b"files").expect("detached");
    assert_eq!(balance(), before);
}

/// Two of [`waiters`] fill the disk's queue, and the others wait for room.
const WAITERS: [&[u8]; 5] = [b"full0", b"full1", b"first", b"ends", b"last"];

/// A cell for each volume of [`WAITERS`], ready to write more than the
/// volume's requests carry at once.
fn waiters(host: &mut Host) -> [u32; 5] {
    let cells = WAITERS.map(|name| {
        let cell = spawn(host, "volume", &[b"burst"]);
        grant(host, name, cell, true).expect("granted");
        run_until(host, |h| h.output(cell) == Some(b"ready\n"));
        cell
    });
    run_until(host, |_| !volumes_change());
    cells
}

/// Lets them write one after another, with the disk's answers held from here
/// on; the numbers of the volumes that wait for room, in order.
fn fill_the_disk(host: &mut Host, cells: [u32; 5]) -> Vec<u32> {
    disk::hold_answers(true);
    volumes_served();
    for cell in cells {
        assert!(host.write_file(cell, b"/go", b""));
        run_until(host, |h| h.waits_on_disk(cell));
    }
    let mut waiting = volumes_served().0;
    waiting.dedup(); // one volume's, from two CPUs at once
    waiting
}

/// Hostile (design D11): volumes of other cells fill the disk's queue, and
/// three more find no room, one after another; the cell of the second ends
/// as it waits. The next requests the disk takes are one of each, in the
/// order they came, though each has more to send.
fn volumes_wait_for_the_disk_in_order() {
    WAITERS.iter().for_each(|n| have(n, SMALL));
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let cells = waiters(&mut host);
    let numbers = WAITERS.map(volume_number);
    let waiting = fill_the_disk(&mut host, cells);
    assert_eq!(waiting, numbers[2..], "a full queue");
    assert!(host.kill(cells[3]));
    disk::hold_answers(false);
    let mut served = Vec::new();
    while served.len() < waiting.len() {
        host.poll_disk(crate::cell::now_ns());
        served.extend(volumes_served().1);
    }
    assert_eq!(served[..3], waiting, "in order, one of each");
    for cell in cells.into_iter().filter(|&c| c != cells[3]) {
        run_until(&mut host, |h| h.finished(cell).is_some());
        assert_eq!(ended(&host, cell).1, "ready\nburst\n");
    }
    detached(&mut host, before);
}

/// The `probe` of a cell on new volume `name`, with a cell of another domain
/// that floods volume `theirs` beside it: that one ends a round before each
/// of the probe's, so it is at work all along.
fn probed(name: &[u8], theirs: Option<&[u8]>) -> String {
    create(name, FEW).expect("a new volume");
    // While no other host is alive: making it takes one.
    if let Some(theirs) = theirs {
        have(theirs, FEW);
    }
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let probe = spawn(&mut host, "volume", &[b"probe"]);
    grant(&mut host, name, probe, true).expect("granted");
    let flood = theirs.map(|theirs| {
        let flood = spawn(&mut host, "volume", &[b"flood"]);
        grant(&mut host, theirs, flood, true).expect("granted");
        assert_ne!(host.domain(flood), host.domain(probe));
        flood
    });
    // Neither ends before it is told to: what it printed says why.
    let live = |h: &Host, cell| {
        if h.finished(cell).is_some() {
            panic!("{:?}", ended(h, cell));
        }
    };
    let said = |h: &mut Host, cell| h.output(cell).map_or(0, <[u8]>::len);
    for go in [b"/go0", b"/go1"] {
        run_until(&mut host, |h| {
            live(h, probe);
            h.output(probe).is_some_and(|o| o.ends_with(b"ready\n"))
        });
        if let Some(flood) = flood {
            let done = said(&mut host, flood);
            run_until(&mut host, |h| {
                live(h, flood);
                said(h, flood) > done
            });
        }
        // Past the `ready` just seen: it may print the next before the host
        // looks again.
        let shown = said(&mut host, probe);
        assert!(host.write_file(probe, go, b""));
        run_until(&mut host, |h| {
            h.finished(probe).is_some() || said(h, probe) > shown
        });
    }
    run_until(&mut host, |h| h.finished(probe).is_some());
    let (ending, says) = ended(&host, probe);
    assert_eq!(ending, Ending::Exit(0), "{says}");
    if let Some(flood) = flood {
        assert!(host.kill(flood), "it went on");
    }
    detached(&mut host, before);
    says
}

/// Hostile (spec `isolation`, "Colluders on two volumes"; spec `volumes`,
/// "Full volume"): what a cell sees of its volume as it fills it, in blocks
/// and in files, lists it and reads it is the same, apart from times, with a
/// cell of another domain that does the same to its own. It holds what it
/// was made for, and data written over other data always fits.
fn volume_colluders() {
    let alone = probed(b"alone", None);
    let round = "ready\n blocks=512 errno=28 files=127 errno=28 names=";
    assert_eq!(alone.matches(round).count(), 2, "{alone}");
    assert_eq!(probed(b"beside", Some(b"flood")), alone);
}

/// Hostile (spec `isolation`, "fsync storm"): beside a cell whose 32 threads
/// call `fsync` without pause on its volume, a cell writes 4 MiB to another
/// and reads it all back, four times what the volume's cache holds.
fn volume_beside_an_fsync_storm() {
    have(b"storm", SMALL);
    let blocks = 2048;
    have(b"calm", Shape { blocks, ..SMALL });
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let storm = spawn(&mut host, "volume", &[b"storm"]);
    grant(&mut host, b"storm", storm, true).expect("granted");
    run_until(&mut host, |h| h.output(storm) == Some(b"storming\n"));
    let calm = spawn(&mut host, "volume", &[b"large", b"4"]);
    grant(&mut host, b"calm", calm, true).expect("granted");
    run_until(&mut host, |h| h.finished(calm).is_some());
    assert_eq!(ended(&host, calm), (Ending::Exit(0), "large ok\n".into()));
    assert!(host.kill(storm), "it went on");
    detached(&mut host, before);
}

/// Writes `blocks` to the disk from `at`, whatever they are.
fn overwrite(at: u64, blocks: &[Box<Block>]) {
    for (block, b) in (at..).zip(blocks) {
        let data: &[&Block] = &[b];
        let op = rhizo_virtio::blk::Op::Write { block, data };
        disk::submit(op, |done, _| assert!(done.ok), 0).expect("a write");
        settle_disk();
    }
}

/// Hostile (spec `isolation`, "Forged store"): records with right checksums
/// that name a block outside the volume, one block in two files, a file
/// larger than the volume, a path for a name, and directories inside each
/// other: the volume is refused whole, with the reason, and gives back what
/// was set aside for it; another one works beside it. As it was, it is
/// attached again.
fn volume_forged() {
    let crc = crate::arch::mem::crc32c;
    have(b"small", SMALL);
    have(b"forged", SMALL);
    let raw = table();
    let blocks: Vec<&Block> = raw.as_chunks().0.iter().collect();
    let blocks = blocks.try_into().expect("the table's blocks");
    let size = disk::blocks().expect("a disk");
    let table = Table::decode(blocks, size, crc).expect("whole");
    let volumes = table.expect("a store").volumes;
    let forged = volumes.iter().find(|v| v.name == b"forged");
    let forged = forged.expect("it is there");
    // Its only record: the first of a new volume, in log 1.
    let record = |changes: &[Change<'_>]| {
        let mut out = Vec::new();
        let mut writer = Writer::new(Log::new(crc, &forged.id, 1), 1, 0);
        let mut push = |b: &Block| out.push(Box::new(*b));
        for &c in changes {
            writer.push(c, &mut push);
        }
        writer.finish(&mut push);
        overwrite(forged.start + forged.room.log_at(1), &out);
    };
    let make = |ino, dir| Change::Make { ino, dir, made: 1 };
    let name = |dir, ino, name| Change::Name { dir, ino, name };
    let size = |ino, blocks: u32| {
        let size = u64::from(blocks) * FRAME_SIZE;
        Change::Size { ino, size }
    };
    let held = |ino, at| Change::Held {
        ino,
        first: 0,
        at,
        count: 1,
    };
    let (a, b) = (name(0, 1, b"a"), name(0, 2, b"b"));
    let file = [make(1, false), a, size(1, 1)];
    let other = [make(2, false), b, size(2, 1)];
    let past = held(1, forged.shape.data());
    let twice = [held(1, 7), held(2, 7)];
    let large = [make(1, false), a, size(1, forged.shape.blocks + 1)];
    let up = [make(1, false), name(0, 1, b"../a")];
    let dirs = [
        make(1, true),
        make(2, true),
        name(1, 2, b"b"),
        name(2, 1, b"a"),
    ];
    let forgeries = [
        ([&file[..], &[past]].concat(), "a block's place"),
        (
            [&file[..], &other, &twice].concat(),
            "a block in two places",
        ),
        (large.to_vec(), "a file's size"),
        (up.to_vec(), "a file's name"),
        (dirs.to_vec(), "a node outside the tree"),
    ];
    let before = balance();
    for (changes, why) in &forgeries {
        record(changes);
        let refused = VolumeError::Refused(Refused::Corrupt(why));
        assert_eq!(attach(b"forged"), Err(refused));
        attach(b"small").expect("another volume of the store");
        detach_volume(b"small").expect("detached");
        assert_eq!(balance(), before, "{why}");
    }
    record(&[]);
    attach(b"forged").expect("as it was made");
    detach_volume(b"forged").expect("detached");
}

/// While a commit waits for the disk, the boot CPU looks at it twice as
/// often: busy cells beside it run half slices (task 3.4c of `add-volumes`),
/// and whole ones otherwise. The timer's ticks are counted, not the time, as
/// a loaded host stretches both kinds of slice.
fn volume_commit_halves_the_slices_beside_it() {
    const SLICES: u64 = 40;
    // How many ticks that many slices of the boot CPU, alone, take. A whole
    // slice ends at its second; a half one at its first, unless that one
    // was pending as it began. The volume's cell may take a turn of its own
    // before it waits again.
    let ticks = |host: &mut Host| {
        use crate::prof::{self, Count};
        prof::start();
        while prof::get(Count::Requeued) < SLICES {
            host.step();
        }
        prof::stop().count(Count::Interrupts)
    };
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let cell = spawn(&mut host, "volume", &[b"rounds", b"200"]);
    grant(&mut host, b"small", cell, true).expect("granted");
    host.run_to_pause(cell, b"going", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    hold_in_fsync(&mut host, cell);
    let spins = [(); 2].map(|()| spawn(&mut host, "spin", &[]));
    let half = ticks(&mut host);
    assert!(volume_commits(b"small"), "held");
    disk::hold_answers(false);
    assert!(host.kill(cell));
    run_until(&mut host, |_| !disk::busy() && !volumes_change());
    let whole = ticks(&mut host);
    assert!(
        half < 3 * SLICES / 2 && whole > 3 * SLICES / 2,
        "{half} ticks beside a commit, {whole} with nothing asked"
    );
    for id in spins {
        assert!(host.kill(id));
    }
    detached(&mut host, before);
}

/// A cell that keeps the disk busy, and so the slices of the boot CPU short,
/// moves no CPU time between others: weights and caps hold as they do
/// without it (task 3.4c of `add-volumes`).
fn volume_commit_moves_no_cpu_share() {
    use super::shares::*;
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
    grant(&mut host, b"small", cell, true).expect("granted");
    run_until(&mut host, |h| h.output(cell) == Some(b"going\n"));
    for holds in [domains_share_by_weight, root_weights_share_a_cpu, || {
        capped_gang(|_, _| ())
    }] {
        hold_in_fsync(&mut host, cell);
        holds();
        assert!(disk::busy() && volume_commits(b"small"), "all the while");
        disk::hold_answers(false);
    }
    assert!(host.kill(cell));
    detached(&mut host, before);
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
/// other cell instead (task 3.4c of `add-volumes`).
fn volume_wakes_an_idle_boot_cpu() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    host.wait_unwatched();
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

/// Spec `files`, "Live view numbers are never used twice": with none left, a
/// volume attached for a grant is refused and detached, its files as they
/// were.
fn volume_refused_without_a_view_number() {
    have(b"kept", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let writer = spawn(&mut host, "volume", &[b"keep"]);
    grant(&mut host, b"kept", writer, true).expect("granted");
    run_until(&mut host, |h| h.finished(writer).is_some());
    assert_eq!(ended(&host, writer), (Ending::Exit(0), "kept\n".into()));
    detached(&mut host, before);

    let reader = spawn(&mut host, "volume", &[b"find"]);
    let last = crate::cell::set_last_view(u32::MAX);
    assert_eq!(
        grant(&mut host, b"kept", reader, false),
        Err(VolumeError::Grant(CapError::NoMemory))
    );
    detached(&mut host, before);
    assert!(host.held(reader).is_empty());

    crate::cell::set_last_view(last);
    grant(&mut host, b"kept", reader, false).expect("granted again");
    run_until(&mut host, |h| h.finished(reader).is_some());
    assert_eq!(ended(&host, reader), (Ending::Exit(0), "found\n".into()));
    detached(&mut host, before);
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

/// A cell in mode `rounds` with the volume, suspended in an `fsync` after
/// its first round, and its grant.
fn stopped_in_fsync(host: &mut Host, rounds: &[u8]) -> (Snapshot, u32) {
    let cell = spawn(host, "volume", &[b"rounds", rounds]);
    let g = grant(host, b"small", cell, true).expect("granted");
    run_until(host, |h| h.output(cell) == Some(b"going\n"));
    hold_in_fsync(host, cell);
    let snapshot = host.suspend(cell).expect("suspended");
    disk::hold_answers(false);
    assert!(in_fsync(&snapshot));
    (snapshot, g)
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

    let (snapshot, _) = stopped_in_fsync(&mut host, b"200");
    let mut says = String::from("going\n");
    let mut cell = resumed(&mut host, snapshot, Resume::Lazy);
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
    let (snapshot, g) = stopped_in_fsync(&mut host, b"1000000");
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

/// `snapshot` as a file holds it; its cell is gone and its volume detached.
fn saved(host: &mut Host, snapshot: Snapshot, before: u64) -> Snapshot {
    let file = cpu::reloaded(&snapshot);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    detached(host, before);
    file
}

/// Volume `name` for the cells that recorded one as [`grant`] labels it.
fn bind(name: &[u8], write: bool) -> VolumeBind {
    VolumeBind {
        label: b"volume".to_vec(),
        name: name.to_vec(),
        write,
    }
}

/// What a load refused gives back, and why.
type Refusal = (Snapshot, VolumeError);

/// Resumes `file` with `volumes`, attached first: the cell and which of them
/// are newer than it, or why one is refused.
fn load(
    host: &mut Host,
    file: Snapshot,
    volumes: &[VolumeBind],
) -> Result<(u32, Vec<Vec<u8>>), Refusal> {
    for v in volumes {
        let known = host.attach_volume(&v.name) == Err(VolumeError::Attached(true));
        assert!(known || wait(host) == Ok(()));
    }
    let mut binds = Binds {
        volumes,
        ..Binds::default()
    };
    match host.resume_bound(file, Resume::Lazy, true, false, &mut binds) {
        Ok(cell) => {
            assert_eq!(binds.volume_refused, None);
            Ok((cell, binds.newer))
        }
        Err(file) => {
            let (label, why) = binds.volume_refused.expect("a volume refused");
            assert_eq!(label, volumes[0].label);
            Err((file, why))
        }
    }
}

/// [`load`] with one volume, which is not refused.
fn loaded(host: &mut Host, file: Snapshot, volume: VolumeBind) -> (u32, Vec<Vec<u8>>) {
    let loaded = load(host, file, &[volume]);
    loaded.map_err(|e| e.1).expect("loaded")
}

/// Changes the volume's record in `file`.
fn forge(file: &mut Snapshot, change: impl FnOnce(&mut Handle)) {
    let mut handles = file.handles();
    change(&mut handles.handles[0]);
    assert!(file.set_handles(&handles));
}

/// Spec `snapshots`, "Loaded in another VM": a cell loaded from bytes with
/// its volume, detached and attached meanwhile, reads on from the same offset
/// and works in the same directory, or goes on after the `fsync` it was in;
/// it is told if the volume changed since; and it writes only if both the
/// record and the host say so, whatever its descriptors were open for.
fn volume_bound_at_load() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (cell, _) = across(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    let file = saved(&mut host, snapshot, before);
    let again = cpu::reloaded(&file);
    let (cell, newer) = loaded(&mut host, file, bind(b"small", true));
    assert!(newer.is_empty());
    assert_eq!(goes_on(&mut host, cell), "loaded\n");
    detached(&mut host, before);
    let other = spawn(&mut host, "volume", &[b"keep"]);
    grant(&mut host, b"small", other, true).expect("granted");
    run_until(&mut host, |h| h.finished(other).is_some());
    let (cell, newer) = loaded(&mut host, again, bind(b"small", true));
    assert_eq!(newer, [b"small"]);
    assert_eq!(goes_on(&mut host, cell), "loaded\n");
    detached(&mut host, before);

    let (snapshot, _) = stopped_in_fsync(&mut host, b"200");
    let file = saved(&mut host, snapshot, before);
    let (cell, _) = loaded(&mut host, file, bind(b"small", true));
    run_until(&mut host, |h| h.finished(cell).is_some());
    let (ending, says) = ended(&host, cell);
    assert_eq!(ending, Ending::Exit(0), "{says}");
    assert!(says.ends_with("rounds ok\n"), "{says}");
    detached(&mut host, before);

    let (cell, _) = sharer(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    let file = saved(&mut host, snapshot, before);
    let mut read_only = cpu::reloaded(&file);
    // What the files say of the mount and the descriptors stays: to write.
    forge(&mut read_only, |h| h.rights = Rights::READ);
    let (writer, _) = sharer(&mut host);
    assert_eq!(goes_on(&mut host, writer), "ready\nwrote\n");
    for (file, write, says) in [
        (cpu::reloaded(&file), false, "only reads\n"),
        (read_only, true, "only reads\n"),
        (file, true, "wrote\n"),
    ] {
        let (cell, _) = loaded(&mut host, file, bind(b"small", write));
        assert_eq!(goes_on(&mut host, cell), says);
    }
    detached(&mut host, before);
}

/// Spec `snapshots`, "An older volume": a load is refused, and leaves nothing
/// of the cell and no volume attached, if the volume is older than the
/// record, is another, is not attached, was never recorded, or would carry
/// what the cell writes out of its reach. The file is still good.
fn volume_refused_at_load() {
    have(b"small", SMALL);
    have(b"other", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let (cell, _) = across(&mut host);
    let snapshot = host.suspend(cell).expect("suspended");
    let mut file = saved(&mut host, snapshot, before);
    let HandleKind::Volume { commit, .. } = file.handles().handles[0].kind else {
        panic!("a volume");
    };

    let mut newer = cpu::reloaded(&file);
    forge(&mut newer, |h| {
        if let HandleKind::Volume { commit, .. } = &mut h.kind {
            *commit += 1;
        }
    });
    let older = VolumeError::Older {
        recorded: commit + 1,
        last: commit,
    };
    let refused = load(&mut host, newer, &[bind(b"small", true)]);
    assert_eq!(refused.expect_err("older").1, older);
    detached(&mut host, before);

    // Two mounts recorded under one label: the cell may hold only one.
    let cell = spawn(&mut host, "idle", &[]);
    grant(&mut host, b"small", cell, true).expect("granted");
    let second = host.grant_volume(b"other", cell, b"/w", true, b"second");
    second.expect("started");
    granted(&mut host).expect("granted");
    let snapshot = host.suspend(cell).expect("suspended");
    let mut twice = saved(&mut host, snapshot, before);
    let mut handles = twice.handles();
    let [first, second] = &mut handles.handles[..] else {
        panic!("two volumes");
    };
    (second.kind, second.label) = (first.kind, first.label.clone());
    assert!(twice.set_handles(&handles));
    let refused = load(&mut host, cpu::reloaded(&twice), &[bind(b"small", true)]);
    let why = VolumeError::Grant(CapError::Exists);
    assert_eq!(refused.expect_err("twice").1, why);
    assert!(host.tree().is_empty(), "nothing left of the cell");
    detached(&mut host, before);

    let unknown = VolumeBind {
        label: b"unknown".to_vec(),
        ..bind(b"small", true)
    };
    for (bind, why) in [
        (bind(b"other", true), VolumeError::Other),
        (unknown, VolumeError::Unrecorded),
    ] {
        let refused = load(&mut host, file, &[bind]).expect_err("refused");
        assert_eq!(refused.1, why);
        file = refused.0;
        assert!(host.tree().is_empty(), "nothing left of the cell");
        detached(&mut host, before);
    }
    let volumes = [bind(b"small", true)];
    let mut binds = Binds {
        volumes: &volumes,
        ..Binds::default()
    };
    let Err(file) = host.resume_bound(file, Resume::Eager, true, false, &mut binds) else {
        panic!("not attached");
    };
    let why = binds.volume_refused.expect("refused").1;
    assert_eq!(why, VolumeError::Attached(false));

    let reader = spawn(&mut host, "idle", &[]);
    assert!(host.set_egress(reader, Egress::Full));
    grant(&mut host, b"small", reader, false).expect("granted");
    let refused = load(&mut host, file, &volumes).expect_err("refused");
    assert_eq!(refused.1, VolumeError::Grant(CapError::Denied));
    let (cell, _) = loaded(&mut host, refused.0, bind(b"small", false));
    assert_eq!(goes_on(&mut host, cell), "loaded\n");
    assert!(host.kill(reader));
    detached(&mut host, before);
}

/// Design D8: in a bundle a volume goes to every member that recorded its
/// label, or the load is refused whole.
fn volume_bound_in_a_bundle() {
    have(b"small", SMALL);
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 8));
    let child = spawn(&mut host, "volume", &[b"across"]);
    let spec = Spec {
        limits: Limits {
            memory: 8 << 20,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    host.adopt(child, parent, spec, Actor::Host)
        .expect("placed");
    grant(&mut host, b"small", parent, false).expect("granted");
    grant(&mut host, b"small", child, true).expect("granted");
    run_until(&mut host, |h| h.output(child) == Some(b"ready\n"));
    let mut members = host.suspend_tree(parent, Actor::Host).expect("suspended");
    let good = host.bundle(&mut members).expect("a bundle");
    forge(&mut members[1].1, |h| {
        if let HandleKind::Volume { commit, .. } = &mut h.kind {
            *commit += 1;
        }
    });
    let bad = host.bundle(&mut members).expect("a bundle");
    for (_, snapshot) in &members {
        host.drop_snapshot(snapshot);
    }
    drop(members);
    detached(&mut host, before);

    let volumes = [bind(b"small", true)];
    for (bytes, loads) in [(bad, false), (good, true)] {
        host.attach_volume(b"small").expect("started");
        wait(&mut host).expect("attached");
        let mut binds = Binds {
            volumes: &volumes,
            ..Binds::default()
        };
        let loaded = host.load_bundle(&bytes, &mut binds);
        assert_eq!(loaded.is_ok(), loads);
        let Ok(ids) = loaded else {
            let why = binds.volume_refused.expect("refused").1;
            assert!(matches!(why, VolumeError::Older { .. }), "{why:?}");
            assert!(host.tree().is_empty(), "nothing left of them");
            detached(&mut host, before);
            continue;
        };
        for &id in &ids {
            let held = host.held(id);
            assert!(matches!(held[..], [(_, Object::View(_))]), "{held:?}");
        }
        assert_eq!(goes_on(&mut host, ids[1]), "loaded\n");
        assert!(host.kill(ids[0]));
    }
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

/// Spec `fork`, "Copies read their source's volumes": a template with a file
/// open on a volume ends while copies share its files. The volume is
/// detached with the last of them, or with its grant.
fn volume_goes_with_the_last_copy_of_a_template() {
    have(b"small", SMALL);
    let before = taken();
    for revoked in [false, true] {
        let mut host = Host::new();
        let (template, g) = sharer(&mut host);
        assert!(host.freeze(template));
        let mut copies = Vec::new();
        for _ in 0..3 {
            let copy = host.spawn_from_template(template, true, false);
            copies.push(copy.expect("a copy"));
        }
        assert!(host.kill(copies[0]));
        assert!(memory::RESERVE.frames() > before.0, "still attached");
        if revoked {
            host.revoke(Actor::Host, g).expect("revoked");
            assert!(host.drop_template(template));
        } else {
            assert!(host.drop_template(template));
            for &copy in &copies[1..] {
                assert_eq!(goes_on(&mut host, copy), "only reads\n");
            }
        }
        detached(&mut host, before.0);
        for &copy in copies[1..].iter().filter(|_| revoked) {
            assert_eq!(goes_on(&mut host, copy), "lost\n");
        }
        drop(host);
        assert_eq!(taken(), before, "revoked: {revoked}");
    }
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
    WAITERS.iter().for_each(|n| have(n, SMALL));
    let empty = taken();
    let late = || crate::cell::now_ns() + 31_000_000_000;
    let mut host = Host::new();
    let cell = spawn(&mut host, "volume", &[b"rounds", b"1000000"]);
    grant(&mut host, b"kept", cell, true).expect("granted");
    run_until(&mut host, |h| h.output(cell).is_some_and(|o| !o.is_empty()));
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
    let cells = waiters(&mut host);
    let numbers = WAITERS.map(volume_number);
    hold_in_fsync(&mut host, cell);
    let waiting = fill_the_disk(&mut host, cells);
    let last = waiting.ends_with(&numbers[2..]);
    assert!(last, "a full queue: {waiting:?} of {numbers:?}");
    // A cell without a volume runs to its end though the disk is silent.
    let other = spawn(&mut host, "chatter", &[b"c"]);
    run_until(&mut host, |h| h.finished(other).is_some());
    assert_eq!(ended(&host, other), (Ending::Exit(0), "c\nc\nc\n".into()));
    assert!(disk::busy(), "half slices as it is waited for");
    let before = memory::RESERVE.frames();
    host.attach_volume(b"small").expect("started");
    host.poll_disk(late());
    disk::hold_answers(false);
    assert_eq!(volumes_served().0, [], "none waits for a lost disk");
    assert_eq!(volume_result(), Some(Err(VolumeError::Disk)), "given up");
    assert_eq!(host.attach_volume(b"small"), Err(VolumeError::Disk));
    for _ in 0..2 {
        host.poll_disk(crate::cell::now_ns());
    }
    assert!(!disk::busy(), "whole slices again, for good");
    // Give or take what the volume in use held for its last requests.
    let moved = memory::RESERVE.frames().abs_diff(before);
    assert!(moved < 64, "{moved} frames of what it took are not back");

    run_until(&mut host, |h| h.finished(cell).is_some());
    let says = "going\neio\n".into();
    assert_eq!(ended(&host, cell), (Ending::Exit(0), says));
    for cell in cells {
        run_until(&mut host, |h| h.finished(cell).is_some());
        let says = "ready\neio\n".into();
        assert_eq!(ended(&host, cell), (Ending::Exit(0), says));
    }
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
