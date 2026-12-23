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
    capture_with::<F>(c, &WxRanges::default(), mem, frames)
}

fn capture_with<F: EntryFormat>(
    c: &Cell,
    wx: &WxRanges,
    mem: &mut FakePhysicalMemory,
    frames: &mut CountingFrames,
) -> Snapshot {
    Snapshot::capture::<F>(
        Machine::Aarch64,
        c,
        &[],
        wx,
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
/// read-only and clean, writable on their first write without a copy, and
/// the read-only code page too, which restore maps with the kept mark
/// (spec "Unchanged read-only pages", change `smaller-diffs`).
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
    // Pages by address: the code page, read-only, the four data pages,
    // the 2 MiB page.
    assert_eq!(snap.export_id(), 7);
    assert_eq!(clean(&snap), [true; 6]);
    let mut r = restored::<F>(&mut snap, &mut mem, &mut frames);
    assert!(r.tracked);
    let shown = leaves::<F>(&r, &mem);
    assert_eq!(shown[0].1, RX | PageFlags::CLEAN, "kept, not writable");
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
    assert_eq!(clean(&again), [true, true, false, true, true, true]);
    let whole = again.export(&mem, crc32c);
    // A diff without tracking leaves the id and the marks as they were.
    let untracked = again.export_tracked(&mem, crc32c, None, Some(7));
    assert_eq!(tree::ids(&untracked[..untracked.len() - CHECKSUM]), (0, 7));
    assert_eq!(again.export_id(), 0);
    assert_eq!(clean(&again), [true, true, false, true, true, true]);
    let diff = again.export_tracked(&mem, crc32c, Some(8), Some(7));
    assert_eq!(diff.len(), untracked.len());
    // The page written, no other.
    assert_eq!(diff.len() + (2 << 20) + 4 * 0x1000, whole.len());
    assert_eq!(
        Snapshot::from_bytes(diff.clone(), Machine::Aarch64, crc32c).err(),
        Some(FormatError::BadPage { index: 0 }),
        "a diff loads only against its base"
    );
    assert_eq!(again.export_id(), 8);
    assert_eq!(clean(&again), [true; 6]);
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

/// Design D2 and D3 of `diff-save`, on the host: a tracked save's file
/// tells its id; a diff the kernel wrote, the save it is relative to,
/// until the host names that save's file by digest; a chain of two diffs
/// rebuilt against the first whole file restores what a whole save of
/// the cell restores, and keeps the last id.
#[test]
fn the_host_names_and_rebuilds_diffs() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut snap = capture::<Aarch64>(&c, &mut mem, &mut frames);
    let first = snap.export_tracked(&mem, crc32c, Some(7), None);
    let whole = |export_id| Saved {
        export_id,
        since: 0,
        base: None,
    };
    assert_eq!(saved(&first, crc32c), Ok(whole(7)));
    // Two rounds of a write and a diff, each naming the file before by
    // digest (`digest[0]` its round, a stand-in for BLAKE2b-512).
    let mut files = Vec::new();
    let mut digest = [0xd0; 64];
    for (round, id) in [(1u8, 8), (2, 9)] {
        digest[0] = round;
        let mut r = restored::<Aarch64>(&mut snap, &mut mem, &mut frames);
        let pt = PageTable::<Aarch64>::from_root(r.root);
        let at = DATA + u64::from(round) * 0x1000;
        let mut tlb = RecordingTlb::default();
        pt.resolve_write(&mut mem, &mut frames, &mut tlb, at)
            .unwrap();
        rhizo_cell::memory::copy_to(&pt, &mut mem, at, &[round + 10; 8]).unwrap();
        r.generation += 1;
        snap = capture::<Aarch64>(&r, &mut mem, &mut frames);
        let diff = snap.export_tracked(&mem, crc32c, Some(id), Some(id - 1));
        let found = saved(&diff, crc32c).unwrap();
        assert_eq!(
            (found.export_id, found.since, found.base),
            (id, id - 1, None)
        );
        let named = name_base(&diff, &digest, crc32c).unwrap();
        assert_eq!(
            saved(&named, crc32c),
            Ok(Saved {
                export_id: id,
                since: 0,
                base: Some(digest),
            })
        );
        assert_eq!(
            name_base(&named, &digest, crc32c),
            Err(FormatError::BadTree)
        );
        files.push(named);
    }
    assert_eq!(
        name_base(&first, &digest, crc32c),
        Err(FormatError::BadTree)
    );
    assert_eq!(rebuild(&first, &first, crc32c), Err(FormatError::NoBase));
    let rebuilt = rebuild(&files[0], &first, crc32c).unwrap();
    assert_eq!(saved(&rebuilt, crc32c), Ok(whole(8)));
    let rebuilt = rebuild(&files[1], &rebuilt, crc32c).unwrap();
    assert_eq!(saved(&rebuilt, crc32c), Ok(whole(9)));
    let rebuilt = Snapshot::from_bytes(rebuilt, Machine::Aarch64, crc32c).unwrap();
    let now = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(rebuilt.pages(), now.pages());
    for i in 0..now.pages() {
        assert_eq!(rebuilt.page(i), now.page(i), "page {i}");
    }
    let mut cut = files[0].clone();
    cut.truncate(cut.len() - 1);
    assert_eq!(saved(&cut, crc32c), Err(FormatError::Checksum));
}

/// Design D3 of `diff-save`: a chain of diffs is rebuilt from the files
/// found by digest, each checked to be the one named; a missing or
/// swapped base, and a chain that loops, are refused by name.
#[test]
fn chains_rebuild_only_from_their_own_bases() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut snap = capture::<Aarch64>(&c, &mut mem, &mut frames);
    let first = snap.export_tracked(&mem, crc32c, Some(7), None);
    let d = |n: u8| [n; 64];
    // Files and their stand-in digests.
    let mut table: Vec<(Vec<u8>, [u8; 64])> = alloc::vec![(first.clone(), d(1))];
    let mut raw = Vec::new();
    for (round, id) in [(1u8, 8), (2, 9)] {
        let mut r = restored::<Aarch64>(&mut snap, &mut mem, &mut frames);
        let pt = PageTable::<Aarch64>::from_root(r.root);
        let at = DATA + u64::from(round) * 0x1000;
        let mut tlb = RecordingTlb::default();
        pt.resolve_write(&mut mem, &mut frames, &mut tlb, at)
            .unwrap();
        rhizo_cell::memory::copy_to(&pt, &mut mem, at, &[round + 10; 8]).unwrap();
        r.generation += 1;
        snap = capture::<Aarch64>(&r, &mut mem, &mut frames);
        let diff = snap.export_tracked(&mem, crc32c, Some(id), Some(id - 1));
        table.push((name_base(&diff, &d(round), crc32c).unwrap(), d(round + 1)));
        raw.push(diff);
    }
    // Files found by digest in `found`; their digests as `digests` has them.
    type Table = [(Vec<u8>, [u8; 64])];
    let chain_in = |file: &[u8], found: &Table, digests: &Table| {
        rebuild_chain(
            file.to_vec(),
            |want| found.iter().find(|t| t.1 == *want).map(|t| t.0.clone()),
            |b| {
                digests
                    .iter()
                    .find(|t| t.0 == b)
                    .map_or([0xff; 64], |t| t.1)
            },
            crc32c,
        )
    };
    let chain = |file: &[u8], found: &Table| chain_in(file, found, &table);
    let last = table[2].0.clone();
    let whole = chain(&last, &table).unwrap();
    let now = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    let whole = Snapshot::from_bytes(whole, Machine::Aarch64, crc32c).unwrap();
    for i in 0..now.pages() {
        assert_eq!(whole.page(i), now.page(i), "page {i}");
    }
    assert_eq!(chain(&first, &[]), Ok(first.clone()), "a whole file");
    // A module's delta file names its base by digest too, but has no
    // export id, even made from a tracked save: it is sent as it is.
    let module = delta(&first, &first, &d(1), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(
        saved(&module, crc32c).map(|s| (s.export_id, s.base)),
        Ok((0, Some(d(1))))
    );
    assert!(!is_diff_save(&module, crc32c) && is_diff_save(&last, crc32c));
    let sent = rebuild_chain(
        module.clone(),
        |_| panic!("no base looked for"),
        |_| [0; 64],
        crc32c,
    );
    assert_eq!(sent, Ok(module), "byte for byte");
    // The first file missing.
    assert_eq!(chain(&last, &table[1..]), Err(ChainError::Missing(d(1))));
    // Swapped: the second diff where the first should be.
    let mut swapped = table.clone();
    swapped[1].0 = last.clone();
    swapped.pop();
    assert_eq!(chain(&last, &swapped), Err(ChainError::NotItsBase(d(2))));
    // A loop: one diff named twice, each copy naming the other.
    let (x, y) = (
        name_base(&raw[0], &d(21), crc32c).unwrap(),
        name_base(&raw[0], &d(20), crc32c).unwrap(),
    );
    let looping = [(x.clone(), d(20)), (y, d(21))];
    assert_eq!(
        chain_in(&x, &looping, &looping),
        Err(ChainError::Loop(d(21)))
    );
}

#[test]
fn tracked_saves_diff_aarch64() {
    tracked_saves_diff::<Aarch64>();
}

#[test]
fn tracked_saves_diff_x86_64() {
    tracked_saves_diff::<X86_64>();
}

/// Spec `snapshots`, "A saved page marked to be wiped" (change
/// `wiped-pages-are-never-clean`), on both encodings and page sizes: a
/// page saved with tracking, then marked `MADV_WIPEONFORK` and not
/// written, reads zeros from the diff rebuilt against that save, as from a
/// whole save of the same snapshot; the pages not marked are still the
/// base's.
fn a_page_wiped_after_a_tracked_save_reads_zeros<F: EntryFormat>(at: u64, size: u64) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let c = cell::<F>(&mut mem, &mut frames);
    let pt = PageTable::<F>::from_root(c.root);
    rhizo_cell::memory::copy_to(&pt, &mut mem, at, b"secret").unwrap();
    let mut snap = capture::<F>(&c, &mut mem, &mut frames);
    let first = snap.export_tracked(&mem, crc32c, Some(7), None);
    let r = restored::<F>(&mut snap, &mut mem, &mut frames);
    let mut wx = WxRanges::default();
    wx.wipe(at, at + size).unwrap();
    let mut snap = capture_with::<F>(&r, &wx, &mut mem, &mut frames);
    let whole = snap.export(&mem, crc32c);
    let diff = snap.export_tracked(&mem, crc32c, Some(8), Some(7));
    let left_out = whole.len() - diff.len();
    let diff = name_base(&diff, &DIGEST, crc32c).unwrap();
    for file in [whole, rebuild(&diff, &first, crc32c).unwrap()] {
        let mut loaded = Snapshot::from_bytes(file, Machine::Aarch64, crc32c).unwrap();
        let l = restored::<F>(&mut loaded, &mut mem, &mut frames);
        let mut seen = alloc::vec![1; size as usize];
        let pt = PageTable::<F>::from_root(l.root);
        rhizo_cell::memory::copy_from(&pt, &mem, at, &mut seen).unwrap();
        assert!(
            seen.iter().all(|&b| b == 0),
            "{at:#x} holds {:?}",
            &seen[..6]
        );
    }
    let others = (2 << 20) + 5 * 0x1000 - size as usize;
    assert_eq!(left_out, others, "every other page is the base's");
}

