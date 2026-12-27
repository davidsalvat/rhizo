//! `bench-cell`: what the kernel does for volumes on nobody's account (task
//! 3.4b of `add-volumes`): the boot CPU's poll beside a commit, and a revoke
//! that ends the mounts of suspended copies; and what a commit waits beside a
//! busy cell (task 3.4c).

use super::*;
use crate::cell::volumes::VolumeBind;
use rhizo_fs::OpenFlags;
use rhizo_fs::store::attach::TableError;
use rhizo_fs::store::format::Shape;

/// As many as a store has, less the one of [`speed`].
const VOLUMES: usize = 31;
const COPIES: usize = 500;
/// Twice as many, for the suspend.
const CROWD: usize = 2 * COPIES;

/// Runs a sleeping cell until `stop`: the host's run loop polls the disk.
pub(super) fn run_until(host: &mut Host, stop: impl FnMut(&mut Host) -> bool) {
    let sleeper = host
        .spawn(test_image("sleeper"), &[b"sleeper", b"20000"], false, false)
        .expect("spawn");
    host.run(stop);
    assert!(host.kill(sleeper), "over while the cell sleeps");
}

pub(super) fn over(host: &mut Host) -> Result<Option<u32>, VolumeError> {
    let mut result = None;
    run_until(host, |_| {
        result = result.or_else(volume_result);
        result.is_some()
    });
    result.expect("over")
}

/// Grants cell `id` volume `name` at `/v`.
pub(super) fn grant(host: &mut Host, name: &[u8], id: u32, write: bool) -> u32 {
    host.grant_volume(name, id, b"/v", write, b"volume")
        .expect("asked");
    over(host).expect("granted").expect("a grant")
}

/// Spawns a `volume` cell in the mode `argv` says.
pub(super) fn volume_cell(host: &mut Host, argv: &[&[u8]]) -> u32 {
    host.spawn(test_image("volume"), argv, true, false)
        .expect("spawn")
}

/// `volume.remove_open`, on attached volume `name`.
fn remove_open(name: &[u8]) -> u64 {
    let mut fs = rhizo_fs::Fs::new();
    let volume = crate::cell::volumes::attached_volume(name);
    fs.mount_live(b"/v", &volume, true).expect("mounted");
    for _ in 0..1000 {
        fs.open(None, b"/v", OpenFlags::default(), 0).expect("open");
    }
    let mut remove = 0;
    for _ in 0..16 {
        fs.mkdir(None, b"/v/removed").expect("made");
        let t0 = bench_clock();
        fs.unlink(None, b"/v/removed", true).expect("removed");
        remove += bench_clock() - t0;
    }
    bench_ns(remove).unwrap_or(0) / 16
}

