//! Format version 16: delta files, their base page records and base digest
//! (spec `snapshots` of `add-cell-modules`, pages shared with a base
//! module; design D4 there, D20 of `add-cell-hierarchy`).

use super::*;
use proptest::prelude::*;
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::{Aarch64, X86_64};

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);
const RX: PageFlags = PageFlags::USER;

/// Where small pages start, and the 2 MiB page.
const SMALL: u64 = 0x60_0000;
const BIG: u64 = 0x4000_0000_0000;

const DIGEST: [u8; 64] = [0xb2; 64];

/// A cell with a code page, a 2 MiB page if `big`, and a small data page
/// at `SMALL + i * 4 KiB` filled with `fill` for each `(i, fill)`.
fn cell<F: EntryFormat>(
    mem: &mut FakePhysicalMemory,
    frames: &mut CountingFrames,
    big: bool,
    pages: &[(u64, u8)],
) -> Cell {
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, mem, &mut tlb, frames, 0x40_0000, 0x1000, RX).unwrap();
    if big {
        space::map_anonymous(&pt, mem, &mut tlb, frames, BIG, 2 << 20, RW).unwrap();
        rhizo_cell::memory::copy_to(&pt, mem, BIG + 0x1f_fff8, b"big page").unwrap();
    }
    for &(i, fill) in pages {
        let at = SMALL + i * 0x1000;
        space::map_anonymous(&pt, mem, &mut tlb, frames, at, 0x1000, RW).unwrap();
        rhizo_cell::memory::copy_to(&pt, mem, at, &[fill; 0x1000]).unwrap();
    }
    Cell::new(5, pt.root(), 0x40_0010, 0x7fff_0000, 0x61_0000)
}

/// The exported snapshot of `c`; the references its capture took to the
/// frames it shares are given back.
fn exported<F: EntryFormat>(
    c: &Cell,
    mem: &mut FakePhysicalMemory,
    frames: &mut CountingFrames,
) -> Vec<u8> {
    let snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        mem,
        frames,
        release,
        false,
    );
    let bytes = snap.export(mem, crc32c);
    drop(snap);
    for (phys, size) in RELEASED.with(|r| r.take()) {
        frames.free(phys, size);
    }
    bytes
}

/// The exported snapshots of a cell with `base`'s pages and of another
/// with `full`'s, neither with a 2 MiB page.
fn files(base: &[(u64, u8)], full: &[(u64, u8)]) -> (Vec<u8>, Vec<u8>) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let b = cell::<Aarch64>(&mut mem, &mut frames, false, base);
    let f = cell::<Aarch64>(&mut mem, &mut frames, false, full);
    (
        exported::<Aarch64>(&b, &mut mem, &mut frames),
        exported::<Aarch64>(&f, &mut mem, &mut frames),
    )
}

/// Decodes `delta` against the base file `base` when asked for `digest`.
fn on(delta: &[u8], base: &[u8], digest: [u8; 64]) -> Result<Snapshot, FormatError> {
    let base = Snapshot::from_bytes(base.to_vec(), Machine::Aarch64, crc32c).unwrap();
    let found = |d: &[u8; 64]| (*d == digest).then_some(&base);
    Snapshot::from_bytes_on(delta.to_vec(), Machine::Aarch64, crc32c, found, |_, _| {})
}

fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    let end = bytes.len() - CHECKSUM;
    let sum = crc32c(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum.to_le_bytes());
    bytes
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Spec `snapshots`, "Pages shared with a base module": a delta file
    /// holds only the pages its base lacks or has otherwise, and names its
    /// base by digest; decoded without its base it is refused, naming the
    /// missing base (`NoBase`), and decoded against it it is the full file.
    #[test]
    fn base_pages_round_trip(
        fills in proptest::collection::vec(any::<u8>(), 1..12),
        changed in proptest::collection::vec(any::<bool>(), 12),
        extra in any::<bool>(),
    ) {
        let base: Vec<(u64, u8)> = fills.iter().enumerate().map(|(i, &f)| (i as u64, f)).collect();
        let mut full: Vec<(u64, u8)> = base
            .iter()
            .map(|&(i, f)| (i, if changed[i as usize] { f.wrapping_add(1) } else { f }))
            .collect();
        if extra {
            full.push((64, 0x77)); // a page the base lacks
        }
        let (base_file, full_file) = files(&base, &full);
        let delta = delta(&full_file, &base_file, &DIGEST, Machine::Aarch64, crc32c).unwrap();
        let same = base.iter().filter(|&&(i, _)| !changed[i as usize]).count() as u64;
        // The code page is the base's too.
        let shared = same * 0x1000 + 0x1000;
        prop_assert_eq!(delta.len() as u64 + shared, full_file.len() as u64 + 64);
        prop_assert_eq!(
            Snapshot::from_bytes(delta.clone(), Machine::Aarch64, crc32c),
            Err(FormatError::NoBase)
        );
        prop_assert_eq!(on(&delta, &base_file, [0; 64]), Err(FormatError::NoBase));
        let full_snap = Snapshot::from_bytes(full_file, Machine::Aarch64, crc32c).unwrap();
        prop_assert_eq!(on(&delta, &base_file, DIGEST).unwrap(), full_snap);
    }
}

thread_local! {
    /// Frames the snapshots of [`shares_frames`] gave back.
    static RELEASED: std::cell::RefCell<Vec<(u64, PageSize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn release(phys: u64, size: PageSize) {
    RELEASED.with(|r| r.borrow_mut().push((phys, size)));
}

/// A base loaded as a template: its page table, sharing its frames.
struct Loaded<'a, F: EntryFormat> {
    pt: &'a PageTable<F>,
    mem: &'a FakePhysicalMemory,
    frames: &'a mut CountingFrames,
    /// Whether it maps its 2 MiB page as one page (it may have had to map
    /// it in small pages).
    large: bool,
}

impl<F: EntryFormat> Base for Loaded<'_, F> {
    fn share(&mut self, virt: u64, size: PageSize) -> Option<u64> {
        let t = self.pt.translate(self.mem, virt)?;
        let one = t.size == size && (self.large || size == PageSize::Small);
        (one && self.frames.try_share(t.phys, t.size)).then_some(t.phys)
    }

    fn read(&mut self, virt: u64, to: &mut [u8]) -> bool {
        rhizo_cell::memory::copy_from(self.pt, self.mem, virt, to).is_ok()
    }
}

/// Design D4 of `add-cell-modules`, delta files: a sub-template made of a
/// loaded base by writing one page is saved as a delta file. Decoded
/// against the loaded base, its base page records refer to the base's
/// frames, shared once more (the 2 MiB page copied instead when `large`
/// is false, as when the base had to map it in small pages); restored,
/// they map those frames, copy-on-write where writable, and read as the
/// sub-template did. Dropped, the snapshot gives each reference back.
fn shares_frames<F: EntryFormat>(large: bool) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let base = cell::<F>(&mut mem, &mut frames, true, &[(0, 1), (1, 2), (2, 3)]);
    let base_file = exported::<F>(&base, &mut mem, &mut frames);
    let bpt = PageTable::<F>::from_root(base.root);
    let fork = bpt.fork_lower_half(&mut mem, &mut frames).unwrap();
    let at = SMALL + 0x1000;
    let resolved = fork.resolve_write(&mut mem, &mut frames, &mut RecordingTlb::default(), at);
    assert_eq!(resolved, Ok(true));
    rhizo_cell::memory::copy_to(&fork, &mut mem, at, b"sub!").unwrap();
    let sub = Cell {
        root: fork.root(),
        ..base
    };
    let full_file = exported::<F>(&sub, &mut mem, &mut frames);
    space::destroy(fork, &mut mem, &mut frames);
    let delta = delta(&full_file, &base_file, &DIGEST, Machine::Aarch64, crc32c).unwrap();
    assert!(delta.len() < 3 * 0x1000, "{} bytes", delta.len());
    let mut asked = None;
    let mut snap = {
        let loaded = Loaded {
            pt: &bpt,
            mem: &mem,
            frames: &mut frames,
            large,
        };
        let found = |d: &[u8; 64]| {
            asked = Some(*d);
            Some(loaded)
        };
        Snapshot::from_bytes_on(delta, Machine::Aarch64, crc32c, found, release).unwrap()
    };
    assert_eq!(asked, Some(DIGEST), "the base it names");
    let full = Snapshot::from_bytes(full_file, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(snap.pages(), full.pages());
    for i in 0..snap.pages() {
        let (page, want) = (snap.page(i), full.page(i));
        assert_eq!(
            (page.virt, page.size, page.flags),
            (want.virt, want.size, want.flags)
        );
        let base_frame = bpt.translate(&mem, page.virt).unwrap().phys;
        match (page.virt, page.data) {
            (v, Data::Bytes(data)) if v == at => assert_eq!(data, want_bytes(&want)),
            (BIG, Data::Bytes(data)) if !large => assert_eq!(data, want_bytes(&want)),
            (_, Data::Frame(phys)) => assert_eq!(phys, base_frame, "the base's frame"),
            (v, data) => panic!("page {v:#x}: {data:?}"),
        }
    }
    let small = 3 * 0x1000; // the code page and two data pages
    let shared = small + if large { 2 << 20 } else { 0 };
    assert_eq!(snap.shared_bytes(), shared);
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&pt, &mem, BIG + 0x1f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big page");
    rhizo_cell::memory::copy_from(&pt, &mem, at, &mut buf[..4]).unwrap();
    assert_eq!(&buf[..4], b"sub!");
    rhizo_cell::memory::copy_from(&pt, &mem, SMALL, &mut buf[..1]).unwrap();
    assert_eq!(buf[0], 1);
    let data = pt.translate(&mem, SMALL).unwrap();
    assert_eq!(data.phys, bpt.translate(&mem, SMALL).unwrap().phys);
    assert!(!data.flags.is_writable(), "copy-on-write");
    drop(snap);
    let released = RELEASED.with(|r| r.take());
    assert_eq!(released.len(), if large { 4 } else { 3 });
    for (phys, size) in released {
        frames.free(phys, size);
    }
    for pt in [pt, bpt] {
        space::destroy(pt, &mut mem, &mut frames);
    }
    assert_eq!(frames.outstanding(), 0, "every frame back");
}

