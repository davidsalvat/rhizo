//! Format version 20: volumes on disk (spec `snapshots`, volumes in
//! snapshots; design D8 of `add-volumes`) and calls in progress. Every
//! test's name holds `volume`.

use super::view_tests::{exported_as, lock, view};
use super::*;
use rhizo_cap::Rights;
use rhizo_fs::{OpenFlags, Volume};

/// A volume of identity 1 on a disk that holds nothing but it.
fn on_disk() -> Volume {
    use rhizo_fs::store::Op;
    use rhizo_fs::store::attach::Attach;
    use rhizo_fs::store::format::{CACHE_MIN, Shape, Table};
    let sum = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(1, |s: u32, &b| s.rotate_left(5) ^ u32::from(b))
    };
    let shape = Shape {
        blocks: 8,
        files: 8,
        cache: CACHE_MIN,
    };
    let first = Table::first([7; 16]);
    let (table, ops) = first
        .create(b"v", [1; 16], (shape, shape), 1 << 16, sum)
        .unwrap();
    let mut disk = std::collections::BTreeMap::new();
    for op in ops {
        if let Op::Write { at, data } = op {
            disk.extend((at..).zip(data.iter().map(|b| **b)));
        }
    }
    let mut a = Attach::new(table.volumes[0].clone(), None, sum);
    while let Some((at, _)) = a.next() {
        a.done(|i, b| *b = disk.get(&(at + i as u64)).copied().unwrap_or([0; _]))
            .unwrap();
    }
    a.finish(lock).unwrap()
}

const KIND: HandleKind = HandleKind::Volume {
    id: [1; 16],
    commit: 9,
};

/// Files with the volume at `/v`, a file of it and one in memory open, and
/// the record of its grant.
fn holder(volume: &Volume) -> (Fs, Handles, [u32; 2]) {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/a").unwrap();
    fs.mount_live(b"/a/v", volume, true).unwrap();
    let flags = OpenFlags {
        read: true,
        write: true,
        create: true,
        ..OpenFlags::default()
    };
    let fds = [b"/a/v/f".as_slice(), b"/f"].map(|path| fs.open(None, path, flags, 2).unwrap());
    fs.set_offset(fds[0], 77).unwrap();
    let handles = Handles {
        handles: vec![Handle {
            kind: KIND,
            ..view(Rights::READ | Rights::WRITE, b"data", 0, 5)
        }],
        ..Handles::default()
    };
    (fs, handles, fds)
}

fn read(bytes: &[u8]) -> Result<Snapshot, FormatError> {
    Snapshot::from_bytes(bytes.to_vec(), Machine::Aarch64, crc32c)
}

/// `bytes` with those at `at` replaced, and their checksum again.
fn forged(bytes: &[u8], at: usize, with: &[u8]) -> Vec<u8> {
    let mut b = bytes[..bytes.len() - CHECKSUM].to_vec();
    b[at..at + with.len()].copy_from_slice(with);
    b.extend_from_slice(&crc32c(&b).to_le_bytes());
    b
}

/// Spec `snapshots`, "Volumes in snapshots": a volume's record (label,
/// rights, mount point, identity and commit) and what is open on it, and
/// none of its contents.
#[test]
fn volume_round_trips() {
    let volume = on_disk();
    assert_eq!(volume.stored().unwrap().0, [1; 16]);
    let (fs, h, [file, own]) = holder(&volume);
    let bytes = exported_as(|_| {}, &fs, &h);
    let snap = read(&bytes).unwrap();
    assert_eq!(snap.handles(), h);
    assert!(Snapshot::decode_room(&bytes) >= snap.files_bytes().len() as u64);
    let mut files = snap.files();
    assert_eq!(files.detached(), [(b"/a/v".to_vec(), true, false)]);
    assert_eq!(files.kind(file), Err(rhizo_fs::Error::Io));
    assert_eq!(files.kind(own), Ok(rhizo_fs::Kind::File));
    files.attach(0, &volume, true).unwrap();
    assert_eq!(files.kind(file), Ok(rhizo_fs::Kind::File));
    assert_eq!(files.write_position(file, None), Ok(77));
}