/// `volume.poll`: one poll of the disk while one of [`VOLUMES`] attached
/// volumes commits and the others are idle, the mean of 1,000; and
/// `volume.revoke_copies`: the host revoking the grant of a cell that has
/// [`COPIES`] suspended copies, each with two files open on the volume; and
/// `volume.suspend_copies`: suspending the last of [`CROWD`] such copies; and
/// `volume.remove_open`: removing a name from a volume on which 1,000 files
/// are open, the mean of 16.
/// `None` without a disk.
pub(super) fn volumes() -> Option<[u64; 4]> {
    const POLLS: u64 = 1000;
    crate::disk::blocks()?;
    let before = crate::memory::RESERVE.frames();
    let mut host = Host::new();
    let names: Vec<_> = (0..VOLUMES)
        .map(|i| alloc::format!("bench{i}").into_bytes())
        .collect();
    let shape = Shape {
        blocks: 256,
        files: 64,
        cache: 256,
    };
    for name in &names {
        let asked = host.create_volume(name, shape, None);
        let made = asked.and_then(|()| over(&mut host));
        // An earlier pass made it.
        assert!(matches!(
            made,
            Ok(None) | Err(VolumeError::Table(TableError::Exists))
        ));
    }
    // The copies first, while no other volume is attached or on its way out.
    let source = volume_cell(&mut host, &[b"volume", b"across"]);
    let held = grant(&mut host, &names[0], source, true);
    run_until(&mut host, |h| h.output(source) == Some(b"ready\n"));
    run_until(&mut host, |_| !volumes_change());
    let mut suspend = 0;
    let mut copies: Vec<Snapshot> = (0..CROWD)
        .map(|_| {
            let copy = host.fork(source, 1).expect("forked")[0];
            let t0 = bench_clock();
            let copy = host.suspend(copy).expect("suspended");
            suspend = bench_ns(bench_clock() - t0).unwrap_or(0);
            copy
        })
        .collect();
    for copy in copies.drain(COPIES..) {
        host.drop_snapshot(&copy);
    }
    let t0 = bench_clock();
    host.revoke(rhizo_cap::Actor::Host, held).expect("revoked");
    let revoke = bench_ns(bench_clock() - t0).unwrap_or(0);
    for copy in &copies {
        host.drop_snapshot(copy);
    }
    drop(copies);
    assert!(host.kill(source));
    let idle: Vec<u32> = names[1..]
        .iter()
        .map(|name| {
            let id = host
                .spawn(test_image("idle"), &[b"idle"], false, false)
                .expect("spawn");
            grant(&mut host, name, id, false);
            id
        })
        .collect();
    let remove = remove_open(&names[1]);
    run_until(&mut host, |_| !volumes_change());
    let busy = volume_cell(&mut host, &[b"volume", b"rounds", b"1000000"]);
    grant(&mut host, &names[0], busy, true);
    run_until(&mut host, |h| h.output(busy) == Some(b"going\n"));
    crate::disk::hold_answers(true);
    run_until(&mut host, |h| h.waits_on_disk(busy));
    let t0 = bench_clock();
    for _ in 0..POLLS {
        host.poll_disk(now_ns());
    }
    let poll = bench_ns(bench_clock() - t0).unwrap_or(0) / POLLS;
    assert!(volume_commits(&names[0]), "it waits for the disk");
    crate::disk::hold_answers(false);
    for id in idle.into_iter().chain([busy]) {
        assert!(host.kill(id));
    }
    run_until(&mut host, |_| crate::memory::RESERVE.frames() == before);
    drop(host);
    no_handles_left();
    Some([poll, revoke, suspend, remove])
}

/// `volume.fsync_busy`: a 4 KiB write, its `fsync`, a read and a sleep of up
/// to 0.2 ms beside a cell that never stops, on one CPU: the mean of 40, once
/// [`volumes`] made the volume. It depends on when the disk answers: for
/// timed runs only. `None` without a disk.
pub(super) fn fsync_busy() -> Option<u64> {
    crate::disk::blocks()?;
    let before = crate::memory::RESERVE.frames();
    let mut host = Host::new();
    let cell = volume_cell(&mut host, &[b"volume", b"rounds", b"41"]);
    grant(&mut host, b"bench0", cell, true);
    run_until(&mut host, |h| h.output(cell) == Some(b"going\n"));
    let beside = host
        .spawn(test_image("spin"), &[b"spin"], false, false)
        .expect("spawn");
    let t0 = bench_clock();
    host.run(|h| h.finished(cell).is_some());
    let round = bench_ns(bench_clock() - t0).unwrap_or(0) / 40;
    assert!(host.kill(beside));
    run_until(&mut host, |_| crate::memory::RESERVE.frames() == before);
    drop(host);
    no_handles_left();
    Some(round)
}

/// `volume.hit`: a 4 KiB `pread` of a block the volume keeps in memory, the
/// mean of 1,000. `None` without a disk.
pub(super) fn hit() -> Option<u64> {
    crate::disk::blocks()?;
    let before = crate::memory::RESERVE.frames();
    let mut host = Host::new();
    let cell = volume_cell(&mut host, &[b"volume", b"hits"]);
    grant(&mut host, b"bench0", cell, true);
    run_until(&mut host, |h| h.output(cell) == Some(b"ready\n"));
    while !host.asleep(cell) {
        host.step();
    }
    let t0 = bench_clock();
    assert!(host.wake(cell));
    host.run(|h| h.finished(cell).is_some());
    let hit = bench_ns(bench_clock() - t0).unwrap_or(0) / 1000;
    let done = host.finished(cell).expect("ended");
    assert_eq!(done.ending, Ending::Exit(0), "{:?}", done.output);
    run_until(&mut host, |_| crate::memory::RESERVE.frames() == before);
    drop(host);
    no_handles_left();
    Some(hit)
}

