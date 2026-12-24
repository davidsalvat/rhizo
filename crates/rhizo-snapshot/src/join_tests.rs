//! Change `smaller-diffs`, design D1: a tracked save marks a 2 MiB page
//! written densely since the save before as one run, and a resume that
//! gives the frames back maps it whole again, after checking it itself.

use super::*;
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::FakePhysicalMemory;
use rhizo_mm::paging::{Aarch64, X86_64};

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);
const BIG: u64 = 0x4000_0000_0000;
const PAGES: usize = 512;

/// Frames counted one by one, as the kernel's count the frames of a 2 MiB
/// page split once: a 2 MiB page is its 512 frames.
struct ByFrame(CountingFrames);

impl ByFrame {
    fn each(phys: u64, size: PageSize) -> impl Iterator<Item = u64> {
        let n = size.bytes() / FRAME_SIZE;
        (0..n).map(move |k| phys + k * FRAME_SIZE)
    }
}

impl Frames for ByFrame {
    fn alloc(&mut self) -> Option<u64> {
        self.0.alloc()
    }
    fn alloc_large(&mut self) -> Option<u64> {
        None
    }
    fn free(&mut self, phys: u64, size: PageSize) {
        Self::each(phys, size).for_each(|f| self.0.free(f, PageSize::Small));
    }
    fn share(&mut self, phys: u64, size: PageSize) {
        Self::each(phys, size).for_each(|f| self.0.share(f, PageSize::Small));
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        Self::each(phys, size).any(|f| self.0.is_shared(f, PageSize::Small))
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        self.0.is_shared_run(phys, count)
    }
}

/// A cell holding the 2 MiB at `BIG` in 512 pages of 4 KiB on the frames
/// of one 2 MiB page in order, page `i` holding `i`; with `swap`, pages 3
/// and 4 on each other's frame. Suspended: its snapshot holds every frame
/// alone. Also the first frame.
fn suspended<F: EntryFormat>(
    mem: &mut FakePhysicalMemory,
    frames: &mut ByFrame,
    swap: bool,
) -> (Snapshot, u64) {
    let mut taken: Vec<u64> = (0..2 * PAGES).map(|_| frames.alloc().unwrap()).collect();
    let start = taken.iter().position(|&f| f % LARGE == 0).unwrap();
    let run: Vec<u64> = taken.drain(start..start + PAGES).collect();
    taken
        .into_iter()
        .for_each(|f| frames.free(f, PageSize::Small));
    let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
    for (i, mut phys) in (0u64..).zip(run.iter().copied()) {
        if swap && (i == 3 || i == 4) {
            phys = run[7 - i as usize];
        }
        pt.map(
            mem,
            &mut || frames.alloc(),
            BIG + i * FRAME_SIZE,
            phys,
            PageSize::Small,
            RW,
        )
        .unwrap();
        mem.write_pages(phys, &[i as u8; FRAME_SIZE as usize]);
    }
    let c = Cell::new(5, pt.root(), 0x40_0010, 0x7fff_0000, 0x61_0000);
    let snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        mem,
        frames,
        |_, _| {},
        true,
    );
    space::destroy(pt, mem, frames);
    (snap, run[0])
}

/// Restores `snap` as a resume does (page `first` alone, if any, then
/// each run or page in order), and
/// checks every page reads its index; returns the hierarchy and whether
/// the 2 MiB came back whole.
fn resumed<F: EntryFormat>(
    snap: &mut Snapshot,
    mem: &mut FakePhysicalMemory,
    frames: &mut ByFrame,
    first: Option<usize>,
) -> (PageTable<F>, bool) {
    let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
    let mut done = vec![false; snap.pages()];
    if let Some(i) = first {
        snap.restore_page(i, &pt, mem, frames).unwrap();
        done[i] = true;
    }
    for i in 0..snap.pages() {
        if done[i] {
            continue;
        }
        if let Some(run) = snap.joined(i)
            && snap.restore_run(run.clone(), &pt, mem, frames)
        {
            done[run].fill(true);
            continue;
        }
        snap.restore_page(i, &pt, mem, frames).unwrap();
        done[i] = true;
    }
    for i in 0..PAGES as u64 {
        let t = pt.translate(mem, BIG + i * FRAME_SIZE).unwrap();
        let mut b = [0u8; 1];
        mem.read_pages(t.phys, &mut b);
        assert_eq!(b[0], i as u8, "page {i}");
    }
    let t = pt.translate(mem, BIG).unwrap();
    let whole = t.size == PageSize::Large;
    // Joined, it is written: writable and unmarked.
    assert!(!whole || (t.flags.is_writable() && !t.flags.contains(PageFlags::CLEAN)));
    (pt, whole)
}

/// Marks pages `written` of the first save's run as written since it,
/// the rest clean, as a capture of a cell resumed from it would.
fn written_since(snap: &mut Snapshot, written: usize) {
    for i in 0..PAGES {
        let at = snap.records + i * RECORD + CLEAN_AT;
        snap.bytes[at] = u8::from(i >= written);
    }
}

fn first_byte(snap: &Snapshot) -> u8 {
    snap.bytes[snap.records + CLEAN_AT]
}

