//! Files read out of their snapshots in steps (design D7 of
//! `speed-up-snapshot-transfers`), against the same files made whole.

use super::base_tests::cell;
use super::outgoing::{Changed, Outgoing};
use super::*;
use proptest::prelude::*;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::{Aarch64, X86_64};

const DATA: u64 = 0x60_0000;

/// Memory mapped in one piece from [`Flat::START`] on, as the kernel's is.
struct Flat(Vec<u8>);

impl Flat {
    const START: u64 = 16 << 20;
}

impl PhysicalMemory for Flat {
    fn read_u64(&self, phys: u64) -> u64 {
        u64_at(&self.0, (phys - Self::START) as usize)
    }

    fn write_u64(&mut self, phys: u64, value: u64) {
        self.write_bytes(phys, &value.to_le_bytes());
    }

    fn write_bytes(&mut self, phys: u64, data: &[u8]) {
        self.0[(phys - Self::START) as usize..][..data.len()].copy_from_slice(data);
    }

    fn bytes_at(&self, phys: u64, len: usize) -> Option<&[u8]> {
        Some(&self.0[(phys - Self::START) as usize..][..len])
    }
}

fn capture<F: EntryFormat>(
    c: &Cell,
    mem: &mut impl PhysicalMemory,
    frames: &mut CountingFrames,
    frames_shared: bool,
) -> Snapshot {
    Snapshot::capture::<F>(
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
        |_, _, _| {},
        frames_shared,
        0,
    )
}

/// All of `file`, summed and sent in steps of the sizes `most`, the host's
/// end taking at most `room` bytes of what it is offered at once.
fn read(
    file: &mut Outgoing,
    of: &Snapshot,
    mem: &impl PhysicalMemory,
    most: &[usize],
    room: usize,
) -> Result<Vec<u8>, Changed> {
    let mut steps = most.iter().copied().cycle();
    let mut step = || steps.next().unwrap();
    let mut out = Vec::new();
    let nothing = file.send(of, mem, crc32c_on, usize::MAX, &mut |b| b.len());
    assert_eq!(nothing, Ok(0), "nothing goes before the checksum is known");
    let sum = loop {
        if let Some(sum) = file.sum(of, mem, crc32c_on, step()) {
            break sum;
        }
    };
    while file.sent() < file.len() {
        let (most, before) = (step(), out.len());
        let n = file.send(of, mem, crc32c_on, most, &mut |b| {
            let n = b.len().min(room);
            out.extend_from_slice(&b[..n]);
            n
        })?;
        assert_eq!(n, out.len() - before);
        assert!(0 < n && n <= most, "{n} bytes in a step of {most}");
    }
    assert_eq!(out[out.len() - CHECKSUM..], sum.to_le_bytes());
    Ok(out)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Spec `snapshots`, "Files read out of a snapshot": in steps of any
    /// size, whatever the host's end takes at once, the bytes are those of
    /// the file made whole: of pages in frames and in the snapshot, of a
    /// tracked save, and of a diff of it.
    #[test]
    fn a_file_read_in_steps_is_the_file_made_whole(
        pages in proptest::collection::btree_map(0u64..24, any::<u8>(), 0..8),
        big in any::<bool>(),
        shared in any::<bool>(),
        most in proptest::collection::vec(1usize..90_000, 1..6),
        room in 700usize..70_000,
    ) {
        let pages: Vec<_> = pages.into_iter().collect();
        let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
        let c = cell::<Aarch64>(&mut mem, &mut frames, big, &pages);
        let mut snap = capture::<Aarch64>(&c, &mut mem, &mut frames, shared);
        let whole = snap.export(&mem, crc32c);
        let mut file = snap.outgoing();
        prop_assert_eq!(file.len(), whole.len());
        prop_assert!(read(&mut file, &snap, &mem, &most, room).unwrap() == whole);
        // No bound on a step, begun again in the middle of a part.
        let all = read(&mut snap.outgoing(), &snap, &mem, &[usize::MAX], room % 500 + 1);
        prop_assert!(all.unwrap() == whole);

        // Two alike: one saved whole, the other in steps.
        let mut other = capture::<Aarch64>(&c, &mut mem, &mut frames, shared);
        for (id, since) in [(Some(7), None), (None, Some(7)), (Some(8), Some(7))] {
            let whole = snap.export_tracked(&mem, crc32c, id, since);
            let mut file = other.outgoing_tracked(id, since);
            prop_assert_eq!(file.len(), whole.len());
            prop_assert!(read(&mut file, &other, &mem, &most, room).unwrap() == whole);
            // The two may hold a page differently (in a frame or not).
            let marks = |s: &Snapshot| (0..s.pages()).map(|i| s.clean(i)).collect::<Vec<_>>();
            prop_assert_eq!(marks(&snap), marks(&other));
            prop_assert_eq!(snap.export_id(), other.export_id());
        }
    }
}

/// Spec `snapshots`, "Files read out of a snapshot": a byte that changes
/// after the checksum was taken, in a page of either size, keeps the last
/// four bytes from leaving; so the host has no file that is whole.
fn a_changed_page_stops_the_file<F: EntryFormat>() {
    let mut mem = Flat(alloc::vec![0; 32 << 20]);
    let mut frames = CountingFrames::new(24);
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    for (at, size) in [(DATA, 0x3000), (0x4000_0000_0000, 2 << 20)] {
        rhizo_cell::space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, at, size, rw)
            .unwrap();
    }
    let c = Cell::new(5, pt.root(), 0x40_0010, 0x7fff_0000, 0x61_0000);
    let snap = capture::<F>(&c, &mut mem, &mut frames, true);
    assert!(snap.refers());
    let whole = snap.export(&mem, crc32c);
    assert!(read(&mut snap.outgoing(), &snap, &mem, &[256 << 10], usize::MAX).unwrap() == whole);
    for index in 0..snap.pages() {
        let Data::Frame(phys) = snap.page(index).data else {
            panic!("page {index} is in a frame");
        };
        let mut file = snap.outgoing();
        while file.sum(&snap, &mem, crc32c_on, 256 << 10).is_none() {}
        mem.write_u64(phys + 0x800, 1);
        let mut out = Vec::new();
        let end = loop {
            let step = file.send(&snap, &mem, crc32c_on, 256 << 10, &mut |b| {
                out.extend_from_slice(b);
                b.len()
            });
            if step != Ok(256 << 10) && out.len() >= whole.len() - CHECKSUM {
                break step;
            }
        };
        assert_eq!(end, Err(Changed), "page {index}");
        assert_eq!(out.len(), whole.len() - CHECKSUM);
        mem.write_u64(phys + 0x800, 0);
    }
}

#[test]
fn a_changed_page_stops_the_file_on_both_encodings() {
    a_changed_page_stops_the_file::<Aarch64>();
    a_changed_page_stops_the_file::<X86_64>();
}
