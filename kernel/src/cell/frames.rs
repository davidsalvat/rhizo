//! Frames as cells see them: the kernel's allocator with reference
//! counts for frames that forks share, charged to a cell's quota.

use super::*;
use crate::arch::platform;
use rhizo_mm::MAX_PHYS;
use rhizo_mm::counts::{Bits, count_down, count_up};

/// The kernel's frame allocator, as cells see it.
#[derive(Debug)]
pub struct KernelFrames;

/// Reference counts of frames, and which frames the page cache keeps.
#[derive(Debug)]
pub(super) struct Refs {
    /// Extra references per frame (design D1 of `add-fork`): index = frame
    /// number, value = references beyond the first. Grown on demand, as the
    /// tables below, in room set aside at boot ([`init_refs`]). Wide enough
    /// for every cell the kernel can have (checked below).
    extra: Vec<u32>,
    /// One bit per frame the page cache filled or a template's pages took
    /// (design D3 of `count-inherited-memory`), until the frame is freed:
    /// no cell is charged for it, so giving it back credits nobody, even
    /// after the cache let it go (finding S30 in `docs/security.md`,
    /// design D3 of `meter-unmetered-memory`). The frames of a 2 MiB page
    /// mapped whole have it alike. Grown on demand.
    kept: Vec<u64>,
    /// References to each 2 MiB page as a whole, once a holder took it by
    /// its 4 KiB frames, by its number (address / 2 MiB): 0 for any other
    /// page. All of them together are one reference to each of its frames,
    /// which counts its own in `extra`. Grown on demand.
    split: Vec<u32>,
    /// Frames whose holders dropped a reference and left another: at most
    /// as many went from shared to one holder's alone (design D3 of
    /// `keep-mapped-images`).
    pub(super) dropped: u64,
}

/// 4 KiB frames in a 2 MiB page.
const LARGE_FRAMES: usize = (LARGE_PAGE_SIZE / FRAME_SIZE) as usize;

// Every cell may hold a frame through its page tables and its snapshot, and
// the kernel's caches hold it too.
const _: () = assert!(rhizo_cap::limits::CELLS_MAX < u32::MAX / 4);

/// The number of the 2 MiB page holding `phys` (see [`Refs::split`]).
fn block(phys: u64) -> usize {
    (phys / LARGE_PAGE_SIZE) as usize
}

impl Refs {
    /// The references to the 2 MiB page at `phys` as a whole, if it is
    /// counted so (see [`split`](Self::split)).
    fn wholes(&mut self, phys: u64) -> Option<&mut u32> {
        self.split.get_mut(block(phys)).filter(|n| **n > 0)
    }