/// What [`speed`] measures.
pub(super) struct Speed {
    /// The cell's own figures, as it printed them.
    pub cell: alloc::string::String,
    /// A cell loaded from bytes, with the volume bound that is attached.
    pub load: u64,
    pub attach: u64,
    /// The volume grown to 10 GiB while attached, and how long of that its
    /// cells would wait for its lock.
    pub grow: u64,
    pub grow_hold: u64,
    /// The same wait as it grows on from there: what the lock is held for
    /// goes with the size it had.
    pub grow_hold_large: u64,
}

/// `volume.write`, `volume.read`, `volume.fsync`, `volume.load`,
/// `volume.attach` and `volume.grow`, on a volume of 1 GiB that has 64 MiB in
/// one file and 8,192 empty ones. For timed runs only. `None` without a disk.
pub(super) fn speed() -> Option<Speed> {
    crate::disk::blocks()?;
    let before = crate::memory::RESERVE.frames();
    let mut host = Host::new();
    let shape = Shape {
        blocks: 1 << 18,
        files: 8194, // the root and the large file too
        cache: 2048,
    };
    let most = 12 * shape.blocks;
    host.create_volume(b"speed", shape, Some(most))
        .expect("asked");
    over(&mut host).expect("made");
    let cell = volume_cell(&mut host, &[b"volume", b"speed"]);
    grant(&mut host, b"speed", cell, true);
    run_until(&mut host, |h| {
        assert!(h.finished(cell).is_none(), "{:?}", h.finished(cell));
        h.output(cell).is_some_and(|o| o.ends_with(b"\n"))
    });
    let said = host.output(cell).expect("its figures").to_vec();
    let suspended = host.suspend(cell).expect("suspended");
    let crc = crate::arch::mem::crc32c;
    let bytes = suspended.export(&crate::memory::DirectMap, crc);
    let volumes = [VolumeBind {
        label: b"volume".to_vec(),
        name: b"speed".to_vec(),
        write: true,
    }];
    let mut binds = Binds {
        volumes: &volumes,
        ..Binds::default()
    };
    let t0 = bench_clock();
    let machine = crate::arch::user::MACHINE;
    let file = Snapshot::from_bytes(bytes, machine, crc).expect("valid");
    let loaded = host.resume_bound(file, Resume::Lazy, true, false, &mut binds);
    let load = bench_ns(bench_clock() - t0).unwrap_or(0);
    let loaded = loaded.map_err(|_| binds.volume_refused).expect("loaded");
    assert!(host.kill(loaded));
    host.drop_snapshot(&suspended);
    drop(suspended);
    run_until(&mut host, |_| crate::memory::RESERVE.frames() == before);
    let t0 = bench_clock();
    host.attach_volume(b"speed").expect("asked");
    over(&mut host).expect("attached");
    let attach = bench_ns(bench_clock() - t0).unwrap_or(0);
    let mut grown = |blocks| {
        let t0 = bench_clock();
        host.grow_volume(b"speed", Some(blocks), None)
            .expect("asked");
        over(&mut host).expect("grown");
        let took = bench_clock() - t0;
        let held = crate::cell::volumes::GREW_IN.load(Ordering::Relaxed);
        [took, held].map(|t| bench_ns(t).unwrap_or(0))
    };
    let [grow, grow_hold] = grown(10 * shape.blocks);
    let [_, grow_hold_large] = grown(most);
    detach_volume(b"speed").expect("no cell holds it");
    run_until(&mut host, |_| crate::memory::RESERVE.frames() == before);
    drop(host);
    no_handles_left();
    Some(Speed {
        cell: alloc::string::String::from_utf8(said).expect("text"),
        load,
        attach,
        grow,
        grow_hold,
        grow_hold_large,
    })
}
