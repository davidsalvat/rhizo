//! Frames as cells see them: the kernel's allocator with reference
//! counts for frames that forks share, charged to a cell's quota.

use super::*;

/// The kernel's frame allocator, as cells see it.
#[derive(Debug)]
pub(super) struct KernelFrames;

/// Reference counts of frames, and which frames the page cache keeps.
#[derive(Debug)]
pub(super) struct Refs {
    /// Extra references per frame (design D1 of `add-fork`): index = frame
    /// number, value = references beyond the first. Grown on demand, so
    /// cells that never fork cost nothing.
    extra: Vec<u16>,
    /// One bit per frame the page cache filled, until the frame is freed:
    /// no cell was charged for it, so giving it back credits nobody, even
    /// after the cache let it go (finding S30 in `docs/security.md`,
    /// design D3 of `meter-unmetered-memory`). Grown on demand.
    kept: Vec<u64>,
    /// References to each 2 MiB page split by copy-on-write (design D1 of
    /// `cow-small-pages`), by its number (address / 2 MiB), whichever of
    /// its frames they name: 0 for any other. Every frame of such a page
    /// has [`SPLIT`] as its extra references. Grown on demand.
    split: Vec<u32>,
}

/// The extra references of every frame of a split 2 MiB page (see
/// [`Refs::split`]): ordinary counts stop one below it.
const SPLIT: u16 = u16::MAX;
/// 4 KiB frames in a 2 MiB page.
const LARGE_FRAMES: usize = (LARGE_PAGE_SIZE / FRAME_SIZE) as usize;

/// The number of the 2 MiB page holding `phys` (see [`Refs::split`]).
fn block(phys: u64) -> usize {
    (phys / LARGE_PAGE_SIZE) as usize
}

impl Refs {
    /// References to the split page holding frame `phys`.
    #[cold]
    #[inline(never)]
    fn split_refs(&self, phys: u64) -> u64 {
        u64::from(self.split[block(phys)])
    }

    /// One more reference to the split page holding frame `phys`, if it
    /// is one and its count can take it.
    #[cold]
    #[inline(never)]
    fn share_split(&mut self, phys: u64) -> bool {
        let index = (phys / FRAME_SIZE) as usize;
        if self.extra[index] != SPLIT {
            return false;
        }
        let n = &mut self.split[block(phys)];
        n.checked_add(1).map(|m| *n = m).is_some()
    }

    /// Drops one reference to the split page holding frame `phys`;
    /// whether it was the last, its frames' marks then cleared.
    #[cold]
    #[inline(never)]
    fn drop_split(&mut self, phys: u64) -> bool {
        self.drop_splits(phys, 1)
    }

    /// [`drop_split`](Self::drop_split) `refs` times.
    fn drop_splits(&mut self, phys: u64, refs: u64) -> bool {
        let at = block(phys);
        self.split[at] -= refs as u32;
        let last = self.split[at] == 0;
        if last {
            self.extra[at * LARGE_FRAMES..(at + 1) * LARGE_FRAMES].fill(0);
        }
        last
    }

    #[inline(always)]
    fn is_kept(&self, index: usize) -> bool {
        self.kept
            .get(index / 64)
            .is_some_and(|w| w >> (index % 64) & 1 == 1)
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
}

pub(super) static SHARED: Global<Refs> = Global::new(Refs {
    extra: Vec::new(),
    kept: Vec::new(),
    split: Vec::new(),
});

/// Makes the bitmap of kept frames and the counts of split pages at boot:
/// what they grow to later is the same allocation, so no test sees it
/// appear as a leak.
pub(super) fn init_refs() {
    SHARED.with(|s| {
        s.kept.reserve(1);
        s.split.reserve(1);
    });
}

/// Marks frame `phys` as one the page cache filled (see [`Refs::kept`]),
/// with a count of references, so that only frames that have one are
/// looked up when freed.
pub(super) fn keep(phys: u64) {
    let index = (phys / FRAME_SIZE) as usize;
    SHARED.with(|s| {
        if s.extra.len() <= index {
            s.extra.resize(index + 1, 0);
        }
        s.set_kept(index, true);
    });
}

/// Whether frame `phys` is one the page cache filled (see [`Refs::kept`]).
pub(super) fn is_kept(phys: u64) -> bool {
    SHARED.with(|s| s.is_kept((phys / FRAME_SIZE) as usize))
}

impl Frames for KernelFrames {
    /// Short of frames, the images kept loaded go first (design D4 of
    /// `add-image-cache`).
    fn alloc(&mut self) -> Option<u64> {
        ImageFrames
            .alloc()
            .or_else(|| drop_images().then(|| ImageFrames.alloc()).flatten())
    }