    /// One more reference to the page at `phys`, if its count can take it.
    #[inline(always)]
    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        if size == PageSize::Small
            && let Some(n) = self.extra.get_mut((phys / FRAME_SIZE) as usize)
        {
            return n.checked_add(1).map(|m| *n = m).is_some();
        }
        self.try_share_rare(phys, size)
    }

    /// [`try_share`](Self::try_share) of a larger page, or of a frame that
    /// has no count yet.
    #[cold]
    #[inline(never)]
    fn try_share_rare(&mut self, phys: u64, size: PageSize) -> bool {
        let index = (phys / FRAME_SIZE) as usize;
        if self.extra.len() <= index {
            self.extra.resize(index + 1, 0);
        }
        let n = match self.split.get_mut(block(phys)) {
            Some(n) if size != PageSize::Small && *n > 0 => n,
            _ => &mut self.extra[index],
        };
        n.checked_add(1).map(|m| *n = m).is_some()
    }

    /// The counts of the frames of the 2 MiB page at `phys`.
    fn parts(&mut self, phys: u64) -> &mut [u32] {
        let first = (phys / FRAME_SIZE) as usize;
        if self.extra.len() < first + LARGE_FRAMES {
            self.extra.resize(first + LARGE_FRAMES, 0);
        }
        &mut self.extra[first..first + LARGE_FRAMES]
    }

    /// Drops one reference to each of the `count` frames from `phys`, at
    /// most a 2 MiB page's. Returns those that had no other, a bit each,
    /// and how many of the references, and of the last ones, nobody was
    /// charged for (a frame the page cache filled).
    fn drop_run(&mut self, phys: u64, count: usize) -> (Bits, u64, u64) {
        // As if each had another holder: it is a bound.
        self.dropped += count as u64;
        let first = (phys / FRAME_SIZE) as usize;
        let marks = first / 64..self.kept.len().min((first + count).div_ceil(64));
        let none_kept = self
            .kept
            .get(marks)
            .is_none_or(|w| w.iter().all(|&w| w == 0));
        if none_kept && let Some(counts) = self.extra.get_mut(first..first + count) {
            return (count_down(counts), 0, 0);
        }
        let (mut last, mut kept, mut kept_last) = (Bits::default(), 0, 0);
        for i in 0..count {
            let is_kept = self.is_kept(first + i);
            kept += u64::from(is_kept);
            match self.extra.get_mut(first + i) {
                Some(extra) if *extra > 0 => *extra -= 1,
                _ => {
                    last[i / 64] |= 1 << (i % 64);
                    if is_kept {
                        kept_last += 1;
                        self.set_kept(first + i, false);
                    }
                }
            }
        }
        (last, kept, kept_last)
    }

    /// Drops one reference to the page at `phys` as a whole; the last is
    /// one of each of its frames. Returns those that had no other, a bit
    /// each, and whether nobody was charged for the page.
    #[cold]
    #[inline(never)]
    fn drop_whole(&mut self, phys: u64) -> (Bits, bool) {
        self.dropped += LARGE_FRAMES as u64;
        let first = (phys / FRAME_SIZE) as usize;
        let kept = self.is_kept(first);
        match self.wholes(phys) {
            Some(n) if *n > 1 => {
                *n -= 1;
                return (Bits::default(), kept);
            }
            Some(n) => *n = 0,
            None => {}
        }
        let last = count_down(self.parts(phys));
        // The pieces others still map stay kept.
        self.unkeep(first, last);
        (last, kept)
    }

    /// Whether the page at `phys` has more than one reference, or one of
    /// its frames has.
    #[inline(always)]
    pub(super) fn is_shared(&mut self, phys: u64, size: PageSize) -> bool {
        if size != PageSize::Small && self.wholes(phys).is_some() {
            return self.is_split_shared(phys);
        }
        let extra = self.extra.get((phys / FRAME_SIZE) as usize);
        extra.is_some_and(|&e| e > 0)
    }

    /// [`is_shared`](Self::is_shared) of a 2 MiB page counted as a whole.
    #[cold]
    #[inline(never)]
    fn is_split_shared(&mut self, phys: u64) -> bool {
        if self.wholes(phys).is_some_and(|n| *n > 1) {
            return true;
        }
        if self.parts(phys).iter().any(|&e| e > 0) {
            return true;
        }
        // No one holds a part of it any more.
        self.split[block(phys)] = 0;
        false
    }

    #[inline(always)]
    fn is_kept(&self, index: usize) -> bool {
        self.kept
            .get(index / 64)
            .is_some_and(|w| w >> (index % 64) & 1 == 1)
    }

    /// Whether some of the `count` frames from `first` are kept and others
    /// not: most often no word of theirs has a bit.
    fn is_kept_in_part(&self, first: usize, count: usize) -> bool {
        let words = first / 64..self.kept.len().min((first + count).div_ceil(64));
        let marks = self.kept.get(words).unwrap_or_default();
        marks.iter().any(|&w| w != 0)
            && (first..first + count).any(|i| self.is_kept(i) != self.is_kept(first))
    }

    fn set_kept(&mut self, index: usize, kept: bool) {
        let (word, bit) = (index / 64, 1u64 << (index % 64));
        if kept {
            if self.kept.len() <= word {
                self.kept.resize(word + 1, 0);
            }
            self.kept[word] |= bit;
        } else if let Some(w) = self.kept.get_mut(word) {
            *w &= !bit;
        }
    }

    /// Takes the marks of those frames of the 2 MiB page from `first` that
    /// `last` has a bit for: whoever takes them next finds none, however
    /// they were marked.
    fn unkeep(&mut self, first: usize, last: Bits) {
        let marks = self.kept.get_mut(first / 64..).unwrap_or_default();
        for (word, last) in marks.iter_mut().zip(last) {
            *word &= !last;
        }
    }

    /// Marks the frames of a 2 MiB page.
    #[cold]
    #[inline(never)]
    fn set_kept_large(&mut self, first: usize) {
        let words = first / 64..(first + LARGE_FRAMES) / 64;
        if self.kept.len() < words.end {
            self.kept.resize(words.end, 0);
        }
        self.kept[words].fill(u64::MAX);
    }
}

