//! The records and the pages of a capture, written in one walk over the
//! cell's pages, against the two walks they were written in before (change
//! `join-capture-walks`).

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
const SMALL: u64 = 0x60_0000;
const LARGE: u64 = 0x4000_0000_0000;

/// What a cell is made of: small pages as (gap before it, writable, clean),
/// large pages (writable), whether it was forked, and what it wrote since.
#[derive(Debug, Clone)]
struct Made {
    small: Vec<(u64, bool, bool)>,
    large: Vec<bool>,
    forked: bool,
    written: Vec<prop::sample::Index>,
    tracked: bool,
    wiped: Vec<(prop::sample::Index, u64)>,
    ending: bool,
    max_refs: u32,
}

fn made() -> impl Strategy<Value = Made> {
    (
        prop::collection::vec((0u64..3, any::<bool>(), any::<bool>()), 0..12),
        prop::collection::vec(any::<bool>(), 0..3),
        any::<bool>(),
        prop::collection::vec(any::<prop::sample::Index>(), 0..4),
        any::<bool>(),
        prop::collection::vec((any::<prop::sample::Index>(), 1u64..600), 0..3),
        any::<bool>(),
        prop_oneof![Just(1u32), Just(2), Just(u32::MAX)],
    )
        .prop_map(
            |(small, large, forked, written, tracked, wiped, ending, max_refs)| Made {
                small,
                large,
                forked,
                written,
                tracked,
                wiped,
                ending,
                max_refs,
            },
        )
}

/// The cell `m` describes, the same each time, and its wipe ranges.
fn build<F: EntryFormat>(m: &Made) -> (FakePhysicalMemory, CountingFrames, Cell, WxRanges) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(8192));
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    let (mut at, mut pages) = (SMALL, Vec::new());
    for &(gap, writable, clean) in &m.small {
        at += gap * 0x1000;
        let mut flags = if writable { RW } else { RX };
        if m.tracked && clean {
            flags = flags.union(PageFlags::CLEAN);
        }
        let frame = frames.alloc().unwrap();
        mem.zero_frame(frame);
        let alloc = &mut || frames.alloc();
        pt.map(&mut mem, alloc, at, frame, PageSize::Small, flags)
            .unwrap();
        pages.push((at, writable));
        at += 0x1000;
    }
    for (i, &writable) in m.large.iter().enumerate() {
        let (at, flags) = (LARGE + ((i as u64) << 21), if writable { RW } else { RX });
        space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, at, 2 << 20, flags).unwrap();
        pages.push((at, writable));
    }
    for (i, &(at, _)) in pages.iter().enumerate() {
        let phys = pt.translate(&mem, at).unwrap().phys;
        mem.write_u64(phys + 8 * i as u64, at ^ 0x5a5a);
    }
    if m.forked {
        pt.fork_lower_half(&mut mem, &mut frames).unwrap();
        for i in m.written.iter().filter(|_| !pages.is_empty()) {
            let (at, writable) = pages[i.index(pages.len())];
            if writable {
                pt.resolve_write(&mut mem, &mut frames, &mut tlb, at)
                    .unwrap();
            }
        }
    }
    let mut wx = WxRanges::default();
    for (i, len) in m.wiped.iter().filter(|_| !pages.is_empty()) {
        let start = pages[i.index(pages.len())].0;
        wx.wipe(start, start + len * 0x1000).unwrap();
    }
    // At least what the fork's pages have once its tables are its own.
    frames.max_refs = m.max_refs.max(1 + m.forked as u32);
    let mut cell = Cell::new(9, pt.root(), 0x40_0123, 0x7fff_0000, 0x61_0000);
    cell.tracked = m.tracked;
    (mem, frames, cell, wx)
}

/// The records and the data as two walks wrote them: the first decides, the
/// second writes.
fn in_two_walks<F: EntryFormat>(m: &Made) -> (Vec<u8>, u32) {
    let (mut mem, mut frames, cell, wx) = build::<F>(m);
    let pt = PageTable::<F>::from_root(cell.root);
    let own = pt.unshare_tables(&mut mem, &mut frames).is_ok();
    let wiped = |virt: u64, size: PageSize| {
        let end = virt + size.bytes();
        wx.wiped().iter().any(|&(s, e)| virt < e && s < end)
    };
    let mut refers = Vec::new();
    pt.for_each_lower_leaf_marked(&mem, cell.tracked, &mut |virt, phys, size, flags| {
        refers.push(
            own && !wiped(virt, size)
                && match flags.is_writable() {
                    true => m.ending && !frames.is_shared(phys, size),
                    false => m.ending || frames.is_shared(phys, size),
                }
                && frames.try_share(phys, size),
        );
    });
    let (mut records, mut data, mut i) = (Vec::new(), Vec::new(), 0);
    pt.for_each_lower_leaf_marked(&mem, cell.tracked, &mut |virt, phys, size, flags| {
        let mut r = [0; RECORD];
        r[..8].copy_from_slice(&virt.to_le_bytes());
        if refers[i] {
            r[8..16].copy_from_slice(&phys.to_le_bytes());
            r[REFERS] = 1;
        } else {
            let at = data.len();
            r[8..16].copy_from_slice(&(at as u64).to_le_bytes());
            data.resize(at + size.bytes() as usize, 0);
            if !wiped(virt, size) {
                mem.read_pages(phys, &mut data[at..]);
            } else if size != PageSize::Small {
                read_unwiped(&mem, phys, virt, wx.wiped(), &mut data[at..]);
            }
        }
        r[16] = (size == PageSize::Large) as u8;
        r[17] = encode_flags(flags);
        r[CLEAN_AT] = (flags.contains(PageFlags::CLEAN) && !wiped(virt, size)) as u8;
        records.extend_from_slice(&r);
        i += 1;
    });
    records.append(&mut data);
    (records, refers.iter().map(|&r| u32::from(r)).sum())
}

fn in_one_walk<F: EntryFormat>(m: &Made, most: usize) -> (Vec<u8>, u32) {
    let (mut mem, mut frames, cell, wx) = build::<F>(m);
    let snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &cell,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        |_, _, _| {},
        m.ending,
        most,
    );
    (snap.bytes[snap.records..snap.files].to_vec(), snap.frames)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Byte for byte the same, and as many frames referred to, whatever the
    /// cell's pages are and however many the caller said there are.
    #[test]
    fn one_walk_writes_what_two_wrote(m in made(), most in 0usize..40) {
        prop_assert_eq!(in_one_walk::<Aarch64>(&m, most), in_two_walks::<Aarch64>(&m));
        prop_assert_eq!(in_one_walk::<X86_64>(&m, most), in_two_walks::<X86_64>(&m));
    }
}
