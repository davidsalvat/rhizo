//! Format version 19: tracked saves and diffs (change `diff-save`, design
//! D2 and D4): the clean mark of page records through capture, restore
//! and export, the ids in the tree section, and the upgrade from 18.

use super::*;
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::{Aarch64, X86_64};

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);
const RX: PageFlags = PageFlags::USER;

/// Where the data pages start, and the 2 MiB page.
const DATA: u64 = 0x60_0000;
const BIG: u64 = 0x4000_0000_0000;
const DIGEST: [u8; 64] = [0xd1; 64];

/// A cell with a code page, a 2 MiB page and four data pages, each filled
/// with its index.
fn cell<F: EntryFormat>(mem: &mut FakePhysicalMemory, frames: &mut CountingFrames) -> Cell {
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, mem, &mut tlb, frames, 0x40_0000, 0x1000, RX).unwrap();
    space::map_anonymous(&pt, mem, &mut tlb, frames, BIG, 2 << 20, RW).unwrap();
    for i in 0..4u8 {
        let at = DATA + u64::from(i) * 0x1000;
        space::map_anonymous(&pt, mem, &mut tlb, frames, at, 0x1000, RW).unwrap();
        rhizo_cell::memory::copy_to(&pt, mem, at, &[i; 0x1000]).unwrap();
    }
    Cell::new(5, pt.root(), 0x40_0010, 0x7fff_0000, 0x61_0000)
}

fn capture<F: EntryFormat>(
    c: &Cell,
    mem: &mut FakePhysicalMemory,
    frames: &mut CountingFrames,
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
        |_, _| {},
        false,
    )
}

/// The cell `snap` holds, restored into new tables.
fn restored<F: EntryFormat>(
    snap: &mut Snapshot,
    mem: &mut FakePhysicalMemory,
    frames: &mut CountingFrames,
) -> Cell {
    let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, mem, frames).unwrap();
    }
    snap.cell(6, pt.root(), 0)
}

/// Each page of `c` and how its cell sees it.
fn leaves<F: EntryFormat>(c: &Cell, mem: &FakePhysicalMemory) -> Vec<(u64, PageFlags)> {
    let mut out = Vec::new();
    PageTable::<F>::from_root(c.root).for_each_lower_leaf_marked(
        mem,
        c.tracked,
        &mut |v, _, _, f| out.push((v, f)),
    );
    out
}

/// Which of `snap`'s pages are clean.
fn clean(snap: &Snapshot) -> Vec<bool> {
    (0..snap.pages()).map(|i| snap.clean(i)).collect()
}

/// `diff`, a diff the kernel wrote, with its base named by `DIGEST`, as
/// the host makes it before a load (design D2 of `diff-save`).
fn named(diff: &[u8]) -> Vec<u8> {
    let mut b = diff[..diff.len() - CHECKSUM].to_vec();
    let at = section_after(&b, 3).unwrap();
    let mut tree = b.split_off(at);
    tree::add_base(&mut tree, &DIGEST);
    b.extend_from_slice(&tree);
    let sum = crc32c(&b);
    b.extend_from_slice(&sum.to_le_bytes());
    b
}