pub(super) static SHARED: Global<Refs> = Global::new(Refs {
    extra: Vec::new(),
    kept: Vec::new(),
    split: Vec::new(),
    dropped: 0,
});

/// Sets aside at boot the room these tables may ever need, 1,058 KiB for
/// each GiB up to the end of RAM: they grow where nothing can be refused
/// (a fork halfway through its tables), so they must not need memory then.
/// What they have not grown to is never written.
pub(super) fn init_refs() {
    let mut end = 0;
    platform::for_each_ram(|_, e| end = end.max(e.min(MAX_PHYS)));
    let frames = (end / FRAME_SIZE) as usize;
    SHARED.with(|s| {
        s.extra.reserve_exact(frames);
        s.kept.reserve_exact(frames.div_ceil(64));
        s.split.reserve_exact(frames.div_ceil(LARGE_FRAMES));
    });
}

/// Marks frame `phys` as one no cell is charged for (see [`Refs::kept`]).
pub(super) fn keep(phys: u64) {
    KernelFrames.keep(phys, PageSize::Small);
}

/// Whether the page at `phys` has more than `others` references beside the
/// caller's, or one of its frames has any.
pub(super) fn has_more(phys: u64, size: PageSize, others: u32) -> bool {
    SHARED.with(|s| match (others, s.wholes(phys)) {
        (0, _) => s.is_shared(phys, size),
        (_, Some(&mut n)) if size != PageSize::Small => {
            n > others + 1 || s.parts(phys).iter().any(|&e| e > 0)
        }
        _ => {
            let extra = s.extra.get((phys / FRAME_SIZE) as usize);
            extra.is_some_and(|&e| e > others)
        }
    })
}

/// Whether no cell is charged for frame `phys` (see [`Refs::kept`]).
pub(super) fn is_kept(phys: u64) -> bool {
    SHARED.with(|s| s.is_kept((phys / FRAME_SIZE) as usize))
}

/// Whether `live` is of a crew, or may have processes: nothing copies it.
#[inline(always)]
pub(super) fn in_crew(live: &Live) -> bool {
    live.frames.account().is_some() || live.rare.crew.is_some()
}

/// Has `live`, if it is the lead of a crew, count for itself again (design D5
/// of `add-cell-processes`): what is parked or suspended is a cell like any
/// other. `false`, changing nothing, if a process of its crew is left.
#[inline]
pub(super) fn counts_alone(live: &mut Live) -> bool {
    live.frames.account().is_none() || end_crew(live)
}

#[cold]
#[inline(never)]
fn end_crew(live: &mut Live) -> bool {
    let mut large = 0;
    let pt = PageTable::<Format>::from_root(live.cell.root);
    pt.for_each_held(&DirectMap, &mut KernelFrames, &mut |_, phys, size, _| {
        large += u64::from(size != PageSize::Small && !is_kept(phys));
    });
    live.frames.end_crew(large)
}

/// A 4 KiB page for a cell without a memory limit that then holds `holds`
/// frames ([`Frames::alloc_unlimited`]), as [`KernelFrames`] gives any.
fn page_unlimited(holds: u64) -> Option<u64> {
    let take = || {
        let _p = cost::scope(Part::Frames);
        memory::alloc_unlimited(1, holds)
    };
    take().or_else(|| or_giving_way(|| memory::missing(FRAME_SIZE, holds), take))
}

/// [`page_unlimited`], of 2 MiB.
fn large_unlimited(holds: u64) -> Option<u64> {
    let _p = cost::scope(Part::Frames);
    let take = || memory::alloc_unlimited((LARGE_PAGE_SIZE / FRAME_SIZE) as usize, holds);
    take().or_else(|| crate::heap::trimmed_for(take))
}

impl Frames for KernelFrames {
    /// Short of frames, what is kept loaded gives way (design D4 of
    /// `add-image-cache`), then the blocks under a balloon report are
    /// waited for (design D8 of `park-idle-cells`).
    fn alloc(&mut self) -> Option<u64> {
        let take = || ImageFrames::default().alloc();
        take().or_else(|| or_giving_way(|| memory::missing(FRAME_SIZE, 0), take))
    }