    /// Without dropping images: whoever asks for 2 MiB falls back to
    /// 4 KiB pages, which may.
    fn alloc_large(&mut self) -> Option<u64> {
        ImageFrames.alloc_large()
    }

    /// What the kernel keeps for itself only once nothing else is left.
    fn alloc_set_aside(&mut self) -> Option<u64> {
        self.alloc().or_else(|| {
            closing_gives_way(0);
            memory::alloc_set_aside(1)
        })
    }

    fn alloc_large_set_aside(&mut self) -> Option<u64> {
        self.alloc_large().or_else(|| {
            closing_gives_way(0);
            memory::alloc_set_aside((LARGE_PAGE_SIZE / FRAME_SIZE) as usize)
        })
    }

    fn free(&mut self, phys: u64, size: PageSize) {
        drop_ref(phys, size);
    }

    /// A reference to a frame the page cache filled credits nothing, even
    /// after the cache let the frame go (design D3 of
    /// `meter-unmetered-memory`).
    fn release(&mut self, phys: u64, size: PageSize) -> bool {
        drop_ref(phys, size)
    }

    fn share(&mut self, phys: u64) {
        let _p = cost::scope(Part::Frames);
        let index = (phys / FRAME_SIZE) as usize;
        SHARED.with(|s| {
            if s.extra.len() <= index {
                s.extra.resize(index + 1, 0);
            }
            match s.extra[index] {
                e if e < SPLIT - 1 => s.extra[index] = e + 1,
                _ => assert!(s.share_split(phys), "more than 65534 cells share a frame"),
            }
        });
    }

    fn is_shared(&self, phys: u64) -> bool {
        let _p = cost::scope(Part::Frames);
        SHARED.with(|s| match s.extra.get((phys / FRAME_SIZE) as usize) {
            Some(&e) => e > 0 && (e != SPLIT || s.split_refs(phys) > 1),
            None => false,
        })
    }

    fn try_share(&mut self, phys: u64) -> bool {
        let _p = cost::scope(Part::Frames);
        let index = (phys / FRAME_SIZE) as usize;
        SHARED.with(|s| {
            if s.extra.len() <= index {
                s.extra.resize(index + 1, 0);
            }
            match s.extra[index] {
                e if e < SPLIT - 1 => {
                    s.extra[index] = e + 1;
                    true
                }
                _ => s.share_split(phys),
            }
        })
    }

    /// Every frame of the page takes [`SPLIT`], and the page's count goes
    /// to [`Refs::split`] (design D1 of `cow-small-pages`).
    fn split(&mut self, phys: u64, more: u64) -> bool {
        let _p = cost::scope(Part::Frames);
        let index = (phys / FRAME_SIZE) as usize;
        SHARED.with(|s| {
            let refs = match s.extra.get(index) {
                Some(&SPLIT) => u64::from(s.split[block(phys)]),
                e => 1 + e.map_or(0, |&e| u64::from(e)),
            };
            let Some(refs) = refs.checked_add(more).and_then(|n| u32::try_from(n).ok()) else {
                return false;
            };
            if s.extra.len() < index + LARGE_FRAMES {
                s.extra.resize(index + LARGE_FRAMES, 0);
            }
            s.extra[index..index + LARGE_FRAMES].fill(SPLIT);
            if s.split.len() <= block(phys) {
                s.split.resize(block(phys) + 1, 0);
            }
            s.split[block(phys)] = refs;
            true
        })
    }