/// The files of a snapshot say whether their cell owned a volume, which none
/// does of one on disk: revoked, the owner would keep it. Nor do they give
/// the right to write: who attaches the volume does.
#[test]
fn files_give_no_right_on_a_volume() {
    let volume = on_disk();
    let (mut fs, h, [file, _]) = holder(&volume);
    let bytes = exported_as(|_| {}, &fs, &h);
    let mut files = read(&bytes).unwrap().files();
    files.attach(0, &volume, false).unwrap();
    assert_eq!(files.truncate(file, 0), Err(rhizo_fs::Error::ReadOnly));

    // With nothing open there: an owner's file open on it does not decode.
    fs.close(file).unwrap();
    let bytes = exported_as(|_| {}, &fs, &h);
    let mut encoded = Vec::new();
    fs.encode(&mut encoded);
    let start = bytes.windows(encoded.len()).position(|w| w == encoded);
    let start = start.expect("the files as encoded");
    let zeros = (start..start + encoded.len()).filter(|&at| bytes[at] == 0);
    let mut owners = zeros
        .filter_map(|at| Some(read(&forged(&bytes, at, &[1])).ok()?.files()))
        .filter(|files| matches!(files.detached()[..], [(_, _, true)]));
    let mut owner = owners.next().expect("the owner's flag");
    let refused = owner.attach(0, &volume, true);
    assert_eq!(refused, Err(rhizo_fs::Error::Invalid));
}

/// Of every thread, what its call had moved, whatever it waits for; one
/// waiting for a volume's disk is back at its call, and one waiting for a
/// commit names the mount point and the result it will give.
#[test]
fn calls_on_a_volume_round_trip() {
    let (fs, h, _) = holder(&on_disk());
    let commit = |mount, number| Wait::Commit {
        result: -5,
        mount,
        number,
    };
    let point = fs.mount_point_of(0).unwrap();
    let io = Wait::Io { until: Some(700) };
    let again = Wait::Io { until: None };
    let waits = [
        (0, Wait::Volume, again),
        (4096, Wait::Volume, again),
        (0, Wait::Again, again),
        (70, Wait::Cut, again),
        (0x7fff_f000, Wait::Ready, Wait::Ready),
        (3, io, io),
        // The progress of a call cut between two pieces stays in memory.
        (Thread::CUT | 3, Wait::Ready, Wait::Ready),
        (0, commit(0, 12), commit(point, u64::MAX)),
        (8, commit(0, 12), commit(point, u64::MAX)),
    ];
    let mut tids = Vec::new();
    let bytes = exported_as(
        |cell| {
            for (done, wait, _) in waits {
                let tid = cell.threads.spawn(Registers::default(), 0).unwrap();
                let t = cell.threads.get_mut(tid).unwrap();
                (t.done, t.wait) = (done, wait);
                tids.push(tid);
            }
        },
        &fs,
        &h,
    );
    let mut threads = read(&bytes).unwrap().threads(0);
    for (tid, (done, _, wait)) in tids.into_iter().zip(waits) {
        let t = threads.get_mut(tid).unwrap();
        let count = if done & Thread::CUT != 0 { 0 } else { done };
        assert_eq!((t.done, t.wait), (count, wait), "thread {tid}");
    }
}

/// A call cut at its descriptor's own offset, for whose end the other
/// threads wait: they do after a load too, and an only thread goes on itself.
#[test]
fn a_call_cut_at_its_own_offset_is_first_after_a_load() {
    let (fs, h, _) = holder(&on_disk());
    for others in [0, 2] {
        let mut me = 0;
        let bytes = exported_as(
            |cell| {
                for _ in 0..others {
                    me = cell.threads.spawn(Registers::default(), 0).unwrap();
                }
                me = cell.threads.current().tid.max(me);
                assert!(cell.threads.make_current(me));
                cell.threads.current_mut().done = 70;
                cell.threads.cut(true);
            },
            &fs,
            &h,
        );
        let mut threads = read(&bytes).unwrap().threads(0);
        assert_eq!(threads.open, if others == 0 { 0 } else { me });
        assert!(threads.next(0));
        let t = threads.current();
        assert_eq!((t.tid, t.done, t.wait), (me, 70, Wait::Ready));
    }
}

/// A call a sibling ended, by closing its descriptor, is over in the
/// snapshot: it gives its count, or `EBADF`.
#[test]
fn calls_ended_by_a_close_are_over() {
    let (fs, h, _) = holder(&on_disk());
    let cases = [(0, -9i64), (8, 8)];
    let mut tids = Vec::new();
    let bytes = exported_as(
        |cell| {
            for (done, _) in cases {
                let regs = Registers {
                    pc: 0x1000,
                    ..Registers::default()
                };
                let tid = cell.threads.spawn(regs, 0).unwrap();
                let t = cell.threads.get_mut(tid).unwrap();
                (t.done, t.wait) = (done, Wait::Closed);
                tids.push(tid);
            }
        },
        &fs,
        &h,
    );
    let mut threads = read(&bytes).unwrap().threads(0);
    for (tid, (_, result)) in tids.into_iter().zip(cases) {
        let t = threads.get_mut(tid).unwrap();
        assert_eq!((t.done, t.wait), (0, Wait::Ready), "thread {tid}");
        assert_eq!(t.regs.gpr[0] as i64, result, "thread {tid}");
        assert_eq!(t.regs.pc, 0x1004, "thread {tid}: past its call");
    }
}