    #[inline(always)]
    fn alloc_unlimited(&mut self, size: PageSize, holds: u64) -> Option<u64> {
        match size {
            PageSize::Small => page_unlimited(holds),
            // As `alloc_large`.
            _ => large_unlimited(holds),
        }
    }

    /// Without dropping images: whoever asks for 2 MiB falls back to
    /// 4 KiB pages, which may.
    fn alloc_large(&mut self) -> Option<u64> {
        ImageFrames::default().alloc_large()
    }

    fn over_limit(&mut self) {
        memory::refuse(memory::Refused::Limit);
    }

    /// What the kernel keeps for itself only once nothing else is left.
    fn alloc_set_aside(&mut self, size: PageSize, aside: &AtomicU64) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        let count = (size.bytes() / FRAME_SIZE) as usize;
        memory::alloc_set_aside(count, aside, true)
            .or_else(|| {
                let take = || memory::alloc_set_aside(count, aside, true);
                if size != PageSize::Small {
                    return crate::heap::trimmed_for(take); // as in `alloc_large`
                }
                giving_way(false, memory::missing_aside, take)
            })
            .or_else(|| {
                closing_gives_way(0);
                memory::after_report(|| memory::alloc_set_aside(count, aside, false))
            })
    }

    fn free(&mut self, phys: u64, size: PageSize) {
        drop_ref(phys, size, |_| ());
    }

    fn free_run(&mut self, phys: u64, count: u64) {
        match count {
            1 => drop_ref(phys, PageSize::Small, |_| ()),
            _ => self.release_run(phys, count, |_, _| ()),
        }
    }

    fn release_run(&mut self, phys: u64, count: u64, back: impl FnOnce(u64, u64)) {
        if count == 1 {
            return drop_ref(phys, PageSize::Small, |freed| match freed {
                Some(freed) => back(1, freed),
                None => back(0, 0),
            });
        }
        let _p = cost::scope(Part::Frames);
        let (last, kept, kept_last) = SHARED.with(|s| s.drop_run(phys, count as usize));
        free_parts(phys, last, |freed| back(count - kept, freed - kept_last));
    }

    fn is_kept(&self, phys: u64) -> bool {
        is_kept(phys)
    }

    /// With a count of references, so that only frames that have one are
    /// looked up when freed.
    fn keep(&mut self, phys: u64, size: PageSize) {
        SHARED.with(|s| {
            // The parts of a page some cell holds whole are kept together.
            let size = s.wholes(phys).map_or(size, |_| PageSize::Large);
            let phys = phys & !(size.bytes() - 1);
            let (index, count) = (phys / FRAME_SIZE, size.bytes() / FRAME_SIZE);
            let (index, count) = (index as usize, count as usize);
            if s.extra.len() < index + count {
                s.extra.resize(index + count, 0);
            }
            match size {
                PageSize::Small => s.set_kept(index, true),
                _ => s.set_kept_large(index),
            }
        });
    }

    /// A reference to a [kept](Refs::kept) frame credits nothing, even
    /// after the cache let the frame go (design D3 of
    /// `meter-unmetered-memory`).
    #[inline(always)]
    fn release(&mut self, phys: u64, size: PageSize, back: impl FnOnce(Option<u64>)) {
        drop_ref(phys, size, back);
    }

    fn share(&mut self, phys: u64, size: PageSize) {
        let _p = cost::scope(Part::Frames);
        let shared = SHARED.with(|s| s.try_share(phys, size));
        assert!(shared, "a frame has too many references");
    }

    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        let _p = cost::scope(Part::Frames);
        SHARED.with(|s| s.is_shared(phys, size))
    }

    /// One lock, one pass over the counts.
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        let _p = cost::scope(Part::Frames);
        SHARED.with(|s| {
            let first = (phys / FRAME_SIZE) as usize;
            s.wholes(phys).is_some()
                || (s.extra.get(first..).unwrap_or_default())
                    .iter()
                    .take(count as usize)
                    .any(|&n| n > 0)
                || s.is_kept_in_part(first, count as usize)
        })
    }

    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        let _p = cost::scope(Part::Frames);
        SHARED.with(|s| s.try_share(phys, size))
    }

    fn split(&mut self, phys: u64) -> bool {
        let _p = cost::scope(Part::Frames);
        SHARED.with(|s| {
            if s.split.len() <= block(phys) {
                s.split.resize(block(phys) + 1, 0);
            }
            let wholes = s.split[block(phys)];
            let parts = s.parts(phys);
            s.split[block(phys)] = match wholes {
                // The others' references, as a whole: one to each part. None
                // if they went since the caller asked (a snapshot's go
                // without the lock of shared tables).
                0 => {
                    let others = parts[0];
                    parts.fill(others.min(1));
                    others
                }
                // The last one's reference to each part is the caller's now.
                1 => 0,
                // Never too many: each one is in a page table of its own.
                _ => {
                    count_up(parts);
                    wholes - 1
                }
            };
            true
        })
    }
}

