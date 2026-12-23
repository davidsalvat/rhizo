//! Format version 13: views (spec `snapshots`, snapshot format and
//! upgrades; design D11, D13 and D20 of `add-cell-hierarchy`). Every
//! test's name holds `views`.

use super::*;
use rhizo_cap::{Label, Rights};
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_fs::{Lock, Tables, Volume};
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::Aarch64;
use std::sync::Mutex;

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);

struct Locked(Mutex<Tables>);

impl Lock for Locked {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        f(&mut self.0.try_lock().expect("a volume is never locked twice"));
    }
}

fn lock(tree: Tables) -> Box<dyn Lock> {
    Box::new(Locked(Mutex::new(tree)))
}

/// A view record for live mount point `mount`.
fn view(rights: Rights, label: &[u8], mount: u32, key: u64) -> Handle {
    Handle {
        kind: HandleKind::View,
        rights,
        label: Label::new(label).unwrap(),
        socket: Some(mount),
        link: None,
        park: Some((0xb007, key)),
    }
}

/// The exported bytes of a one-page cell with files `fs` and `handles`.
fn exported(fs: &Fs, handles: &Handles) -> Vec<u8> {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x60_0000, 0x1000, RW).unwrap();
    let c = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        fs,
        &[],
        handles,
        0,
        &mut mem,
        &mut frames,
        |_, _| unreachable!("nothing shared"),
        false,
    );
    snap.export(&mem, crc32c)
}

/// An owner sharing `/work`, and a receiver of it (read-only at `/a/v`,
/// read-write at `/w`) holding a snapshot view of the owner's `/data`.
fn cells() -> (Fs, Fs, Volume) {
    let mut owner = Fs::new();
    owner.put_file(b"/work/a", b"A").unwrap();
    owner.put_file(b"/data/d", b"D").unwrap();
    let volume = owner.share(b"/work", lock).unwrap();
    let other = Fs::new().share(b"/", lock);
    assert!(other.is_err(), "not the root");
    let mut receiver = Fs::new();
    receiver.mkdir(None, b"/a").unwrap();
    receiver
        .mount_snapshot(b"/s", &owner.snapshot(b"/data").unwrap())
        .unwrap();
    receiver.mount_live(b"/w", &volume, true).unwrap();
    receiver.mount_live(b"/a/v", &volume, false).unwrap();
    (owner, receiver, volume)
}

/// Spec `snapshots`, "Snapshot format" (version 13): snapshot views are
/// files marked read-only, live mounts their mount points (holding the
/// volume's files for its owner) with a view record each, naming its
/// mount point; all through export and `from_bytes`, with one encoding.
#[test]
fn views_round_trip() {
    let (owner, receiver, volume) = cells();
    let (w, v) = (
        receiver.live_mount(&volume).unwrap(),
        // The second mount of the same volume: the other place.
        1 - receiver.live_mount(&volume).unwrap(),
    );
    let h = Handles {
        sessions: Vec::new(),
        handles: vec![
            view(Rights::READ | Rights::WRITE, b"work", w as u32, 1),
            view(Rights::READ, b"", v as u32, 2),
        ],
        messages: Vec::new(),
    };
    let bytes = exported(&receiver, &h);
    assert_eq!(bytes, exported(&receiver, &h), "one encoding");
    let snap = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(snap.handles(), h);
    let mut files = snap.files();
    let detached = files.detached();
    assert_eq!(detached.len(), 2);
    assert!(detached.contains(&(b"/w".to_vec(), true, false)));
    assert!(detached.contains(&(b"/a/v".to_vec(), false, false)));
    assert_eq!(
        files.stat(None, b"/s/d").map(|s| s.size),
        Ok(1),
        "the snapshot view's files"
    );
    let flags = rhizo_fs::OpenFlags {
        write: true,
        create: true,
        ..rhizo_fs::OpenFlags::default()
    };
    assert_eq!(
        files.open(None, b"/s/new", flags, 2).err(),
        Some(rhizo_fs::Error::ReadOnly)
    );
    // The owner's snapshot holds the volume's files.
    let snap = Snapshot::from_bytes(
        exported(&owner, &Handles::default()),
        Machine::Aarch64,
        crc32c,
    )
    .unwrap();
    let files = snap.files();
    assert_eq!(files.detached(), vec![(b"/work".to_vec(), true, true)]);
    assert_eq!(files.stat(None, b"/work/a").map(|s| s.size), Ok(1));
}