/// A tracked save joins a run with at least `JOIN` pages written since the
/// last one, and only then; a resume that gives the frames back maps it as
/// one 2 MiB page on the same frames, writable and unmarked, and every
/// frame comes back once. Without `give_back` (a fork, a template) the
/// pages come back one by one. A second save with nothing written in
/// between joins nothing.
fn dense_runs_join<F: EntryFormat>() {
    for written in [JOIN - 1, JOIN, PAGES] {
        let (mut mem, mut frames) = (
            FakePhysicalMemory::new(),
            ByFrame(CountingFrames::new(4096)),
        );
        let (mut snap, page) = suspended::<F>(&mut mem, &mut frames, false);
        snap.tracked = true;
        written_since(&mut snap, written);
        drop(snap.export_tracked(&mem, crc32c, Some(2), Some(1)));
        assert_eq!(
            first_byte(&snap) & JOINED != 0,
            written >= JOIN,
            "{written}"
        );
        assert!(snap.joined(5).is_none(), "no frames given back");
        snap.give_back();
        assert_eq!(snap.joined(5).is_some(), written >= JOIN);
        let (pt, whole) = resumed::<F>(&mut snap, &mut mem, &mut frames, None);
        assert_eq!(whole, written >= JOIN, "{written}");
        if whole {
            assert_eq!(pt.translate(&mem, BIG).unwrap().phys, page);
        }
        drop(snap);
        space::destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.0.outstanding(), 0, "every frame back once");
    }
    // Saved twice: the second save finds nothing written since the first.
    let (mut mem, mut frames) = (
        FakePhysicalMemory::new(),
        ByFrame(CountingFrames::new(4096)),
    );
    let (mut snap, _) = suspended::<F>(&mut mem, &mut frames, false);
    drop(snap.export_tracked(&mem, crc32c, Some(1), None));
    assert_ne!(first_byte(&snap) & JOINED, 0, "everything written once");
    drop(snap.export_tracked(&mem, crc32c, Some(2), Some(1)));
    assert_eq!(first_byte(&snap), 1, "clean, not joined");
    drop(snap);
}

/// The bit never leaves the kernel: an export writes 0 there, a copy laid
/// out anew drops it, and a file with it set is refused.
fn joined_stays_in_the_kernel<F: EntryFormat>() {
    let (mut mem, mut frames) = (
        FakePhysicalMemory::new(),
        ByFrame(CountingFrames::new(4096)),
    );
    let (mut snap, _) = suspended::<F>(&mut mem, &mut frames, false);
    let file = snap.export_tracked(&mem, crc32c, Some(1), None);
    assert_ne!(first_byte(&snap) & JOINED, 0);
    let rec = snap.records;
    assert_eq!(file[rec + CLEAN_AT], 0, "not in a tracked save's file");
    assert_eq!(
        snap.export(&mem, crc32c)[rec + CLEAN_AT],
        0,
        "nor a plain export's"
    );
    let mut bad = file[..file.len() - CHECKSUM].to_vec();
    bad[rec + CLEAN_AT] = JOINED;
    let sum = crc32c(&bad);
    bad.extend_from_slice(&sum.to_le_bytes());
    assert_eq!(
        Snapshot::from_bytes(bad, Machine::Aarch64, crc32c).err(),
        Some(FormatError::BadPage { index: 0 })
    );
    let copy = snap.laid_out(&mem, &mut |_, _| true, false);
    assert_eq!(copy[rec + CLEAN_AT], 1, "a copy keeps the clean mark only");
    drop(snap);
}

/// The run is checked at the resume, whatever the bit says: not one page
/// (two frames swapped), a page of other flags, a frame shared since the
/// save, a wipe range over a page, or a page already restored. Each time
/// the pages come back one by one, holding what they held.
fn the_resume_checks_the_run<F: EntryFormat>() {
    type Spoil = fn(&mut Snapshot, &mut ByFrame, u64);
    let cases: [(&str, bool, Spoil); 6] = [
        ("in order", false, |_, _, _| {}),
        ("swapped", true, |_, _, _| {}),
        ("flags", false, |s, _, _| {
            let at = s.records + 9 * RECORD + 17;
            s.bytes[at] = encode_flags(RW.union(PageFlags::WRITE_OR_EXEC));
        }),
        ("shared", false, |_, f, page| {
            f.share(page + 100 * FRAME_SIZE, PageSize::Small)
        }),
        ("wiped", false, |s, _, _| {
            let mut state = s.tree();
            state.wiped = vec![(BIG + 8 * FRAME_SIZE, BIG + 9 * FRAME_SIZE)];
            s.bytes.truncate(s.tree_at());
            tree::encode(&state, &mut s.bytes);
        }),
        ("given", false, |_, _, _| {}),
    ];
    for (name, swap, spoil) in cases {
        let (mut mem, mut frames) = (
            FakePhysicalMemory::new(),
            ByFrame(CountingFrames::new(4096)),
        );
        let (mut snap, page) = suspended::<F>(&mut mem, &mut frames, swap);
        snap.tracked = true;
        snap.bytes[snap.records + CLEAN_AT] |= JOINED;
        spoil(&mut snap, &mut frames, page);
        snap.give_back();
        let first = (name == "given").then_some(PAGES - 1);
        let (pt, whole) = resumed::<F>(&mut snap, &mut mem, &mut frames, first);
        assert_eq!(whole, name == "in order", "{name}");
        drop(snap);
        space::destroy(pt, &mut mem, &mut frames);
        // The shared frame's other holder, and the snapshot's reference to
        // it, which its release (none here) gives back, are left.
        let left = usize::from(name == "shared");
        assert_eq!(
            frames.0.outstanding(),
            left,
            "{name}: every frame back once"
        );
    }
}

#[test]
fn joins_aarch64() {
    dense_runs_join::<Aarch64>();
    joined_stays_in_the_kernel::<Aarch64>();
    the_resume_checks_the_run::<Aarch64>();
}

#[test]
fn joins_x86_64() {
    dense_runs_join::<X86_64>();
    joined_stays_in_the_kernel::<X86_64>();
    the_resume_checks_the_run::<X86_64>();
}
