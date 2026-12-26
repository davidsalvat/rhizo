//! Memory calls that give up the CPU between two parts (designs D3 and D4
//! of `bound-long-calls`).

use super::tests::World;
use super::*;
use proptest::prelude::*;
use rhizo_cell::threads::Wait;
use rhizo_mm::paging::Aarch64;

const MUNMAP: u64 = 215;
const MPROTECT: u64 = 226;
const MMAP: u64 = 222;
const CLONE: u64 = 220;
const BRK: u64 = 214;
const GETRANDOM: u64 = 278;
const BASE: u64 = rhizo_cell::MMAP_BASE;
const ANON: u64 = MAP_ANONYMOUS | MAP_PRIVATE;
const LARGE: u64 = LARGE_PAGE_SIZE;

/// A cell with `runs` mapped from `BASE` on: `(gap, length)` in pages, large
/// pages where a run holds a whole one. Each page holds its address.
fn mapped(runs: &[(u64, u64)]) -> (World, u64) {
    let mut w = World::new(Arch::Aarch64);
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let mut at = BASE;
    for &(gap, len) in runs {
        at += gap * FRAME_SIZE;
        w.map(at, len * FRAME_SIZE, rw);
        for page in (at..at + len * FRAME_SIZE).step_by(FRAME_SIZE as usize) {
            w.poke(page, &page.to_le_bytes());
        }
        at += len * FRAME_SIZE;
    }
    w.cell.mmap_next = at;
    (w, at)
}

/// Makes the call, or goes on with it, as the kernel does, from the
/// instruction after it.
fn call(w: &mut World, nr: u64, a: &[u64]) -> (i64, Outcome) {
    w.cell.regs_mut().pc += 4;
    w.call(nr, a)
}

/// The call from start to end, and how often it gave up the CPU.
fn whole(w: &mut World, nr: u64, a: &[u64]) -> (i64, u32) {
    whole_saved(w, nr, a, 0)
}

/// As before a suspend: whether the cut call is to be made again.
pub(crate) fn undo(w: &mut World) -> bool {
    let mut tlb = rhizo_hal::testing::RecordingTlb::default();
    let abi = &mut w.abi;
    abi.undo_cut::<Aarch64>(&mut w.cell, &mut w.mem, &mut tlb, &mut w.frames)
}

/// [`whole`], with the cell saved and loaded back at the first `saves` cuts:
/// no snapshot holds the progress of a memory call (design D2).
fn whole_saved(w: &mut World, nr: u64, a: &[u64], saves: u32) -> (i64, u32) {
    let pc = w.cell.regs().pc;
    let mut cuts = 0;
    loop {
        match call(w, nr, a) {
            (_, Outcome::Yield) => {
                assert_eq!(w.cell.regs().pc, pc, "back at its call");
                cuts += 1;
                if cuts <= saves {
                    assert!(undo(w));
                    assert_eq!((w.cell.threads.open, w.cell.threads.current().done), (0, 0));
                    let next = w.cell.mmap_next;
                    assert!(w.translate(next).is_none(), "nothing past the last mapping");
                }
            }
            (result, out) => {
                assert_eq!((out, w.cell.regs().pc), (Outcome::Resume, pc + 4));
                return (result, cuts);
            }
        }
    }
}

/// What is mapped in `BASE..end`.
fn pages(w: &World, end: u64) -> Vec<u64> {
    (BASE..end)
        .step_by(FRAME_SIZE as usize)
        .filter(|&at| w.translate(at).is_some())
        .collect()
}

/// Every page around the heap and from `BASE` to `end`, with its first word
/// and permissions; the heap's end, the next mapping's address, the ranges
/// kept and the frames taken.
type State = (Vec<(u64, u64, u8)>, u64, u64, WxRanges, usize);