/// Design D13: a forged view record is refused by name: a mount point the
/// files do not hold, one named twice, a link, no key, a right of another
/// kind.
#[test]
fn forged_views_are_refused() {
    let (_, receiver, _) = cells();
    let good = view(Rights::READ, b"v", 0, 1);
    let cases = [
        view(Rights::READ, b"v", 2, 1),
        Handle {
            link: Some(0),
            ..good.clone()
        },
        Handle {
            park: None,
            ..good.clone()
        },
        Handle {
            rights: Rights::SEND,
            ..good.clone()
        },
    ];
    for (i, bad) in cases.into_iter().enumerate() {
        let h = Handles {
            sessions: Vec::new(),
            handles: vec![bad],
            messages: Vec::new(),
        };
        assert_eq!(
            Snapshot::from_bytes(exported(&receiver, &h), Machine::Aarch64, crc32c),
            Err(FormatError::BadHandles),
            "{i}"
        );
    }
    let twice = Handles {
        sessions: Vec::new(),
        handles: vec![good.clone(), good.clone()],
        messages: Vec::new(),
    };
    assert_eq!(
        Snapshot::from_bytes(exported(&receiver, &twice), Machine::Aarch64, crc32c),
        Err(FormatError::BadHandles)
    );
    // Views a cell's files do not hold: refused with them.
    let none = Handles {
        sessions: Vec::new(),
        handles: vec![good],
        messages: Vec::new(),
    };
    assert_eq!(
        Snapshot::from_bytes(exported(&Fs::new(), &none), Machine::Aarch64, crc32c),
        Err(FormatError::BadHandles)
    );
}

/// Spec `snapshots`, "Snapshot upgrades" (design D20): a file a version-12
/// kernel saved (a cell holding every kind of handle of version 12),
/// recorded in `tests/data`, upgrades to bytes that differ only in the
/// version and the `cpu` part version 18 adds: it holds no view. Read directly it is refused, being older
/// than the previous version (version 14 made the kernel read 13 and 14
/// only, D20).
#[test]
fn version_12_file_upgrades_without_views() {
    let v12 = include_bytes!("../tests/data/version-12.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v12[8..12].try_into().unwrap()), 12);
    let upgraded = upgrade(v12.clone(), crc32c).unwrap();
    super::cpu_tests::only_tail_added(&v12, &upgraded);
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(upgrade_file(v12.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(
        Snapshot::from_bytes(v12.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(12))
    );
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    let h = via.handles();
    assert_eq!(h.handles.len(), 4);
    assert!(h.handles.iter().all(|x| x.kind != HandleKind::View));
    assert_eq!(h.messages.len(), 2);
    assert_eq!(via.tree().spec.label.as_bytes(), b"viewer.v12");
    let files = via.files();
    assert!(files.detached().is_empty());
    let size = files.stat(None, b"/data/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    // A version-11 file goes through both steps.
    let v11 = include_bytes!("../tests/data/version-11.rhz").to_vec();
    let up = upgrade(v11, crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    // A damaged version-12 file is refused before conversion.
    let mut bad = v12;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Design D11, `rhizo save --with-views`: files set in place of those
/// captured (a viewer's live mounts as snapshot views) move the sections
/// after them, which read as they did.
#[test]
fn views_exported_as_snapshot_views() {
    let (_, receiver, volume) = cells();
    let h = Handles {
        sessions: Vec::new(),
        handles: vec![view(Rights::READ, b"v", 0, 1)],
        messages: Vec::new(),
    };
    let mut snap = Snapshot::from_bytes(exported(&receiver, &h), Machine::Aarch64, crc32c).unwrap();
    let tree = snap.tree();
    let mut files = snap.files();
    let points = files.detached();
    files.forget_detached();
    for (path, ..) in &points {
        files
            .mount_snapshot(path, &volume.snapshot().unwrap())
            .unwrap();
    }
    snap.set_files(&files);
    snap.set_handles(&Handles::default());
    let out = Snapshot::from_bytes(
        snap.export(&FakePhysicalMemory::new(), crc32c),
        Machine::Aarch64,
        crc32c,
    )
    .unwrap();
    assert_eq!(out.tree(), tree);
    assert!(!out.has_handles());
    let back = out.files();
    assert!(back.detached().is_empty());
    for path in [&b"/w/a"[..], b"/a/v/a"] {
        assert_eq!(back.stat(None, path).map(|s| s.size), Ok(1));
    }
    assert_eq!(back.stat(None, b"/s/d").map(|s| s.size), Ok(1));
}

/// A volume on a disk that holds nothing but it.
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
    let (table, ops) = first.create(b"v", [1; 16], shape, 1 << 16, sum).unwrap();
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

#[test]
fn views_of_a_disk_and_calls_on_one_are_not_captured() {
    let mut cell = Cell::new(3, 0, 0, 0, 0);
    let (_, plain, _) = cells();
    assert!(can_capture(&cell, &plain), "a view of files in memory");
    let volume = on_disk();
    let mut fs = Fs::new();
    fs.mount_live(b"/v", &volume, true).unwrap();
    assert!(!can_capture(&cell, &fs));
    fs.unmount(b"/v").unwrap();
    assert!(can_capture(&cell, &fs));
    // Of any thread, not only of the one that ran last.
    let other = cell.threads.spawn(Registers::default(), 0).unwrap();
    let commit = Wait::Commit {
        result: 0,
        mount: 0,
        number: 1,
    };
    for (done, wait) in [(1, Wait::Ready), (0, Wait::Volume), (0, commit)] {
        let t = cell.threads.get_mut(other).unwrap();
        (t.done, t.wait) = (done, wait);
        assert!(!can_capture(&cell, &fs), "{done} {wait:?}");
    }
}