/// Whether none of the `count` frames from `phys`, which nobody holds, is
/// kept, as whoever takes them next counts on.
fn is_unkept(phys: u64, count: usize) -> bool {
    let first = (phys / FRAME_SIZE) as usize;
    SHARED.with(|s| (first..first + count).all(|i| !s.is_kept(i)))
}

/// Drops one reference to the frame at `phys`, and frees the frame with
/// the last; tells `back`, before anyone else can take them, how many
/// frames it freed, or `None` if whoever gave it back is not credited for
/// it: a [kept](Refs::kept) frame, which nobody was charged for.
#[inline(always)]
fn drop_ref(phys: u64, size: PageSize, back: impl FnOnce(Option<u64>)) {
    let _p = cost::scope(Part::Frames);
    let index = (phys / FRAME_SIZE) as usize;
    // Under the lock's guard rather than in a closure, which the compiler
    // keeps inlined here (where `free` drops the credit unread).
    let mut s = SHARED.lock();
    let frames = (size.bytes() / FRAME_SIZE) as usize;
    if size != PageSize::Small && s.wholes(phys).is_some() {
        let (last, kept) = s.drop_whole(phys);
        drop(s);
        return free_parts(phys, last, |freed| back((!kept).then_some(freed)));
    }
    let (shared, credit) = match s.extra.get_mut(index) {
        Some(extra) if *extra > 0 => {
            *extra -= 1;
            s.dropped += frames as u64;
            (true, !s.is_kept(index))
        }
        // A frame that had references: the mark goes with it.
        Some(_) => {
            let kept = s.is_kept(index);
            match size {
                PageSize::Small if !kept => {}
                PageSize::Small => s.set_kept(index, false),
                _ => s.unkeep(index, [u64::MAX; LARGE_FRAMES / 64]),
            }
            (false, !kept)
        }
        None => (false, true),
    };
    drop(s);
    if shared {
        return back(credit.then_some(0));
    }
    debug_assert!(is_unkept(phys, frames), "{phys:#x} goes back kept");
    memory::with_frames(|f| {
        f.free_contiguous(phys, frames);
        back(credit.then_some(frames as u64));
    });
}

/// Frees the frames from `phys` that `last` has a bit for, and tells `back`
/// how many before anyone else can take them.
#[cold]
#[inline(never)]
fn free_parts(phys: u64, last: Bits, back: impl FnOnce(u64)) {
    debug_assert!(
        SHARED.with(|s| {
            let mark = |i: usize| s.is_kept((phys / FRAME_SIZE) as usize + i);
            (0..LARGE_FRAMES).all(|i| last[i / 64] >> (i % 64) & 1 == 0 || !mark(i))
        }),
        "a part of {phys:#x} goes back kept"
    );
    memory::with_frames(|f| {
        let mut freed = 0;
        for (i, mut word) in last.into_iter().enumerate() {
            while word != 0 {
                let from = word.trailing_zeros();
                let run = (word >> from).trailing_ones();
                f.free_contiguous(
                    phys + (i as u64 * 64 + u64::from(from)) * FRAME_SIZE,
                    run as usize,
                );
                freed += u64::from(run);
                word &= !((u64::MAX >> (64 - run)) << from);
            }
        }
        back(freed);
    });
}

/// Whether the cell of `meter` may take `bytes` more: what its memory
/// limit leaves is set aside for it (design D4 of `add-cell-hierarchy`),
/// only the rest must be free for cells.
pub(super) fn may_take(meter: &Meter, bytes: u64) -> bool {
    let room = match meter.is_limited() {
        true => meter.left().saturating_mul(FRAME_SIZE),
        false => 0,
    };
    bytes <= room || cells_may_take(bytes - room)
}