fn state(w: &World, end: u64) -> State {
    let bits = [
        PageFlags::WRITABLE,
        PageFlags::NO_EXECUTE,
        PageFlags::WRITE_OR_EXEC,
        PageFlags::COPY_ON_WRITE,
    ];
    let heap = w.cell.brk_start..w.cell.brk_start + 3 * LARGE;
    let pages = heap
        .chain(BASE..end)
        .step_by(FRAME_SIZE as usize)
        .filter_map(|at| {
            let t = w.translate(at)?;
            let flags = bits
                .iter()
                .fold(0, |f, &b| f << 1 | u8::from(t.flags.contains(b)));
            Some((at, w.mem.read_u64(t.phys), flags))
        })
        .collect();
    let (cell, frames) = (&w.cell, w.frames.outstanding());
    (pages, cell.brk, cell.mmap_next, w.pager.wx.clone(), frames)
}

/// `(number, arguments)` of memory call `kind` over `len` pages, `from`
/// pages after `BASE`, or for `brk` that end.
fn request(kind: u8, from: u64, len: u64, fd: u64, heap: u64) -> (u64, [u64; 6]) {
    let (at, len) = (BASE + from * FRAME_SIZE, len * FRAME_SIZE);
    let fixed = ANON | MAP_FIXED;
    match kind {
        0 => (MUNMAP, [at, len, 0, 0, 0, 0]),
        1..=4 => (
            MPROTECT,
            [at, len, [0, 1, 3, 7][usize::from(kind) - 1], 0, 0, 0],
        ),
        5 => (MMAP, [at, len, 3, fixed, 0, 0]),
        6 => (MMAP, [0, len, 3, ANON, 0, 0]),
        7 => (MMAP, [at, len, 3, MAP_PRIVATE | MAP_FIXED, fd, 0]),
        8 => (MMAP, [0, len, 1, MAP_PRIVATE, fd, FRAME_SIZE]),
        9 => (MMAP, [at, len, 7, fixed, 0, 0]),
        10 => (MMAP, [0, len, 7, ANON, 0, 0]),
        _ => (BRK, [heap + len / 2, 0, 0, 0, 0, 0]),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Cut after every part, saved or not, a memory call does what it does
    /// uncut, also where it fails or runs out of memory half way.
    #[test]
    fn cut_after_every_part_it_does_the_same(
        runs in proptest::collection::vec((0u64..600, 1u64..1100), 1..3),
        kind in 0u8..12,
        from in 0u64..900,
        len in 1u64..1800,
        reserved in 0u64..1100,
        brk in 0u64..900,
        room in prop_oneof![Just(usize::MAX), 0usize..1000],
        saves in 0u32..4,
    ) {
        let world = |wanted: bool| {
            let (mut w, end) = mapped(&runs);
            w.cell.mmap_next += reserved * FRAME_SIZE;
            let how = rhizo_fs::OpenFlags { read: true, write: true, create: true, ..Default::default() };
            let fd = w.fs.open(None, b"/f", how, 2).unwrap();
            for page in 0..if matches!(kind, 7 | 8) { 600u64 } else { 0 } {
                w.fs.write(fd, &[page as u8; FRAME_SIZE as usize], None).unwrap();
            }
            let heap = w.cell.brk_start;
            assert_eq!(whole(&mut w, BRK, &[heap + brk * FRAME_SIZE + 5]).1, 0);
            w.pager.wx.add(BASE + LARGE, BASE + 3 * LARGE).unwrap();
            w.frames.limit = w.frames.outstanding().saturating_add(room);
            w.services.wanted = wanted;
            (w, end + (reserved + 2400) * FRAME_SIZE, request(kind, from, len, fd.into(), heap))
        };
        let ((mut uncut, end, (nr, args)), (mut cut, ..)) = (world(false), world(true));
        let (expected, _) = whole(&mut uncut, nr, &args);
        let (result, cuts) = whole_saved(&mut cut, nr, &args, saves);
        prop_assert_eq!(result, expected);
        prop_assert_eq!(state(&cut, end), state(&uncut, end));
        prop_assert_eq!(cut.cell.threads.open, 0);
        if kind < 2 && result == 0 {
            let last = args[0] + args[1] - 1;
            let parts = last / LARGE - args[0] / LARGE;
            prop_assert!((parts..=parts * 4).contains(&cuts.into()), "{}", cuts);
            prop_assert!(saves != 0 || u64::from(cuts) == parts);
        }
    }
}

/// The address space of a cell holds nothing: no cut per 2 MiB of a hole.
#[test]
fn unmapping_a_huge_hole_takes_few_parts() {
    let (mut w, end) = mapped(&[(0, 1)]);
    w.services.wanted = true;
    let (result, cuts) = whole(&mut w, MUNMAP, &[BASE, 1 << 45]);
    assert_eq!(result, 0);
    assert!(cuts < 1100, "{cuts}");
    assert!(pages(&w, end).is_empty());
}

/// Another thread makes a call while a `munmap` is half done: it takes
/// effect after it, so what it maps in the part already gone stays.
#[test]
fn another_threads_call_waits_for_the_end() {
    let (mut w, end) = mapped(&[(0, 3 * 512)]);
    let me = w.cell.threads.current().tid;
    let other = w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
    w.services.wanted = true;
    let unmap = [BASE, 3 * LARGE];
    assert_eq!(call(&mut w, MUNMAP, &unmap).1, Outcome::Yield);

    let map = [BASE, FRAME_SIZE, 3, ANON | MAP_FIXED, u64::MAX, 0];
    assert!(w.cell.threads.make_current(other));
    let pc = w.cell.regs().pc;
    let regs = *w.cell.regs();
    assert_eq!(call(&mut w, MMAP, &map).1, Outcome::Block);
    assert_eq!(w.cell.regs().pc, pc, "made again");
    assert_eq!(w.cell.threads.current().wait, Wait::Ready, "it can run");
    assert_eq!(w.cell.regs().gpr[..6], map, "with its arguments");
    assert_eq!(pages(&w, end).len(), 2 * 512, "nothing mapped");
    *w.cell.regs_mut() = regs;

    // The thread of the call runs first, on this CPU or another.
    assert!(w.cell.threads.next(0));
    assert_eq!(w.cell.threads.current().tid, me);
    assert_eq!(w.cell.threads.pick(0, me, |_| false), Some(me));
    assert_eq!(w.cell.threads.pick(0, me, |t| t == me), Some(other));
    // A copy of the cell goes on with it, as its tables are the same.
    w.abi = Abi::new(Arch::Aarch64);
    assert_eq!(whole(&mut w, MUNMAP, &unmap), (0, 1));
    assert!(pages(&w, end).is_empty());

    assert!(w.cell.threads.make_current(other));
    assert_eq!(whole(&mut w, MMAP, &map).0, BASE as i64);
    assert_eq!(pages(&w, end), [BASE], "its memory stays");
}

/// Memory both writable and executable: every page is checked before one
/// changes, also from a count that no call left, as a forged snapshot has.
#[test]
fn a_loaded_count_skips_no_check() {
    for done in [0, 3] {
        let (mut w, end) = mapped(&[(0, 4 * 512), (1, 1)]);
        w.cell.mmap_next = BASE; // the hole between the two is not reserved
        w.services.wanted = true;
        w.cell.threads.current_mut().done = done;
        let before = state(&w, end);
        let (result, cuts) = whole(&mut w, MPROTECT, &[BASE, end - BASE, 7]);
        assert_eq!((result, cuts), (-ENOMEM, 4));
        assert_eq!(state(&w, end), before);
    }
}

/// A thread cut in a `getrandom` comes to a memory call instead, as another
/// thread changed its code: the call does all it does for any other thread.
#[test]
fn progress_of_another_call_counts_for_nothing() {
    for (from, len) in [(0, 1024), (100, 1000), (512, 512), (0, 1100)] {
        for kind in 0..12 {
            let made = |left: bool| {
                let (mut w, end) = mapped(&[(0, 1100)]);
                let how = rhizo_fs::OpenFlags {
                    read: true,
                    write: true,
                    create: true,
                    ..Default::default()
                };
                let fd = w.fs.open(None, b"/f", how, 2).unwrap();
                w.fs.write(fd, &[1; 5000], None).unwrap();
                w.pager
                    .wx
                    .add(BASE + 300 * FRAME_SIZE, BASE + 2 * LARGE)
                    .unwrap();
                w.services.wanted = true;
                let random = [BASE, 4 * 16 * 1024, 0];
                assert_eq!(call(&mut w, GETRANDOM, &random).1, Outcome::Yield);
                assert_ne!(w.cell.threads.current().done, 0);
                w.poke(BASE, &[0; 8]); // what `state` sees of it
                if !left {
                    w.cell.threads.current_mut().done = 0;
                }
                let (nr, args) = request(kind, from, len, fd.into(), w.cell.brk);
                let result = whole(&mut w, nr, &args);
                (result, state(&w, end + 2400 * FRAME_SIZE))
            };
            assert!(made(true) == made(false), "kind {kind}, {from} + {len}");
        }
    }
}

/// `MAP_FIXED` over memory in use: no other thread meets a hole in it, also
/// in a cell saved between two turns. Where memory runs out all of it goes,
/// that too in parts.
#[test]
fn a_replaced_range_has_no_hole() {
    let map = [BASE, 4 * LARGE, 3, ANON | MAP_FIXED, 0, 0];
    let (mut w, end) = mapped(&[(0, 4 * 512)]);
    w.services.wanted = true;
    for turn in 0..5 {
        assert_eq!(call(&mut w, MMAP, &map).1, Outcome::Yield);
        assert_eq!(pages(&w, end).len(), 4 * 512, "turn {turn}");
        assert!(turn != 1 || undo(&mut w));
    }
    assert_eq!(whole(&mut w, MMAP, &map), (BASE as i64, 0));
    assert!(state(&w, end).0.iter().all(|p| p.1 == 0));

    // Small pages for a large one: no memory for them all.
    let fd =
        w.fs.open(
            None,
            b"/f",
            rhizo_fs::OpenFlags {
                read: true,
                write: true,
                create: true,
                ..Default::default()
            },
            2,
        )
        .unwrap();
    for _ in 0..4 * 512 {
        w.fs.write(fd, &[1; FRAME_SIZE as usize], None).unwrap();
    }
    w.frames.limit = w.frames.outstanding() + 700;
    let map = [BASE, 4 * LARGE, 3, MAP_PRIVATE | MAP_FIXED, fd.into(), 0];
    let (result, cuts) = whole(&mut w, MMAP, &map);
    assert_eq!(result, -ENOMEM);
    assert!(cuts > 3, "{cuts}");
    assert!(pages(&w, end).is_empty());
}

/// A copy made between two turns shares the tables. With no memory for one
/// of its own, a suspend cannot take back what the call mapped: it is
/// refused, and the call goes on, to fail.
#[test]
fn no_memory_to_take_back_what_a_call_mapped() {
    let (mut w, end) = mapped(&[(0, 512)]);
    w.services.wanted = true;
    let map = [0, 3 * LARGE, 3, ANON, 0, 0];
    assert_eq!(call(&mut w, MMAP, &map).1, Outcome::Yield);
    let copy = w.pt().fork_lower_half(&mut w.mem, &mut w.frames).unwrap();
    w.frames.limit = w.frames.outstanding();
    assert!(!undo(&mut w));
    let me = w.cell.threads.current().tid;
    assert_eq!(w.cell.threads.open, me, "the others wait on");
    assert_eq!(whole(&mut w, MMAP, &map).0, -ENOMEM);
    assert_eq!((w.cell.threads.open, w.cell.mmap_next), (0, end));

    w.frames.limit = usize::MAX;
    copy.destroy_lower_half(&mut w.mem, &mut w.frames);
    let _ = whole(&mut w, MMAP, &map);
    assert_eq!(whole(&mut w, MMAP, &map).0 as u64 % LARGE, 0);
}

/// A `mmap` that finds no memory half way also gives back what it mapped in
/// parts.
#[test]
fn the_way_back_is_cut_too() {
    let (mut w, end) = mapped(&[(0, 1)]);
    w.services.wanted = true;
    // From a page after a 2 MiB boundary: small pages, then large.
    let map = [end, 8 * LARGE, 3, ANON | MAP_FIXED, 0, 0];
    w.map(end + 5 * LARGE, FRAME_SIZE, user_rw());
    w.frames.limit = w.frames.outstanding() + 512 + 6;
    let (result, cuts) = whole(&mut w, MMAP, &map);
    assert_eq!(result, -ENOMEM);
    assert_eq!(pages(&w, end + 9 * LARGE), [BASE]);
    assert!(cuts > 8 + 2, "{cuts}");
}
