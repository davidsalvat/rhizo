//! Memory calls that give up the CPU between two parts (designs D3 and D4
//! of `bound-long-calls`).

use super::tests::World;
use super::*;
use proptest::prelude::*;
use rhizo_cell::threads::Wait;

const MUNMAP: u64 = 215;
const MPROTECT: u64 = 226;
const MMAP: u64 = 222;
const CLONE: u64 = 220;
const BASE: u64 = rhizo_cell::MMAP_BASE;
const ANON: u64 = MAP_ANONYMOUS | MAP_PRIVATE;
const LARGE: u64 = LARGE_PAGE_SIZE;

/// A cell with `runs` mapped from `BASE` on: `(gap, length)` in pages, large
/// pages where a run holds a whole one.
fn mapped(runs: &[(u64, u64)]) -> (World, u64) {
    let mut w = World::new(Arch::Aarch64);
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let mut at = BASE;
    for &(gap, len) in runs {
        at += gap * FRAME_SIZE;
        w.map(at, len * FRAME_SIZE, rw);
        at += len * FRAME_SIZE;
    }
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
                    w.cell.threads.current_mut().done = 0;
                    w.cell.threads.open = 0;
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
    let pt = PageTable::<rhizo_mm::paging::Aarch64>::from_root(w.cell.root);
    (BASE..end)
        .step_by(FRAME_SIZE as usize)
        .filter(|&at| pt.translate(&w.mem, at).is_some())
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Cut after every part, a call takes away what it takes uncut, and
    /// fails, changing nothing, where it does.
    #[test]
    fn cut_after_every_part_it_unmaps_the_same(
        runs in proptest::collection::vec((0u64..700, 1u64..1300), 1..4),
        from in 0u64..1500,
        len in 1u64..3000,
        none in any::<bool>(),
        saves in 0u32..4,
    ) {
        let args = [BASE + from * FRAME_SIZE, len * FRAME_SIZE, 0];
        let nr = if none { MPROTECT } else { MUNMAP };
        let ((mut uncut, end), (mut cut, _)) = (mapped(&runs), mapped(&runs));
        let before = pages(&cut, end);
        cut.services.wanted = true;
        let (expected, _) = whole(&mut uncut, nr, &args);
        let (result, cuts) = whole_saved(&mut cut, nr, &args, saves);
        prop_assert_eq!(result, expected);
        prop_assert_eq!(pages(&cut, end), pages(&uncut, end));
        prop_assert_eq!(cut.frames.outstanding(), uncut.frames.outstanding());
        if result == 0 {
            let last = args[0] + args[1] - 1;
            let parts = last / LARGE - args[0] / LARGE;
            prop_assert!((parts..=parts * 4).contains(&cuts.into()), "{}", cuts);
            prop_assert!(saves != 0 || u64::from(cuts) == parts);
        } else {
            prop_assert_eq!((cuts, pages(&cut, end)), (0, before));
        }
        prop_assert_eq!(cut.cell.threads.open, 0);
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