#[test]
fn a_small_page_wiped_after_a_tracked_save_reads_zeros() {
    a_page_wiped_after_a_tracked_save_reads_zeros::<Aarch64>(DATA, 0x1000);
    a_page_wiped_after_a_tracked_save_reads_zeros::<X86_64>(DATA, 0x1000);
}

#[test]
fn a_large_page_wiped_after_a_tracked_save_reads_zeros() {
    a_page_wiped_after_a_tracked_save_reads_zeros::<Aarch64>(BIG, 2 << 20);
    a_page_wiped_after_a_tracked_save_reads_zeros::<X86_64>(BIG, 2 << 20);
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
/// `cpu` part; upgraded it reads with no export id and no base. Read
/// directly it is refused, being older than the previous version (D20).
#[test]
fn version_18_file_upgrades() {
    let v18 = include_bytes!("../tests/data/version-18.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v18[8..12].try_into().unwrap()), 18);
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
    assert_eq!(
        Snapshot::from_bytes(v18.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(18))
    );
    let via = Snapshot::from_bytes(up, Machine::Aarch64, crc32c).unwrap();
    assert_eq!(via.export_id(), 0);
    assert_eq!(via.tree().spec.label.as_bytes(), b"agent.v17");
    let mut bad = v18;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Should a cell have a 2 MiB page that wipe ranges cover in part, which
/// nothing makes (change `wiped-parts-stay-split`), its snapshot holds
/// zeros in them and the page's bytes around them.
fn a_large_page_wiped_in_part_keeps_the_rest<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let c = cell::<F>(&mut mem, &mut frames);
    let pt = PageTable::<F>::from_root(c.root);
    let parts: Vec<u64> = (0..512).map(|i| BIG + i * 0x1000).collect();
    for &at in &parts {
        rhizo_cell::memory::copy_to(&pt, &mut mem, at, b"mine").unwrap();
    }
    let mut wx = WxRanges::default();
    // its start, two inside, and its last part.
    let wiped = [(0, 1), (3, 4), (6, 9), (511, 512)];
    for (s, e) in wiped {
        wx.wipe(BIG + s * 0x1000, BIG + e * 0x1000).unwrap();
    }
    let mut snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &c,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        |_, _| {},
        false,
    );
    let copy = PageTable::<F>::from_root(restored::<F>(&mut snap, &mut mem, &mut frames).root);
    for (i, &at) in (0u64..).zip(&parts) {
        let mut seen = [9; 4];
        rhizo_cell::memory::copy_from(&copy, &mem, at, &mut seen).unwrap();
        let zero = wiped.iter().any(|&(s, e)| (s..e).contains(&i));
        assert_eq!(seen, if zero { [0; 4] } else { *b"mine" }, "part {i}");
    }
}

#[test]
fn a_large_page_wiped_in_part_keeps_the_rest_aarch64() {
    a_large_page_wiped_in_part_keeps_the_rest::<Aarch64>();
}

#[test]
fn a_large_page_wiped_in_part_keeps_the_rest_x86_64() {
    a_large_page_wiped_in_part_keeps_the_rest::<X86_64>();
}