fn want_bytes<'a>(p: &Page<'a>) -> &'a [u8] {
    match p.data {
        Data::Bytes(data) => data,
        Data::Frame(_) => unreachable!("a file's page"),
    }
}

#[test]
fn base_pages_share_frames_aarch64() {
    shares_frames::<Aarch64>(true);
}

#[test]
fn base_pages_share_frames_x86_64() {
    shares_frames::<X86_64>(true);
}

#[test]
fn base_pages_copied_where_the_base_maps_them_otherwise() {
    shares_frames::<Aarch64>(false);
}

/// Hostile delta files, their checksums right: a base page record in a
/// file naming no base, one with an offset, a record of an unknown kind or
/// with a reserved byte set, a base mark other than 0 or 1, a base mark
/// with no digest after it, and a base page record whose page the base
/// lacks are each refused, never a panic.
#[test]
fn base_pages_forged() {
    let base = [(0, 1), (1, 2)];
    let (base_file, full_file) = files(&base, &base);
    let delta = delta(&full_file, &base_file, &DIGEST, Machine::Aarch64, crc32c).unwrap();
    let snap = on(&delta, &base_file, DIGEST).unwrap();
    let records = snap.records();
    // The tree section ends the file, before its checksum: as the full
    // file's, with the digest before its `ids` and `cpu` parts.
    let tree_len = snap.bytes.len() - snap.tree;
    let tree_at = delta.len() - CHECKSUM - tree_len - 64;
    let refused = |b: Vec<u8>, want: FormatError, what: &str| {
        assert_eq!(
            on(&sealed(b), &base_file, DIGEST).err(),
            Some(want),
            "{what}"
        );
    };
    // The delta without its base mark and digest.
    let end = delta.len() - CHECKSUM;
    let tail = tree::IDS + tree::CPU;
    let mut b = delta[..end - tail - 64].to_vec();
    b.extend_from_slice(&delta[end - tail..end]);
    b[tree_at + 8 + 63] = 0;
    b[tree_at..tree_at + 8].copy_from_slice(&(tree_len as u64 - 8).to_le_bytes());
    b.extend_from_slice(&[0; CHECKSUM]);
    refused(
        b,
        FormatError::BadPage { index: 0 },
        "a base page in a file with no base",
    );
    let mut b = delta.clone();
    b[records + 8] = 1;
    refused(b, FormatError::BadPage { index: 0 }, "an offset");
    let mut b = delta.clone();
    b[records + REFERS] = 3;
    refused(b, FormatError::BadPage { index: 0 }, "an unknown kind");
    let mut b = delta.clone();
    b[records + REFERS + 1] = 1;
    refused(b, FormatError::BadPage { index: 0 }, "a reserved byte");
    let mut b = delta.clone();
    b[tree_at + 8 + 63] = 2;
    refused(b, FormatError::BadTree, "a base mark of 2");
    let mut b = full_file;
    let plain_tree = b.len() - CHECKSUM - tree_len;
    b[plain_tree + 8 + 63] = 1;
    refused(b, FormatError::BadTree, "a base mark with no digest");
    // Against a base without its second data page.
    let (other, _) = files(&base[..1], &[]);
    assert_eq!(
        on(&delta, &other, DIGEST).err(),
        Some(FormatError::BadPage { index: 2 }),
        "a page the base lacks"
    );
}

