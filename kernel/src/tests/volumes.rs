//! Volumes attached by the host (designs D2 and D5 of `add-volumes`).

use super::*;
use crate::cell::{VolumeError, abandon_volume_request, detach_volume, volume_result};
use crate::disk;
use rhizo_fs::store::attach::TableError;
use rhizo_fs::store::format::Shape;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(volume_memory_is_set_aside_and_given_back),
    ktest_case!(volume_refused_attach_changes_nothing),
    ktest_case!(volumes_share_a_quarter_of_memory),
    ktest_case!(volume_attach_abandoned_gives_all_back),
    // Last: no test after it has a disk.
    ktest_case!(volume_attach_ends_with_the_disk),
];

const SMALL: Shape = Shape {
    blocks: 512,
    files: 1024,
    cache: 256,
};

/// Runs a sleeping cell until the request under way is over: the host's
/// run loop is what makes its steps.
fn wait(host: &mut Host) -> Result<(), VolumeError> {
    let cell = spawn(host, "sleeper", &[b"20000"]);
    let mut result = None;
    host.run(|_| {
        result = result.or_else(volume_result);
        result.is_some()
    });
    assert!(host.kill(cell), "over while the cell sleeps");
    result.expect("over while the cell sleeps")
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

/// Takes the answers of every request in flight.
fn settle_disk() {
    while disk::busy() {
        disk::poll(crate::cell::now_ns());
    }
}

/// The blocks of the store's table.
fn table() -> Vec<u8> {
    use crate::sync::Global;
    use rhizo_virtio::blk::{BLOCK, Op};
    static READ: Global<Vec<u8>> = Global::new(Vec::new());
    let read = Op::Read {
        block: 0,
        blocks: 4,
    };
    let sent = disk::submit(read, |done| {
        let mut data = alloc::vec![0; 4 * BLOCK];
        for (i, b) in data.as_chunks_mut().0.iter_mut().enumerate() {
            done.block(i, b);
        }
        READ.with(|r| *r = data);
    });
    sent.expect("a read");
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

/// The disk given up under an attach, as after 30 s without an answer: the
/// attach fails and gives back what it took, and every later request fails.
fn volume_attach_ends_with_the_disk() {
    have(b"small", SMALL);
    let before = balance();
    let late = || crate::cell::now_ns() + 31_000_000_000;
    let mut host = Host::new();
    // A disk quick enough to answer every read at once gets another try.
    let failed = (0..100).any(|_| {
        host.attach_volume(b"small").expect("started");
        let result = loop {
            host.poll_disk(late());
            if let Some(result) = volume_result() {
                break result;
            }
        };
        if result == Ok(()) {
            detach_volume(b"small").expect("detached");
        }
        result == Err(VolumeError::Disk)
    });
    assert!(failed, "given up");
    assert_eq!(host.attach_volume(b"small"), Err(VolumeError::Disk));
    drop(host);
    assert_eq!(balance(), before);

    let refused = || {
        assert_eq!(create(b"new", SMALL), Err(VolumeError::Disk));
        assert_eq!(attach(b"small"), Err(VolumeError::Disk));
        balance()
    };
    // The first one also forgets the store's table, not known to be whole.
    assert_eq!(refused(), refused());
}