/// Damaged records with a good checksum are refused.
#[test]
fn forged_volume_records_are_refused() {
    let (fs, h, _) = holder(&on_disk());
    let bytes = exported_as(
        |cell| {
            let t = cell.threads.iter_mut().next().unwrap();
            t.wait = Wait::Commit {
                result: 0,
                mount: 0,
                number: 1,
            };
        },
        &fs,
        &h,
    );
    assert!(read(&bytes).is_ok());
    let thread = HEADER + STATE;
    let bad = Some(FormatError::BadThread { index: 0 });
    // More bytes than a call moves, a mount point that is none, a bitset.
    for (at, with) in [
        (thread + 4, 0x7fff_f001u32),
        (thread + 4, u32::MAX),
        (thread + 24, 0),
        (thread + 24, u32::MAX),
        (thread + 28, 1),
        (thread + 32, 1),
    ] {
        let b = forged(&bytes, at, &with.to_le_bytes());
        assert_eq!(read(&b).err(), bad, "{with} at {at}");
    }
    // A working directory in the volume, recorded elsewhere, or in a node
    // that is no directory of it.
    let (mut fs, _, _) = holder(&on_disk());
    fs.chdir(b"/a/v").unwrap();
    let bytes = exported_as(|_| {}, &fs, &h);
    let mut files = Vec::new();
    fs.encode(&mut files);
    let start = bytes.windows(files.len()).position(|w| w == files);
    let start = start.expect("the files as encoded");
    assert!(read(&bytes).is_ok());
    let b = forged(&bytes, start, &0u32.to_le_bytes());
    assert!(read(&b).is_err(), "the root, not the volume");
    let node = start + files.len() - 12;
    let b = forged(&bytes, node, &1u32.to_le_bytes());
    let mut point = read(&b).expect("only its volume can tell").files();
    point.attach(0, &on_disk(), true).unwrap();
    assert_eq!(point.getcwd().unwrap(), b"/a/v", "the volume's root");
    let no_label = Handles {
        handles: vec![Handle {
            label: rhizo_cap::Label::default(),
            ..h.handles[0].clone()
        }],
        ..Handles::default()
    };
    let b = exported_as(|_| {}, &fs, &no_label);
    assert_eq!(read(&b).err(), Some(FormatError::BadHandles));
    let twice = Handles {
        handles: vec![h.handles[0].clone(), view(Rights::READ, b"x", 0, 6)],
        ..Handles::default()
    };
    let b = exported_as(|_| {}, &fs, &twice);
    assert_eq!(read(&b).err(), Some(FormatError::BadHandles));
}

/// Spec `snapshots`, "Upgrade from 19" (design D8): a version-19 file (the
/// recorded version-18 one, as the last version-19 code upgraded it) reads
/// the same upgraded, with no volume and no call in progress; a damaged one
/// is refused before conversion. Read directly it is refused, being older
/// than the previous version (D20 of `add-cell-hierarchy`).
#[test]
fn version_19_file_upgrades_without_volumes() {
    let v19 = include_bytes!("../tests/data/version-19.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v19[8..12].try_into().unwrap()), 19);
    let up = upgrade(v19.clone(), crc32c).unwrap();
    let (old, new) = (
        &v19[..v19.len() - CHECKSUM],
        super::cpu_tests::without_signals(&up),
    );
    assert_eq!(u32::from_le_bytes(new[8..12].try_into().unwrap()), VERSION);
    assert_eq!((&new[..8], &new[12..]), (&old[..8], &old[12..]));
    assert_eq!(read(&v19), Err(FormatError::Version(19)));
    let via = read(&up).unwrap();
    assert_eq!(via.tree().spec.label.as_bytes(), b"agent.v17");
    assert!(via.handles().handles.iter().all(|h| !h.kind.is_view()));
    assert!(via.threads(0).iter().all(|t| t.done == 0));
    let mut bad = v19;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}