/// Whether the kernel lets the cell of `meter` ask for one page more, for a
/// fault. With a limit it does: the meter answers, and says who refused
/// (design D1 of `drop-only-what-serves`).
pub(super) fn may_take_page(meter: &Meter) -> bool {
    meter.is_limited() || cells_may_take(FRAME_SIZE)
}

/// The frames of a cell, counted by its meter against its memory quota
/// (design D1 of `add-cell-quotas`).
pub fn cell_frames(meter: &Meter) -> Metered<'_, KernelFrames> {
    Metered {
        frames: KernelFrames,
        meter,
    }
}

/// Held while page tables and frames that cells may share change: a fork's
/// copy-on-write tables are resolved, unmapped or freed by one CPU at a
/// time (design D6 of `add-smp-scheduling`). Cells that share nothing never
/// take it.
pub(super) static SHARING: Global<()> = Global::new(());

/// Runs `f`, under [`SHARING`] when `live` may share frames with another
/// cell.
pub(super) fn sharing<R>(shares: bool, f: impl FnOnce() -> R) -> R {
    if shares { SHARING.with(|()| f()) } else { f() }
}

/// Drops a snapshot's reference to a frame it shares (design D1 of
/// `add-shared-snapshots`). Only a count goes down, so no lock of shared
/// tables is needed: a cell that sees the frame no longer shared owns it.
/// `meter` counts it, if the snapshot is of a cell of a family of forks.
#[inline(never)]
pub(super) fn release_frame(phys: u64, size: PageSize, meter: Option<&Meter>) {
    match meter {
        None => KernelFrames.free(phys, size),
        Some(meter) => cell_frames(meter).free(phys, size),
    }
}

/// A 2 MiB page split after its other holder went (a snapshot's reference
/// goes without the lock of shared tables), and given back by its frames.
#[cfg(feature = "ktest")]
pub fn split_a_page_alone() {
    let page = KernelFrames.alloc_large().expect("a 2 MiB page");
    assert!(KernelFrames.split(page));
    KernelFrames.free_run(page, LARGE_FRAMES as u64);
}

/// `is_shared_run` of the frames of 2 MiB pages split, against
/// `is_shared` of each (design D1 of `smaller-diffs`): held alone, one
/// frame shared (whole runs and runs that leave it out), and held as a
/// whole by another holder. Gives every frame back.
#[cfg(feature = "ktest")]
pub fn shared_runs_agree() {
    let f = KernelFrames;
    let agree = |page: u64, from: u64, count: u64| {
        let one_by_one =
            (from..from + count).any(|i| f.is_shared(page + i * FRAME_SIZE, PageSize::Small));
        let run = f.is_shared_run(page + from * FRAME_SIZE, count);
        assert_eq!(
            run,
            one_by_one,
            "frames {from}..{} of {page:#x}",
            from + count
        );
        run
    };
    let page = KernelFrames.alloc_large().expect("a 2 MiB page");
    assert!(KernelFrames.split(page));
    assert!(!agree(page, 0, 512), "held alone");
    for shared in [0, 7, 511] {
        KernelFrames.share(page + shared * FRAME_SIZE, PageSize::Small);
        assert!(agree(page, 0, 512), "frame {shared} shared");
        assert!(agree(page, shared, 1));
        if shared > 0 {
            assert!(!agree(page, 0, shared), "before it");
        }
        KernelFrames.free(page + shared * FRAME_SIZE, PageSize::Small);
    }
    assert!(!agree(page, 0, 512), "alone again");
    KernelFrames.keep(page + 7 * FRAME_SIZE, PageSize::Small);
    assert!(f.is_shared_run(page, 512), "one of them kept");
    assert!(
        !agree(page, 0, 7) && !agree(page, 7, 1),
        "beside it, and it"
    );
    KernelFrames.keep(page, PageSize::Large);
    assert!(!agree(page, 0, 512), "all kept");
    KernelFrames.free_run(page, LARGE_FRAMES as u64);
    // Another holder keeps it whole.
    let page = KernelFrames.alloc_large().expect("a 2 MiB page");
    KernelFrames.share(page, PageSize::Large);
    assert!(KernelFrames.split(page));
    assert!(agree(page, 0, 512), "held whole by another");
    KernelFrames.free_run(page, LARGE_FRAMES as u64);
    KernelFrames.free(page, PageSize::Large);
}