/// Spec `snapshots`, "Snapshot upgrades" (design D20): a file a version-15
/// kernel saved (a cell with a file, handles of every kind, two model
/// sessions and a module policy), recorded in `tests/data`, upgrades to
/// bytes that differ only in the version and the `cpu` part version 18
/// adds: it names no base and has no
/// base page record, and everything else reads as it was. Read directly
/// it is refused, being older than the previous version (version 17 made
/// the kernel read 16 and 17 only, D20). A version-14 file goes through
/// every step; a damaged version-15 file is refused before conversion.
#[test]
fn version_15_file_upgrades() {
    let v15 = include_bytes!("../tests/data/version-15.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v15[8..12].try_into().unwrap()), 15);
    let upgraded = upgrade(v15.clone(), crc32c).unwrap();
    super::cpu_tests::only_tail_added(&v15, &upgraded);
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(upgrade_file(v15.clone(), crc32c), Ok(upgraded.clone()));
    assert_eq!(
        Snapshot::from_bytes(v15.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(15))
    );
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    assert!((0..via.pages()).all(|i| matches!(via.page(i).data, Data::Bytes(_))));
    let h = via.handles();
    assert_eq!(h.sessions.len(), 2);
    assert_eq!(h.handles.len(), 4);
    let t = via.tree();
    assert_eq!(t.spec.label.as_bytes(), b"agent.v15");
    assert!(!t.spec.modules.is_empty());
    let size = via.files().stat(None, b"/data/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    let v14 = include_bytes!("../tests/data/version-14.rhz").to_vec();
    let up = upgrade(v14, crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let mut bad = v15;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Spec `snapshots`, "A version-17 file" (design D4 of `add-cpu-profile`):
/// a delta file of version 17, today's without its `cpu` part, ids and
/// signals section (version 17 had none), upgrades to that delta exactly: the `cpu` part
/// goes after the base digest, which stays where it was, and the file
/// loads against its base.
#[test]
fn version_17_delta_upgrades() {
    let base = [(0, 1), (1, 2)];
    let (base_file, full_file) = files(&base, &base);
    let delta = delta(&full_file, &base_file, &DIGEST, Machine::Aarch64, crc32c).unwrap();
    let snap = on(&delta, &base_file, DIGEST).unwrap();
    let tree_len = snap.bytes.len() - snap.tree;
    let tree_at = delta.len() - CHECKSUM - tree_len - 64;
    let mut v17 = delta[..delta.len() - CHECKSUM - tree::IDS - tree::CPU].to_vec();
    let len = u64_at(&v17, tree_at) - (tree::IDS + tree::CPU) as u64;
    v17[tree_at..tree_at + 8].copy_from_slice(&len.to_le_bytes());
    v17.drain(tree_at - 8..tree_at); // the empty signals section
    v17[8..12].copy_from_slice(&17u32.to_le_bytes());
    v17.extend_from_slice(&[0; CHECKSUM]);
    let v17 = sealed(v17);
    let up = upgrade(v17.clone(), crc32c).unwrap();
    super::cpu_tests::only_tail_added(&v17, &up);
    assert_eq!(up, delta);
    assert!(on(&up, &base_file, DIGEST).is_ok());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Design D6 of `speed-up-snapshot-transfers`: the checksum of a file
    /// taken in parts, as they come, is that of the whole, and the file
    /// reads with it; with another it is refused.
    #[test]
    fn a_file_summed_as_it_comes_reads(cuts in proptest::collection::vec(0usize..40_000, 0..6)) {
        let (file, _) = files(&[(0, 1), (3, 2)], &[]);
        let end = file.len() - CHECKSUM;
        let mut cuts: Vec<usize> = cuts.into_iter().map(|c| c % end).chain([0, end]).collect();
        cuts.sort_unstable();
        let sum = cuts.windows(2).fold(0, |sum, w| crc32c_on(sum, &file[w[0]..w[1]]));
        prop_assert_eq!(sum, crc32c(&file[..end]));
        let read = |sum| {
            let none = |_: &_| None::<&Snapshot>;
            Snapshot::from_summed(file.clone(), Some(sum), Machine::Aarch64, crc32c, none, release)
        };
        prop_assert!(read(sum).is_ok());
        prop_assert_eq!(read(sum ^ 1), Err(FormatError::Checksum));
    }

    /// Design D6: the pages of a read file move into frames in parts, the
    /// file they make unchanged; short of frames half way, all go back.
    #[test]
    fn pages_move_into_frames_or_all_go_back(most in 1u64..20_000, has in 0usize..12) {
        let fills: Vec<(u64, u8)> = (0..8).map(|i| (i * 2, i as u8 + 1)).collect();
        let (file, _) = files(&fills, &[]);
        let none = |_: &_| None::<&Snapshot>;
        let mut snap =
            Snapshot::from_bytes_on(file.clone(), Machine::Aarch64, crc32c, none, release).unwrap();
        let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
        frames.limit = has;
        let (pages, mut next, mut parts) = (snap.pages(), 0, 1);
        while snap.into_frames(&mut next, most, &mut mem, Some(&mut frames)) {
            parts += 1;
        }
        prop_assert_eq!(snap.export(&mem, crc32c), file.clone());
        if has < pages {
            prop_assert!(!snap.refers());
            prop_assert_eq!(snap.heap_bytes(), file.len() - CHECKSUM);
        } else {
            prop_assert_eq!(parts, pages.div_ceil(most.div_ceil(0x1000) as usize));
            prop_assert_eq!(snap.shared_bytes(), pages as u64 * 0x1000);
            prop_assert_eq!(snap.heap_bytes(), file.len() - CHECKSUM - pages * 0x1000);
        }
        drop(snap);
        for (phys, size) in RELEASED.with(|r| r.take()) {
            frames.free(phys, size);
        }
        prop_assert_eq!(frames.outstanding(), 0);
    }

    /// Design D6: a bundle read in parts of any size is the one read whole,
    /// and one with a wrong byte is refused before a member is read.
    #[test]
    fn a_bundle_reads_in_parts(most in 1usize..9_000, at in any::<proptest::sample::Index>()) {
        let (a, b) = files(&[(0, 1), (3, 2)], &[(1, 9)]);
        let bytes = bundle::encode(Machine::Aarch64, &[(None, a), (Some(0), b)], crc32c);
        let sum = crc32c(&bytes[..bytes.len() - CHECKSUM]);
        let sums = bundle::Sums { whole: crc32c, on: crc32c_on };
        let mut reader = bundle::Reader::open(&bytes, sum, Machine::Aarch64).unwrap();
        let mut asked = Vec::new();
        while reader
            .part(&bytes, most, sums, release, &mut |s, next| {
                asked.push((s.pages(), *next));
                *next += 1;
                *next < 2
            })
            .unwrap()
        {}
        prop_assert_eq!(asked, vec![(3, 0), (3, 1), (2, 0), (2, 1)]);
        let whole = bundle::decode(&bytes, Machine::Aarch64, crc32c).unwrap();
        prop_assert_eq!(reader.finish().unwrap(), whole);
        let mut bad = bytes.clone();
        bad[at.index(bytes.len())] ^= 1;
        let sum = crc32c(&bad[..bad.len() - CHECKSUM]);
        prop_assert!(bundle::Reader::open(&bad, sum, Machine::Aarch64).is_err());
    }
}