    /// One operation for a split page (design D5 of `cow-small-pages`).
    fn free_many(&mut self, phys: u64, size: PageSize, refs: u64) {
        let _p = cost::scope(Part::Frames);
        let split = SHARED.with(|s| match s.extra.get((phys / FRAME_SIZE) as usize) {
            Some(&SPLIT) => Some(s.drop_splits(phys, refs)),
            _ => None,
        });
        match split {
            Some(true) => {
                let first = phys & !(LARGE_PAGE_SIZE - 1);
                memory::with_frames(|f| f.free_contiguous(first, LARGE_FRAMES));
            }
            Some(false) => {}
            None => (0..refs).for_each(|_| release_frame(phys, size)),
        }
    }

    fn is_shared_beyond(&self, phys: u64, alone: impl FnOnce(u64) -> bool) -> bool {
        let _p = cost::scope(Part::Frames);
        let refs = SHARED.with(|s| match s.extra.get((phys / FRAME_SIZE) as usize) {
            Some(&SPLIT) => Err(s.split_refs(phys)),
            e => Ok(e.is_some_and(|&e| e > 0)),
        });
        match refs {
            Ok(shared) => shared,
            Err(refs) => refs > 1 && !alone(refs),
        }
    }
}

/// Drops one reference to the frame at `phys`, and frees the frame with
/// the last; returns whether whoever gave it back is credited for it: not
/// for a frame the page cache filled, which nobody was charged for.
#[inline(always)]
fn drop_ref(phys: u64, size: PageSize) -> bool {
    drop_ref_with(phys, size, |_| ())
}

#[inline(always)]
fn drop_ref_with(phys: u64, size: PageSize, raise: impl FnOnce(bool)) -> bool {
    let _p = cost::scope(Part::Frames);
    let index = (phys / FRAME_SIZE) as usize;
    // What goes with the last reference: for a frame of a split page, the
    // whole page, given back through any of its frames (design D1 of
    // `cow-small-pages`).
    let (mut first, mut frames) = (phys, (size.bytes() / FRAME_SIZE) as usize);
    // Under the lock's guard rather than in a closure, which the compiler
    // keeps inlined here (where `free` drops the credit unread).
    let mut s = SHARED.lock();
    let (shared, credit) = match s.extra.get_mut(index) {
        Some(extra) if *extra > 0 && *extra != SPLIT => {
            *extra -= 1;
            (true, !s.is_kept(index))
        }
        Some(&mut SPLIT) => {
            (first, frames) = (phys & !(LARGE_PAGE_SIZE - 1), LARGE_FRAMES);
            (!s.drop_split(phys), true)
        }
        // A frame that had references: the page cache's mark goes with it.
        Some(_) => {
            let kept = s.is_kept(index);
            if kept {
                s.set_kept(index, false);
            }
            (false, !kept)
        }
        None => (false, true),
    };
    drop(s);
    if !shared {
        memory::with_frames(|f| {
            f.free_contiguous(first, frames);
            raise(credit);
        });
    }
    credit
}

/// Whether the cell of `meter` may take `bytes` more: what its memory
/// limit leaves is set aside for it (design D4 of `add-cell-hierarchy`),
/// only the rest must be free for cells.
pub(super) fn may_take(meter: &Meter, bytes: u64) -> bool {
    let room = match meter.limit() < Quota::NONE.frames() {
        true => meter
            .limit()
            .saturating_sub(meter.used())
            .saturating_mul(FRAME_SIZE),
        false => 0,
    };
    bytes <= room || cells_may_take(bytes - room)
}

/// The frames of a cell, counted by its meter against its memory quota
/// (design D1 of `add-cell-quotas`).
pub(super) fn cell_frames(meter: &Meter) -> Metered<'_, KernelFrames> {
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
#[inline(never)]
pub(super) fn release_frame(phys: u64, size: PageSize) {
    KernelFrames.free(phys, size);
}

#[cfg(feature = "bench-cell")]
impl rhizo_cell::quota::Aside for KernelFrames {
    #[inline(always)]
    fn take(&mut self, aside: &core::sync::atomic::AtomicU64) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        memory::take_locked(aside)
    }
    #[inline(always)]
    fn give(&mut self, phys: u64, aside: &core::sync::atomic::AtomicU64, more: u64) -> bool {
        drop_ref_with(phys, PageSize::Small, |credit| {
            if credit {
                aside.fetch_add(more, core::sync::atomic::Ordering::Relaxed);
            }
        })
    }
}