/// Spec `snapshots`, "Tracked pages" and "Diff saves" (design D1, D2 and
/// D4 of `diff-save`), on both encodings: a tracked save writes its id and
/// no clean mark, then marks the writable pages clean, which restore maps
/// read-only and clean, writable on their first write without a copy.
/// The next capture keeps the marks of the pages not written and the id;
/// a diff of it holds only the page written, names the save it is
/// relative to, and, its base named by digest, restores what a whole save
/// restores. A diff without tracking changes neither the id nor the marks.
fn tracked_saves_diff<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let c = cell::<F>(&mut mem, &mut frames);
    let mut snap = capture::<F>(&c, &mut mem, &mut frames);
    assert_eq!((snap.export_id(), clean(&snap)), (0, alloc::vec![false; 6]));
    let whole = snap.export_tracked(&mem, crc32c, Some(7), None);
    let file = Snapshot::from_bytes(whole.clone(), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(tree::ids(&whole[..whole.len() - CHECKSUM]), (7, 0));
    assert_eq!(clean(&file), alloc::vec![false; 6], "no mark in a file");
    assert_eq!(snap.export(&mem, crc32c), whole, "nor in any export");
    // Pages by address: the code page, read-only and never clean, the
    // four data pages, the 2 MiB page.
    assert_eq!(snap.export_id(), 7);
    assert_eq!(clean(&snap), [false, true, true, true, true, true]);
    let mut r = restored::<F>(&mut snap, &mut mem, &mut frames);
    assert!(r.tracked);
    let shown = leaves::<F>(&r, &mem);
    assert_eq!(shown[0].1, RX);
    assert!(shown[1..].iter().all(|l| l.1 == RW | PageFlags::CLEAN));
    // The cell writes its second data page.
    let pt = PageTable::<F>::from_root(r.root);
    let at = DATA + 0x1000;
    let mut tlb = RecordingTlb::default();
    let frame = pt.translate(&mem, at).unwrap().phys;
    let live = frames.outstanding();
    assert_eq!(
        pt.resolve_write(&mut mem, &mut frames, &mut tlb, at),
        Ok(true)
    );
    assert_eq!(frames.outstanding(), live, "no copy");
    assert_eq!(pt.translate(&mem, at).unwrap().phys, frame);
    rhizo_cell::memory::copy_to(&pt, &mut mem, at, &[9; 8]).unwrap();
    r.generation += 1;
    let mut again = capture::<F>(&r, &mut mem, &mut frames);
    // The cell keeps its marks, not the id: whoever saved it holds that.
    assert_eq!(again.export_id(), 0);
    assert_eq!(clean(&again), [false, true, false, true, true, true]);
    let whole = again.export(&mem, crc32c);
    // A diff without tracking leaves the id and the marks as they were.
    let untracked = again.export_tracked(&mem, crc32c, None, Some(7));
    assert_eq!(tree::ids(&untracked[..untracked.len() - CHECKSUM]), (0, 7));
    assert_eq!(again.export_id(), 0);
    assert_eq!(clean(&again), [false, true, false, true, true, true]);
    let diff = again.export_tracked(&mem, crc32c, Some(8), Some(7));
    assert_eq!(diff.len(), untracked.len());
    // The code page and the page written, no other.
    assert_eq!(diff.len() + (2 << 20) + 3 * 0x1000, whole.len());
    assert_eq!(
        Snapshot::from_bytes(diff.clone(), Machine::Aarch64, crc32c).err(),
        Some(FormatError::BadPage { index: 1 }),
        "a diff loads only against its base"
    );
    assert_eq!(again.export_id(), 8);
    assert_eq!(clean(&again), [false, true, true, true, true, true]);
    let named = named(&diff);
    // An id where the digest is: refused.
    let mut both = named[..named.len() - CHECKSUM].to_vec();
    tree::set_ids(&mut both, 8, 7);
    let sum = crc32c(&both);
    both.extend_from_slice(&sum.to_le_bytes());
    let found = |d: &[u8; 64]| (*d == DIGEST).then_some(&file);
    assert_eq!(
        Snapshot::from_bytes_on(both, Machine::Aarch64, crc32c, found, |_, _| {}).err(),
        Some(FormatError::BadTree)
    );
    let base = Snapshot::from_bytes(file.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    let found = |d: &[u8; 64]| (*d == DIGEST).then_some(&base);
    let rebuilt =
        Snapshot::from_bytes_on(named, Machine::Aarch64, crc32c, found, |_, _| {}).unwrap();
    let whole = Snapshot::from_bytes(whole, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(rebuilt.pages(), whole.pages());
    for i in 0..whole.pages() {
        assert_eq!(rebuilt.page(i), whole.page(i), "page {i}");
    }
    assert_eq!(rebuilt.export_id(), 8);
}

#[test]
fn tracked_saves_diff_aarch64() {
    tracked_saves_diff::<Aarch64>();
}

#[test]
fn tracked_saves_diff_x86_64() {
    tracked_saves_diff::<X86_64>();
}

/// Spec `snapshots`, "Untracked cells": a cell never saved with tracking
/// has no clean page and no id, before and after a resume.
#[test]
fn untracked_cells_have_no_marks() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut snap = capture::<Aarch64>(&c, &mut mem, &mut frames);
    let r = restored::<Aarch64>(&mut snap, &mut mem, &mut frames);
    assert!(!r.tracked);
    assert!(
        leaves::<Aarch64>(&r, &mem)
            .iter()
            .all(|l| !l.1.contains(PageFlags::CLEAN))
    );
    let again = capture::<Aarch64>(&r, &mut mem, &mut frames);
    assert_eq!(
        (again.export_id(), clean(&again)),
        (0, alloc::vec![false; 6])
    );
}

/// A capture writes no ids; an export writes them in place, and the
/// digest the host adds replaces the base's id.
#[test]
fn ids_are_written_in_place() {
    let state = TreeState {
        spec: rhizo_cap::Spec {
            ceiling: Some(rhizo_cap::Egress::None),
            ..rhizo_cap::Spec::default()
        },
        pid: 2,
        generation: 1,
        exposed: false,
        wiped: Vec::new(),
        cpu: rhizo_cell::cpu::Seen::default(),
    };
    let mut b = Vec::new();
    tree::encode(&state, &mut b);
    assert_eq!(tree::ids(&b), (0, 0));
    for (export_id, since) in [(7, 0), (8, 7), (u64::MAX, 1)] {
        tree::set_ids(&mut b, export_id, since);
        assert_eq!(tree::ids(&b), (export_id, since));
        assert_eq!(tree::decode(&b[8..]), Some(state.clone()));
    }
    tree::set_ids(&mut b, 8, 7);
    tree::add_base(&mut b, &DIGEST);
    assert_eq!(tree::ids(&b), (8, 0), "the digest replaces the id");
    assert_eq!(tree::base(&b[8..]), Some(DIGEST));
    assert_eq!(tree::decode(&b[8..]), Some(state));
}

/// Spec `snapshots`, "Upgrade from 18" (design D4 of `diff-save`): a file
/// a version-18 kernel wrote, recorded in `tests/data`, upgrades to bytes
/// that differ only in the version and the `ids` part, zeros, before the
/// `cpu` part; it reads as its upgrade, with no export id and no base.
#[test]
fn version_18_file_upgrades() {
    let v18 = include_bytes!("../tests/data/version-18.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v18[8..12].try_into().unwrap()), PREVIOUS);
    let up = upgrade(v18.clone(), crc32c).unwrap();
    let (old, new) = (&v18[..v18.len() - CHECKSUM], &up[..up.len() - CHECKSUM]);
    assert_eq!(new.len(), old.len() + tree::IDS);
    assert_eq!(u32::from_le_bytes(new[8..12].try_into().unwrap()), VERSION);
    let at = section_after(old, 3).unwrap();
    assert_eq!(new[12..at], old[12..at]);
    assert_eq!(u64_at(new, at), u64_at(old, at) + tree::IDS as u64);
    let cpu = old.len() - tree::CPU;
    assert_eq!(new[at + 8..cpu], old[at + 8..cpu]);
    assert_eq!(new[cpu..cpu + tree::IDS], [0; tree::IDS]);
    assert_eq!(new[cpu + tree::IDS..], old[cpu..]);
    assert_eq!(upgrade_file(v18.clone(), crc32c), Ok(up.clone()));
    let direct = Snapshot::from_bytes(v18.clone(), Machine::Aarch64, crc32c).unwrap();
    let via = Snapshot::from_bytes(up, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(direct, via, "reading version 18 is its upgrade");
    assert_eq!(via.export_id(), 0);
    assert_eq!(via.tree().spec.label.as_bytes(), b"agent.v17");
    let mut bad = v18;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}
