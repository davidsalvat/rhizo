//! A cell's address space: anonymous mappings (with 2 MiB pages when the
//! region allows it), unmapping, and teardown that returns every frame.

use crate::{STACK_LIMIT, STACK_TOP, USER_END, USER_START};
use alloc::boxed::Box;
use alloc::vec::Vec;
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, MapError, PageFlags, PageSize, PageTable};
use rhizo_mm::{FRAME_SIZE, LARGE_PAGE_SIZE};

pub use rhizo_mm::cow::Frames;

/// Why a range cannot be unmapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmapError {
    /// No memory to make a shared page table private or to split a 2 MiB
    /// page.
    OutOfMemory,
    /// The range reaches past the cell's addresses ([`USER_END`]).
    NotUser,
}

/// Whether `addr..addr + len` lies within the cell's addresses.
fn is_user(addr: u64, len: u64) -> bool {
    addr.checked_add(len).is_some_and(|end| end <= USER_END)
}

/// Maps `len` bytes at `addr` (both 4 KiB aligned) to fresh zeroed memory with
/// `flags`. 2 MiB-aligned 2 MiB pieces use 2 MiB pages when a 2 MiB frame is
/// available. On failure nothing stays mapped and every frame is returned.
/// A range past [`USER_END`] is refused (`NonCanonical`): it would reach the
/// kernel half.
pub fn map_anonymous<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    addr: u64,
    len: u64,
    flags: PageFlags,
) -> Result<(), MapError> {
    if !addr.is_multiple_of(FRAME_SIZE) || !len.is_multiple_of(FRAME_SIZE) {
        return Err(MapError::Misaligned);
    }
    if !is_user(addr, len) {
        return Err(MapError::NonCanonical(addr));
    }
    let mut done = 0;
    // Mapped with 4 KiB pages below this: a 2 MiB piece where a table of
    // 4 KiB entries is left (a 2 MiB page split by copy-on-write, design
    // D1 of `cow-small-pages`, then unmapped).
    let mut small_until = 0;
    let result = loop {
        if done == len {
            break Ok(());
        }
        let at = addr + done;
        let large = if at.is_multiple_of(LARGE_PAGE_SIZE)
            && len - done >= LARGE_PAGE_SIZE
            && at >= small_until
        {
            frames.alloc_large()
        } else {
            None
        };
        let (phys, size) = match large {
            Some(phys) => (phys, PageSize::Large),
            None => match frames.alloc() {
                Some(phys) => (phys, PageSize::Small),
                None => break Err(MapError::OutOfFrames),
            },
        };
        for frame in (phys..phys + size.bytes()).step_by(FRAME_SIZE as usize) {
            mem.zero_frame(frame);
        }
        // The tables on the way may be shared with a forked cell.
        if let Err(e) = pt.unshare_path(mem, frames, tlb, at) {
            frames.free(phys, size);
            break Err(e);
        }
        match pt.map(mem, &mut || frames.alloc(), at, phys, size, flags) {
            Ok(()) => {}
            Err(MapError::AlreadyMapped(_)) if size == PageSize::Large => {
                frames.free(phys, size);
                small_until = at + LARGE_PAGE_SIZE;
                continue;
            }
            Err(e) => {
                frames.free(phys, size);
                break Err(e);
            }
        }
        done += size.bytes();
    };
    if result.is_err() {
        // Undo the pieces mapped so far; they end between pages.
        let _ = unmap(pt, mem, tlb, frames, addr, done);
    }
    result
}

/// Maps `len` bytes at `addr` (both 4 KiB aligned) with `flags`, page `i` to
/// the frame `frame(i)` gives with a reference the mapping takes over
/// (`None`: no memory). A frame another mapping still uses is mapped
/// copy-on-write when `flags` is writable (spec `isolation`). A caller
/// mapping a file's pages passes [`PageFlags::FILE`]. On failure
/// nothing stays mapped and every reference is returned.
#[allow(clippy::too_many_arguments)]
pub fn map_frames<F: EntryFormat, M: PhysicalMemory, A: Frames>(
    pt: &PageTable<F>,
    mem: &mut M,
    tlb: &mut impl Tlb,
    frames: &mut A,
    addr: u64,
    len: u64,
    flags: PageFlags,
    frame: &mut impl FnMut(u64, &mut M, &mut A) -> Option<u64>,
) -> Result<(), MapError> {
    if !addr.is_multiple_of(FRAME_SIZE) || !len.is_multiple_of(FRAME_SIZE) {
        return Err(MapError::Misaligned);
    }
    if !is_user(addr, len) {
        return Err(MapError::NonCanonical(addr));
    }
    let read_only = [PageFlags::USER, PageFlags::NO_EXECUTE, PageFlags::FILE]
        .into_iter()
        .filter(|&f| flags.contains(f))
        .fold(PageFlags::empty(), PageFlags::union);
    let mut done = 0;
    let result = loop {
        if done == len {
            break Ok(());
        }
        let at = addr + done;
        if let Err(e) = pt.unshare_path(mem, frames, tlb, at) {
            break Err(e);
        }
        let Some(phys) = frame(done / FRAME_SIZE, mem, frames) else {
            break Err(MapError::OutOfFrames);
        };
        let shared = frames.is_shared(phys, PageSize::Small);
        let first = if shared { read_only } else { flags };
        if let Err(e) = pt.map(
            mem,
            &mut || frames.alloc(),
            at,
            phys,
            PageSize::Small,
            first,
        ) {
            frames.free(phys, PageSize::Small);
            break Err(e);
        }
        if shared && flags.is_writable() {
            let _ = pt.protect(mem, tlb, at, flags | PageFlags::COPY_ON_WRITE);
        }
        done += FRAME_SIZE;
    };
    if result.is_err() {
        let _ = unmap(pt, mem, tlb, frames, addr, done);
    }
    result
}

/// Grows the stack as Linux does on a fault: maps a zeroed, writable page at
/// `addr` when it lies within [`STACK_LIMIT`] below [`STACK_TOP`] and is not
/// mapped yet. Returns whether it did (`false` also when no frame is left).
pub fn grow_stack<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    addr: u64,
) -> bool {
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    (STACK_TOP - STACK_LIMIT..STACK_TOP).contains(&addr)
        && pt.translate(mem, addr).is_none()
        && map_anonymous(
            pt,
            mem,
            tlb,
            frames,
            addr & !(FRAME_SIZE - 1),
            FRAME_SIZE,
            rw,
        )
        .is_ok()
}

/// The permissions of a write-or-execute page as it starts: writing
/// (change `node-jit`).
pub const WX_WRITING: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE)
    .union(PageFlags::WRITE_OR_EXEC);

/// Most write-or-execute ranges a cell may have (spec `isolation`).
pub const MAX_WX_RANGES: usize = 64;

/// A cell's marked ranges: two lists of page-aligned `(start, end)` pairs,
/// each sorted, never empty, never touching, at most [`MAX_WX_RANGES`]:
///
/// - its write-or-execute ranges (design D5 of `node-jit`): addresses it
///   asked writable and executable with no memory behind them yet, whose
///   pages come zeroed, writing, the first time they are touched;
/// - its wipe ranges (`MADV_WIPEONFORK`, design D22 of
///   `add-cell-hierarchy`): memory that reads as zero in every copy of the
///   cell ([`wipe`]).
///
/// One word while there are none, as for nearly every cell: making,
/// forking and dropping a cell costs nothing more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WxRanges(Option<Box<Marks>>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Marks {
    wx: Vec<(u64, u64)>,
    wipe: Vec<(u64, u64)>,
}

/// More ranges than [`MAX_WX_RANGES`] would be needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyRanges;

/// Whether `ranges` keep the rules of [`WxRanges`] and lie within the
/// cell's addresses.
fn valid(ranges: &[(u64, u64)]) -> bool {
    let aligned = |a: u64| a.is_multiple_of(FRAME_SIZE);
    ranges.len() <= MAX_WX_RANGES
        && ranges.iter().all(|&(s, e)| {
            aligned(s)
                && aligned(e)
                && USER_START <= s
                && s < e
                && e <= USER_END
                && !crate::reaches_kv(s, e)
        })
        && ranges.windows(2).all(|w| w[0].1 < w[1].0)
}

impl WxRanges {
    /// The write-or-execute ranges `ranges` (`(start, end)` pairs), if they
    /// keep the rules above and lie within the cell's addresses.
    pub fn from_ranges(ranges: Vec<(u64, u64)>) -> Option<Self> {
        valid(&ranges).then(|| Self::of(ranges, Vec::new()))
    }

    /// These ranges with `wipe` as their wipe ranges, if those keep the
    /// rules above.
    pub fn with_wiped(self, wipe: Vec<(u64, u64)>) -> Option<Self> {
        let wx = self.0.map_or_else(Vec::new, |m| m.wx);
        valid(&wipe).then(|| Self::of(wx, wipe))
    }

    fn of(wx: Vec<(u64, u64)>, wipe: Vec<(u64, u64)>) -> Self {
        Self((!wx.is_empty() || !wipe.is_empty()).then(|| Box::new(Marks { wx, wipe })))
    }

    /// Whether there are neither write-or-execute nor wipe ranges.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// The write-or-execute ranges, in address order.
    pub fn ranges(&self) -> &[(u64, u64)] {
        self.0.as_deref().map_or(&[], |m| m.wx.as_slice())
    }

    /// The wipe ranges, in address order.
    pub fn wiped(&self) -> &[(u64, u64)] {
        self.0.as_deref().map_or(&[], |m| m.wipe.as_slice())
    }

    /// The first address after `addr` where a wipe range starts or ends,
    /// or `u64::MAX`: up to it, all is wiped or nothing is.
    pub fn wiped_until(&self, addr: u64) -> u64 {
        let edges = self.wiped().iter().flat_map(|&(s, e)| [s, e]);
        edges.into_iter().find(|&at| at > addr).unwrap_or(u64::MAX)
    }

    /// Whether `addr` lies in a write-or-execute range.
    pub fn contains(&self, addr: u64) -> bool {
        self.ranges().iter().any(|&(s, e)| (s..e).contains(&addr))
    }

    /// Adds `start..end` (page aligned) to the write-or-execute ranges,
    /// merged with those it overlaps or touches. Changes nothing if that
    /// would make too many.
    pub fn add(&mut self, start: u64, end: u64) -> Result<(), TooManyRanges> {
        self.change(start, end, true, |m| &mut m.wx)
    }

    /// Removes `start..end` from the write-or-execute ranges. Changes
    /// nothing if splitting a range in two would make too many.
    pub fn remove(&mut self, start: u64, end: u64) -> Result<(), TooManyRanges> {
        self.change(start, end, false, |m| &mut m.wx)
    }

    /// Adds `start..end` (page aligned) to the wipe ranges
    /// (`MADV_WIPEONFORK`), as [`add`](Self::add) does.
    pub fn wipe(&mut self, start: u64, end: u64) -> Result<(), TooManyRanges> {
        self.change(start, end, true, |m| &mut m.wipe)
    }

    /// Removes `start..end` from the wipe ranges (`MADV_KEEPONFORK`, or the
    /// memory unmapped), as [`remove`](Self::remove) does.
    pub fn keep(&mut self, start: u64, end: u64) -> Result<(), TooManyRanges> {
        self.change(start, end, false, |m| &mut m.wipe)
    }

    /// Adds `start..end` to the list `list` picks, or removes it; a cell
    /// with no ranges allocates nothing unless it adds one.
    fn change(
        &mut self,
        start: u64,
        end: u64,
        add: bool,
        list: fn(&mut Marks) -> &mut Vec<(u64, u64)>,
    ) -> Result<(), TooManyRanges> {
        if start >= end || (!add && self.0.is_none()) {
            return Ok(());
        }
        let marks = self.0.get_or_insert_default();
        let result = if add {
            add_to(list(marks), start, end)
        } else {
            remove_from(list(marks), start, end)
        };
        if marks.wx.is_empty() && marks.wipe.is_empty() {
            self.0 = None;
        }
        result
    }
}

/// Adds `start..end` to `list`, merged with the ranges it overlaps or
/// touches. Changes nothing if that would make too many.
fn add_to(list: &mut Vec<(u64, u64)>, start: u64, end: u64) -> Result<(), TooManyRanges> {
    let first = list.partition_point(|&(_, e)| e < start);
    let last = list.partition_point(|&(s, _)| s <= end);
    if first == last && list.len() == MAX_WX_RANGES {
        return Err(TooManyRanges);
    }
    let merged = list[first..last]
        .iter()
        .fold((start, end), |(s, e), &(rs, re)| (s.min(rs), e.max(re)));
    list.splice(first..last, [merged]);
    Ok(())
}

/// Removes `start..end` from `list`. Changes nothing if splitting a range
/// in two would make too many.
fn remove_from(list: &mut Vec<(u64, u64)>, start: u64, end: u64) -> Result<(), TooManyRanges> {
    let first = list.partition_point(|&(_, e)| e <= start);
    let last = list.partition_point(|&(s, _)| s < end);
    if first == last {
        return Ok(());
    }
    let left = (list[first].0 < start).then(|| (list[first].0, start));
    let right = (list[last - 1].1 > end).then(|| (end, list[last - 1].1));
    let kept = left.iter().chain(right.iter()).count();
    if list.len() - (last - first) + kept > MAX_WX_RANGES {
        return Err(TooManyRanges);
    }
    list.splice(first..last, left.into_iter().chain(right));
    Ok(())
}

/// Makes every page mapped in `ranges` (a cell's wipe ranges) read as zero
/// in the copy whose tables `pt` are (design D22 of `add-cell-hierarchy`):
/// its frame goes, shared or not, and a zeroed one takes its place with the
/// same permissions. A write-or-execute page is only unmapped: its range
/// brings a zeroed one back on first touch. Addresses not mapped stay so.
/// Fails, part done, when a 2 MiB page lies partly outside a range or no
/// frame is left; the caller then drops the copy.
pub fn wipe<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    ranges: &[(u64, u64)],
) -> Result<(), MapError> {
    for &(start, end) in ranges {
        let mut at = start;
        while at < end {
            if pt.translate(mem, at).is_none() {
                at = pt.hole_end(mem, at).unwrap_or(at + FRAME_SIZE).min(end);
                continue;
            }
            // Its own tables first: a page shared after a fork then shows
            // as copy-on-write rather than read only.
            pt.unshare_path(mem, frames, tlb, at)?;
            let t = pt.translate(mem, at).ok_or(MapError::OutOfFrames)?;
            let (size, flags) = (t.size.bytes(), t.flags);
            let base = at & !(size - 1);
            if base < start || base + size > end {
                return Err(MapError::OutOfFrames);
            }
            unmap(pt, mem, tlb, frames, base, size).map_err(|_| MapError::OutOfFrames)?;
            if !flags.contains(PageFlags::WRITE_OR_EXEC) {
                // A copy-on-write page was writable for the cell.
                let mut kept = PageFlags::USER;
                if flags.is_writable() || flags.contains(PageFlags::COPY_ON_WRITE) {
                    kept = kept | PageFlags::WRITABLE;
                }
                if flags.contains(PageFlags::NO_EXECUTE) {
                    kept = kept | PageFlags::NO_EXECUTE;
                }
                map_anonymous(pt, mem, tlb, frames, base, size, kept)?;
            }
            at = base + size;
        }
    }
    Ok(())
}

/// Backs the page containing `addr` with a zeroed write-or-execute page,
/// writing, if it lies in one of `wx` and is not mapped (design D5 of
/// `node-jit`). Returns whether it did (`false` also when no frame is left).
pub fn back_wx<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    wx: &WxRanges,
    addr: u64,
) -> bool {
    wx.contains(addr)
        && pt.translate(mem, addr).is_none()
        && map_anonymous(
            pt,
            mem,
            tlb,
            frames,
            addr & !(FRAME_SIZE - 1),
            FRAME_SIZE,
            WX_WRITING,
        )
        .is_ok()
}

/// Unmaps every page in `addr..addr + len` (holes are skipped, a whole empty
/// table entry at a time) and returns its frames. A 2 MiB page partly in the
/// range is split first ([`cut_ends`]). Fails, unmapping nothing, without
/// memory for that or if the range reaches past [`USER_END`].
pub fn unmap<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    addr: u64,
    len: u64,
) -> Result<(), UnmapError> {
    cut_ends(pt, mem, tlb, frames, addr, len)?;
    let (mut at, end) = (addr, addr + len);
    while at < end {
        at = unmap_part(pt, mem, tlb, frames, at, end)?;
    }
    Ok(())
}

/// Splits the 2 MiB pages partly outside `addr..addr + len`, user addresses:
/// only those at its two ends can be. No permission or byte changes, also
/// when it fails: at most one of the two is then split.
#[inline]
pub fn cut_ends<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    addr: u64,
    len: u64,
) -> Result<(), UnmapError> {
    if !is_user(addr, len) {
        return Err(UnmapError::NotUser);
    }
    for edge in [addr, addr + len] {
        if len != 0 && !edge.is_multiple_of(LARGE_PAGE_SIZE) {
            pt.split_page(mem, frames, tlb, edge)
                .map_err(|_| UnmapError::OutOfMemory)?;
        }
    }
    Ok(())
}

/// One part of [`unmap`], over a range [`cut_ends`] took: from `at` to the
/// next 2 MiB boundary, or past it over a larger hole. Returns where it
/// stopped: such a boundary, or `end` or more.
pub fn unmap_part<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    mut at: u64,
    end: u64,
) -> Result<u64, UnmapError> {
    let stop = end.min((at | (LARGE_PAGE_SIZE - 1)) + 1);
    while at < stop {
        // Unmapping changes a table, which must not be shared.
        if pt.unshare_path(mem, frames, tlb, at).is_err() {
            return Err(UnmapError::OutOfMemory);
        }
        match pt.unmap(mem, tlb, at) {
            Ok((phys, size)) => {
                frames.free(phys, size);
                at = (at & !(size.bytes() - 1)) + size.bytes();
            }
            Err(_) => at = pt.hole_end(mem, at).unwrap_or(at + FRAME_SIZE),
        }
    }
    Ok(at)
}

/// Changes the permissions of every page in `addr..addr + len` (spec
/// `linux-abi`, `mprotect`). A 2 MiB page partly in the range is split first
/// ([`cut_ends`]). Fails, changing no permission, if a page in the range is
/// not mapped (anything past [`USER_END`] counts as not mapped) or without
/// memory for that.
pub fn protect<F: EntryFormat>(
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    tlb: &mut impl Tlb,
    frames: &mut impl Frames,
    addr: u64,
    len: u64,
    flags: PageFlags,
) -> Result<(), ProtectError> {
    if !is_user(addr, len) {
        return Err(ProtectError::NotMapped(addr.max(USER_END)));
    }
    let end = addr + len;
    let mut at = addr;
    while at < end {
        let t = pt.translate(mem, at).ok_or(ProtectError::NotMapped(at))?;
        at = (at & !(t.size.bytes() - 1)) + t.size.bytes();
    }
    cut_ends(pt, mem, tlb, frames, addr, len).map_err(|_| ProtectError::OutOfMemory)?;
    let mut at = addr;
    while at < end {
        pt.unshare_path(mem, frames, tlb, at)
            .map_err(|_| ProtectError::OutOfMemory)?;
        // A frame other cells still use (a read-only page after a fork)
        // becomes writable only through a private copy (spec `isolation`).
        let shared = pt
            .translate(mem, at)
            .is_some_and(|t| frames.is_shared(t.phys & !(t.size.bytes() - 1), t.size));
        let flags = if shared && flags.is_writable() {
            flags | PageFlags::COPY_ON_WRITE
        } else {
            flags
        };
        let size = pt
            .protect(mem, tlb, at, flags)
            .map_err(|_| ProtectError::NotMapped(at))?;
        at = (at & !(size.bytes() - 1)) + size.bytes();
    }
    Ok(())
}

/// Why permissions cannot be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectError {
    /// A page in the range is not mapped.
    NotMapped(u64),
    /// No memory to make a shared page table private or to split a 2 MiB
    /// page.
    OutOfMemory,
}

/// Frees the whole user half of `pt`: drops its reference to every mapped
/// page and table (freeing what no other cell shares), and the root.
pub fn destroy<F: EntryFormat>(
    pt: PageTable<F>,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
) {
    pt.destroy_lower_half(mem, frames);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::CountingFrames;
    use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
    use rhizo_mm::paging::{Aarch64, X86_64};

    const RW: PageFlags = PageFlags::USER
        .union(PageFlags::WRITABLE)
        .union(PageFlags::NO_EXECUTE);

    fn setup<F: EntryFormat>() -> (
        PageTable<F>,
        FakePhysicalMemory,
        RecordingTlb,
        CountingFrames,
    ) {
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let pt = PageTable::new(&mut mem, &mut || frames.alloc()).unwrap();
        (pt, mem, RecordingTlb::default(), frames)
    }

    #[test]
    fn stack_grows_on_touch_within_its_limit() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<X86_64>();
        let deep = STACK_TOP - STACK_LIMIT + 12;
        assert!(grow_stack(&pt, &mut mem, &mut tlb, &mut frames, deep));
        let t = pt.translate(&mem, deep).expect("mapped");
        assert!(t.flags.contains(PageFlags::WRITABLE | PageFlags::USER));
        let mut word = [1u8; 8];
        mem.read_bytes(t.phys, &mut word);
        assert_eq!(word, [0; 8], "zeroed");
        assert!(
            !grow_stack(&pt, &mut mem, &mut tlb, &mut frames, deep + 8),
            "already mapped"
        );
        for outside in [
            STACK_TOP - STACK_LIMIT - 1,
            STACK_TOP,
            0x1000,
            crate::MMAP_BASE,
        ] {
            assert!(!grow_stack(&pt, &mut mem, &mut tlb, &mut frames, outside));
            assert!(pt.translate(&mem, outside).is_none());
        }
        frames.limit = 0; // out of frames
        assert!(!grow_stack(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            STACK_TOP - 8
        ));
    }

    fn large_regions_use_large_pages<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let base = 0x4000_0000;
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, base, 4 << 20, RW).unwrap();
        for at in [base, base + (2 << 20)] {
            assert_eq!(pt.translate(&mem, at).unwrap().size, PageSize::Large);
        }
        // An unaligned region falls back to small pages.
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x1000, 2 << 20, RW).unwrap();
        assert_eq!(pt.translate(&mem, 0x1000).unwrap().size, PageSize::Small);
    }

    /// A 2 MiB piece still holding a table of 4 KiB entries, all unmapped
    /// (as a split 2 MiB page leaves it, design D1 of `cow-small-pages`),
    /// is mapped with 4 KiB pages; the next piece is a 2 MiB page again.
    fn emptied_small_table_maps_small_pages<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let base = 0x4000_0000;
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, base, 0x1000, RW).unwrap();
        unmap(&pt, &mut mem, &mut tlb, &mut frames, base, 0x1000).unwrap();
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, base, 4 << 20, RW).unwrap();
        assert_eq!(pt.translate(&mem, base).unwrap().size, PageSize::Small);
        assert_eq!(
            pt.translate(&mem, base + (2 << 20)).unwrap().size,
            PageSize::Large
        );
        destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    fn teardown_returns_every_frame<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x20_0000, 6 << 20, RW).unwrap();
        map_anonymous(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            0x7fff_0000_0000,
            0x5000,
            RW,
        )
        .unwrap();
        unmap(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            0x7fff_0000_1000,
            0x1000,
        )
        .unwrap();
        destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    fn memory_starts_zeroed_and_unmap_splits<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let phys = frames.alloc_large().unwrap();
        mem.write_u64(phys + 0x1000, 0xdead); // stale data in a recycled frame
        frames.free(phys, PageSize::Large);
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x20_0000, 2 << 20, RW).unwrap();
        let t = pt.translate(&mem, 0x20_1000).unwrap();
        assert_eq!(mem.read_u64(t.phys), 0);
        // Without a frame for the table, nothing changes.
        let held = frames.outstanding();
        frames.limit = held;
        let part = |pt: &_, mem: &mut _, tlb: &mut _, frames: &mut _| {
            unmap::<F>(pt, mem, tlb, frames, 0x20_1000, 0x1000)
        };
        let refused = part(&pt, &mut mem, &mut tlb, &mut frames);
        assert_eq!(refused, Err(UnmapError::OutOfMemory));
        assert_eq!(pt.translate(&mem, 0x20_1000).unwrap().size, PageSize::Large);
        frames.limit = usize::MAX;
        assert_eq!(part(&pt, &mut mem, &mut tlb, &mut frames), Ok(()));
        for at in (0x20_0000..0x40_0000).step_by(FRAME_SIZE as usize) {
            assert_eq!(pt.translate(&mem, at).is_none(), at == 0x20_1000);
        }
        destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    fn out_of_memory_rolls_back<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let before = frames.outstanding();
        frames.limit = before + 8;
        assert_eq!(
            map_anonymous(
                &pt,
                &mut mem,
                &mut tlb,
                &mut frames,
                0x1000,
                64 * 0x1000,
                RW
            ),
            Err(MapError::OutOfFrames)
        );
        assert!(pt.translate(&mem, 0x1000).is_none());
        // Only intermediate tables may remain (they belong to the hierarchy).
        frames.limit = usize::MAX;
        destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    /// A cell sharing a kernel half (as on x86_64): nothing here reaches it,
    /// and a huge empty range costs one step per empty table entry.
    fn the_kernel_half_is_out_of_reach<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let kernel = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
        let k = frames.alloc().unwrap();
        kernel
            .map(
                &mut mem,
                &mut || frames.alloc(),
                0xffff_8000_0000_0000,
                k,
                PageSize::Small,
                PageFlags::WRITABLE,
            )
            .unwrap();
        pt.share_upper_half(&mut mem, &kernel);
        let before = mem.clone();
        let kaddr = 0xffff_8000_0000_0000;
        assert_eq!(
            unmap(&pt, &mut mem, &mut tlb, &mut frames, kaddr, FRAME_SIZE),
            Err(UnmapError::NotUser)
        );
        assert_eq!(
            protect(&pt, &mut mem, &mut tlb, &mut frames, kaddr, FRAME_SIZE, RW),
            Err(ProtectError::NotMapped(kaddr))
        );
        assert_eq!(
            map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, kaddr, FRAME_SIZE, RW),
            Err(MapError::NonCanonical(kaddr))
        );
        assert_eq!(
            map_anonymous(
                &pt,
                &mut mem,
                &mut tlb,
                &mut frames,
                USER_END,
                FRAME_SIZE,
                RW
            ),
            Err(MapError::NonCanonical(USER_END))
        );
        assert!(mem == before, "nothing changed");
        // The whole user half, almost all of it empty: done at once.
        map_anonymous(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            0x7000_0000,
            0x3000,
            RW,
        )
        .unwrap();
        unmap(&pt, &mut mem, &mut tlb, &mut frames, 0, USER_END).unwrap();
        assert!(pt.translate(&mem, 0x7000_1000).is_none());
    }

    /// A read-only page shared with a fork (code, constants) made writable by
    /// one cell stays shared until written: the write lands in a private
    /// copy, never in the page the other cells still use (spec `isolation`).
    fn protect_never_hands_out_a_shared_page<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let ro = PageFlags::USER;
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x40_0000, 0x1000, ro).unwrap();
        let page = pt.translate(&mem, 0x40_0000).unwrap().phys;
        mem.write_u64(page, 0xc0de);
        let child = pt.fork_lower_half(&mut mem, &mut frames).unwrap();
        protect(
            &child,
            &mut mem,
            &mut tlb,
            &mut frames,
            0x40_0000,
            0x1000,
            RW,
        )
        .unwrap();
        // A write as the kernel makes it: resolve the fault if refused.
        let t = child.translate(&mem, 0x40_0000).unwrap();
        if !t.flags.is_writable() {
            assert_eq!(
                child.resolve_write(&mut mem, &mut frames, &mut tlb, 0x40_0000),
                Ok(true)
            );
        }
        let t = child.translate(&mem, 0x40_0000).unwrap();
        assert!(t.flags.is_writable());
        mem.write_u64(t.phys, 0xbad);
        assert_eq!(mem.read_u64(page), 0xc0de, "the other cell's page");
        assert_eq!(pt.translate(&mem, 0x40_0000).unwrap().phys, page);
        destroy(child, &mut mem, &mut frames);
        destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    macro_rules! both_formats {
        ($($name:ident),*) => {
            mod aarch64 { $(#[test] fn $name() { super::$name::<super::Aarch64>(); })* }
            mod x86_64 { $(#[test] fn $name() { super::$name::<super::X86_64>(); })* }
        };
    }
    fn protect_needs_every_page_mapped<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x1000, 0x3000, RW).unwrap();
        let ro = PageFlags::USER | PageFlags::NO_EXECUTE;
        assert_eq!(
            protect(&pt, &mut mem, &mut tlb, &mut frames, 0x1000, 0x4000, ro),
            Err(ProtectError::NotMapped(0x4000))
        );
        assert!(
            pt.translate(&mem, 0x1000).unwrap().flags.is_writable(),
            "nothing changed"
        );
        protect(&pt, &mut mem, &mut tlb, &mut frames, 0x2000, 0x2000, ro).unwrap();
        assert!(pt.translate(&mem, 0x1000).unwrap().flags.is_writable());
        assert!(!pt.translate(&mem, 0x3fff).unwrap().flags.is_writable());
    }

    /// A page of a write-or-execute range comes zeroed, writing, in 4 KiB,
    /// once; a page outside comes from nowhere (design D5 of `node-jit`).
    fn wx_pages_come_on_first_touch<F: EntryFormat>() {
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        let mut wx = WxRanges::default();
        wx.add(0x40_0000, 0x40_0000 + (4 << 20)).unwrap();
        let before = frames.outstanding();
        assert!(back_wx(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            &wx,
            0x60_0123
        ));
        let t = pt.translate(&mem, 0x60_0123).unwrap();
        assert_eq!(t.size, PageSize::Small);
        assert_eq!(t.flags, WX_WRITING);
        assert_eq!(mem.read_u64(t.phys & !0xfff), 0);
        assert!(
            !back_wx(&pt, &mut mem, &mut tlb, &mut frames, &wx, 0x60_0000),
            "mapped already"
        );
        assert!(!back_wx(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            &wx,
            0x80_0000
        ));
        assert!(pt.translate(&mem, 0x80_0000).is_none());
        frames.limit = frames.outstanding();
        assert!(!back_wx(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            &wx,
            0x40_0000
        ));
        frames.limit = usize::MAX;
        assert!(frames.outstanding() > before);
        destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    /// A CPU that keeps the last-level tables it walked until an address
    /// they map is flushed, as x86_64 and AArch64 CPUs may.
    #[derive(Default)]
    struct WalkCache(std::collections::BTreeMap<u64, u64>);

    impl Tlb for WalkCache {
        fn flush_page(&mut self, virt: u64) {
            self.0.remove(&(virt / LARGE_PAGE_SIZE));
        }
    }

    impl WalkCache {
        /// Where cell code on this CPU reaches `virt`, if it does.
        fn reach<F: EntryFormat>(
            &mut self,
            pt: &PageTable<F>,
            mem: &impl PhysicalMemory,
            virt: u64,
        ) -> Option<u64> {
            let entry =
                |table: u64, level: u32| mem.read_u64(table + (virt >> (12 + 9 * level) & 511) * 8);
            let table = *self.0.entry(virt / LARGE_PAGE_SIZE).or_insert_with(|| {
                (1..=3)
                    .rev()
                    .fold(pt.root(), |table, level| F::address(entry(table, level)))
            });
            let leaf = entry(table, 0);
            F::is_valid(leaf).then(|| F::address(leaf))
        }
    }

    /// Two cells map a page each below a table a fork left them sharing:
    /// the CPU that walked that table reaches each cell's own page, never
    /// the other's (spec `isolation`).
    fn pages_mapped_after_a_fork_are_reached_through_own_tables<F: EntryFormat>() {
        let (parent, mut mem, _, mut frames) = setup::<F>();
        let (old, new) = (0x40_0000, 0x40_1000);
        // Each cell's translations, apart by its address-space tag.
        let (mut of_parent, mut of_child) = (WalkCache::default(), WalkCache::default());
        map_anonymous(
            &parent,
            &mut mem,
            &mut of_parent,
            &mut frames,
            old,
            0x1000,
            RW,
        )
        .unwrap();
        let child = parent.fork_lower_half(&mut mem, &mut frames).unwrap();
        assert!(of_child.reach(&child, &mem, old).is_some());
        map_anonymous(
            &child,
            &mut mem,
            &mut of_child,
            &mut frames,
            new,
            0x1000,
            RW,
        )
        .unwrap();
        map_anonymous(
            &parent,
            &mut mem,
            &mut of_parent,
            &mut frames,
            new,
            0x1000,
            RW,
        )
        .unwrap();
        let own = child.translate(&mem, new).unwrap().phys;
        assert_ne!(own, parent.translate(&mem, new).unwrap().phys);
        assert_eq!(of_child.reach(&child, &mem, new), Some(own));
        destroy(child, &mut mem, &mut frames);
        destroy(parent, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    /// The same for two cells whose stacks grow after the fork.
    fn stacks_grown_after_a_fork_are_reached_through_own_tables<F: EntryFormat>() {
        let (parent, mut mem, mut tlb, mut frames) = setup::<F>();
        let (old, new) = (STACK_TOP - 0x1000, STACK_TOP - 0x2000);
        let mut of_child = WalkCache::default();
        assert!(grow_stack(&parent, &mut mem, &mut tlb, &mut frames, old));
        let child = parent.fork_lower_half(&mut mem, &mut frames).unwrap();
        assert!(of_child.reach(&child, &mem, old).is_some());
        assert!(grow_stack(
            &child,
            &mut mem,
            &mut of_child,
            &mut frames,
            new
        ));
        assert!(grow_stack(&parent, &mut mem, &mut tlb, &mut frames, new));
        let own = child.translate(&mem, new).unwrap().phys;
        assert_ne!(own, parent.translate(&mem, new).unwrap().phys);
        assert_eq!(of_child.reach(&child, &mem, new), Some(own));
        destroy(child, &mut mem, &mut frames);
        destroy(parent, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);
    }

    /// A write refused, or left without a frame, after the tables on its
    /// way became the cell's own leaves no walk of the shared one behind.
    fn refused_writes_leave_no_shared_table_in_use<F: EntryFormat>() {
        for (flags, no_frame) in [(PageFlags::USER, false), (RW, true)] {
            let (parent, mut mem, mut tlb, mut frames) = setup::<F>();
            let at = 0x40_0000;
            map_anonymous(&parent, &mut mem, &mut tlb, &mut frames, at, 0x1000, flags).unwrap();
            let child = parent.fork_lower_half(&mut mem, &mut frames).unwrap();
            let mut of_child = WalkCache::default();
            assert!(of_child.reach(&child, &mem, at).is_some());
            if no_frame {
                frames.limit = frames.outstanding() + 3; // its tables', no more
            }
            let done = child.resolve_write(&mut mem, &mut frames, &mut of_child, at);
            assert_ne!(done, Ok(true));
            frames.limit = usize::MAX;
            // The other cell, alone with the table it shared, maps below it.
            map_anonymous(
                &parent,
                &mut mem,
                &mut tlb,
                &mut frames,
                at + 0x1000,
                0x1000,
                RW,
            )
            .unwrap();
            assert_eq!(of_child.reach(&child, &mem, at + 0x1000), None);
            destroy(child, &mut mem, &mut frames);
            destroy(parent, &mut mem, &mut frames);
            assert_eq!(frames.outstanding(), 0);
        }
    }

    both_formats!(
        pages_mapped_after_a_fork_are_reached_through_own_tables,
        stacks_grown_after_a_fork_are_reached_through_own_tables,
        refused_writes_leave_no_shared_table_in_use,
        the_kernel_half_is_out_of_reach,
        protect_never_hands_out_a_shared_page,
        protect_needs_every_page_mapped,
        large_regions_use_large_pages,
        emptied_small_table_maps_small_pages,
        teardown_returns_every_frame,
        memory_starts_zeroed_and_unmap_splits,
        out_of_memory_rolls_back,
        wx_pages_come_on_first_touch
    );

    #[test]
    fn wx_ranges_merge_split_and_stay_bounded() {
        const P: u64 = FRAME_SIZE;
        let mut wx = WxRanges::default();
        wx.add(10 * P, 20 * P).unwrap();
        wx.add(30 * P, 40 * P).unwrap();
        wx.add(20 * P, 25 * P).unwrap(); // touching: merged
        assert_eq!(wx.ranges(), &[(10 * P, 25 * P), (30 * P, 40 * P)]);
        wx.add(24 * P, 31 * P).unwrap(); // overlapping both
        assert_eq!(wx.ranges(), &[(10 * P, 40 * P)]);
        wx.remove(15 * P, 16 * P).unwrap(); // a hole in the middle
        assert_eq!(wx.ranges(), &[(10 * P, 15 * P), (16 * P, 40 * P)]);
        assert!(wx.contains(15 * P - 1) && !wx.contains(15 * P) && wx.contains(16 * P));
        wx.remove(0, 12 * P).unwrap();
        wx.remove(39 * P, 50 * P).unwrap();
        assert_eq!(wx.ranges(), &[(12 * P, 15 * P), (16 * P, 39 * P)]);
        wx.remove(0, 100 * P).unwrap();
        assert_eq!(wx, WxRanges::default());
        // At the bound: one more range, or a split, is refused unchanged.
        for i in 0..MAX_WX_RANGES as u64 {
            wx.add(4 * i * P, (4 * i + 2) * P).unwrap();
        }
        let full = wx.clone();
        assert_eq!(wx.add(1000 * P, 1001 * P), Err(TooManyRanges));
        assert_eq!(wx, full, "unchanged");
        wx.add(4 * P, 6 * P).unwrap(); // already there: no new range
        wx.add(2 * P, 4 * P).unwrap(); // joins two: one fewer
        assert_eq!(wx.ranges().len(), MAX_WX_RANGES - 1);
        let mut trimmed = full;
        trimmed.remove(0, P).unwrap(); // trims a range: as many
        assert_eq!(trimmed.ranges().len(), MAX_WX_RANGES);
        // Splitting one range in two at the bound is refused unchanged.
        let mut wide = WxRanges::default();
        wide.add(0, 8 * P).unwrap();
        for i in 1..MAX_WX_RANGES as u64 {
            wide.add(100 * P + 4 * i * P, 100 * P + (4 * i + 2) * P)
                .unwrap();
        }
        let before = wide.clone();
        assert_eq!(wide.remove(2 * P, 3 * P), Err(TooManyRanges));
        assert_eq!(wide, before);
        assert!(wide.add(0, 0).is_ok() && wide == before, "empty");
    }

    #[test]
    fn wx_ranges_from_outside_are_checked() {
        const P: u64 = FRAME_SIZE;
        const S: u64 = USER_START;
        let ok = |r: &[(u64, u64)]| WxRanges::from_ranges(r.to_vec()).is_some();
        assert!(ok(&[]) && ok(&[(S, S + P), (S + 2 * P, S + 3 * P)]));
        assert!(!ok(&[(S, S)]), "empty");
        assert!(!ok(&[(S + 1, S + P)]), "unaligned");
        assert!(!ok(&[(S, S + P), (S + P, S + 2 * P)]), "touching");
        assert!(!ok(&[(S + 2 * P, S + 3 * P), (S, S + P)]), "out of order");
        assert!(!ok(&[(S, USER_END + P)]), "past the cell");
        assert!(!ok(&[(S - P, S + P)]), "below the cell");
        assert!(
            !ok(&[(crate::KV_BASE - P, crate::KV_BASE + P)]),
            "the KV range"
        );
        let many: Vec<_> = (0..=MAX_WX_RANGES as u64)
            .map(|i| (S + 2 * i * P, S + (2 * i + 1) * P))
            .collect();
        assert!(!ok(&many), "too many");
        assert!(ok(&many[..MAX_WX_RANGES]));
    }

    /// Where [`parts_model`] works: 4 MiB.
    const AT: u64 = 0x4000_0000_0000;
    const PAGES: u64 = 1024;
    const RO: PageFlags = PageFlags::USER.union(PageFlags::NO_EXECUTE);
    const RX: PageFlags = PageFlags::USER;

    #[derive(Debug, Clone)]
    enum PartOp {
        /// Fresh memory over what is there, as `MAP_FIXED`.
        Map(usize, u64, u64),
        Protect(usize, u64, u64, usize),
        Unmap(usize, u64, u64),
        /// Writes in this many pages from one on, every third.
        Write(usize, u64, u64, u64),
        Fork(usize),
        End(usize),
        /// Whether a 2 MiB block is free.
        NoLarge(bool),
    }

    fn part_op() -> impl proptest::strategy::Strategy<Value = PartOp> {
        use proptest::prelude::*;
        // Anywhere, or on the edge of a 2 MiB page.
        let from = || prop_oneof![0..PAGES, Just(0), Just(512)];
        let len = || prop_oneof![1..8u64, 1..PAGES, Just(512)];
        prop_oneof![
            2 => (0..3usize, from(), len()).prop_map(|(c, i, n)| PartOp::Map(c, i, n)),
            4 => (0..3usize, from(), len(), 0..3usize)
                .prop_map(|(c, i, n, p)| PartOp::Protect(c, i, n, p)),
            3 => (0..3usize, from(), len()).prop_map(|(c, i, n)| PartOp::Unmap(c, i, n)),
            6 => (0..3usize, from(), 1..30u64, 1..1000u64)
                .prop_map(|(c, i, n, v)| PartOp::Write(c, i, n, v)),
            2 => (0..3usize).prop_map(PartOp::Fork),
            1 => (0..3usize).prop_map(PartOp::End),
            1 => any::<bool>().prop_map(PartOp::NoLarge),
        ]
    }

    /// Random mappings, permissions, writes and forks of parts of 2 MiB
    /// pages, against a model of 4 KiB pages: after each, every page of every
    /// cell has the bytes and the permissions the model says, is never
    /// writable and executable, and what is unmapped is a hole; at the end
    /// every frame is back (change `add-bun-workload`).
    fn parts_model<F: EntryFormat>(ops: &[PartOp]) {
        const PERMISSIONS: [PageFlags; 3] = [RW, RO, RX];
        type Model = std::collections::BTreeMap<u64, (u64, usize)>;
        let (pt, mut mem, mut tlb, mut frames) = setup::<F>();
        map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, AT, 4 << 20, RW).unwrap();
        let mut cells = vec![(pt, (0..PAGES).map(|i| (i, (0, 0))).collect::<Model>())];
        for op in ops {
            let count = cells.len();
            match *op {
                PartOp::Map(c, i, n) if c < count => {
                    let (pt, model) = &mut cells[c];
                    let n = n.min(PAGES - i);
                    let (at, len) = (AT + i * FRAME_SIZE, n * FRAME_SIZE);
                    unmap(pt, &mut mem, &mut tlb, &mut frames, at, len).unwrap();
                    map_anonymous(pt, &mut mem, &mut tlb, &mut frames, at, len, RW).unwrap();
                    model.extend((i..i + n).map(|i| (i, (0, 0))));
                }
                PartOp::Protect(c, i, n, p) if c < count => {
                    let (pt, model) = &mut cells[c];
                    let n = n.min(PAGES - i);
                    let (at, len) = (AT + i * FRAME_SIZE, n * FRAME_SIZE);
                    let flags = PERMISSIONS[p];
                    let done = protect(pt, &mut mem, &mut tlb, &mut frames, at, len, flags);
                    let hole = (i..i + n).find(|i| !model.contains_key(i));
                    match hole {
                        Some(i) => {
                            let hole = ProtectError::NotMapped(AT + i * FRAME_SIZE);
                            assert_eq!(done, Err(hole));
                        }
                        None => {
                            assert_eq!(done, Ok(()));
                            (i..i + n).for_each(|i| model.get_mut(&i).unwrap().1 = p);
                        }
                    }
                }
                PartOp::Unmap(c, i, n) if c < count => {
                    let (pt, model) = &mut cells[c];
                    let n = n.min(PAGES - i);
                    let (at, len) = (AT + i * FRAME_SIZE, n * FRAME_SIZE);
                    unmap(pt, &mut mem, &mut tlb, &mut frames, at, len).unwrap();
                    model.retain(|&j, _| !(i..i + n).contains(&j));
                }
                PartOp::Write(c, i, n, v) if c < count => {
                    let (pt, model) = &mut cells[c];
                    for i in (i..PAGES).step_by(3).take(n as usize) {
                        let at = AT + i * FRAME_SIZE;
                        let done = pt.resolve_write(&mut mem, &mut frames, &mut tlb, at);
                        let page = model.get_mut(&i).filter(|p| p.1 == 0);
                        assert_eq!(done, Ok(page.is_some()), "{op:?}, page {i}");
                        if let Some(page) = page {
                            page.0 = v;
                            let t = pt.translate(&mem, at).unwrap();
                            assert!(t.flags.is_writable());
                            assert!(!frames.is_shared(t.phys, PageSize::Small));
                            mem.write_u64(t.phys, v);
                        }
                    }
                }
                PartOp::Fork(c) if c < count && count < 3 => {
                    let child = cells[c].0.fork_lower_half(&mut mem, &mut frames).unwrap();
                    let model = cells[c].1.clone();
                    cells.push((child, model));
                }
                PartOp::End(c) if c < count && count > 1 => {
                    destroy(cells.remove(c).0, &mut mem, &mut frames);
                }
                PartOp::NoLarge(none) => frames.no_large = none,
                _ => {}
            }
            for (pt, model) in &cells {
                for i in 0..PAGES {
                    let at = AT + i * FRAME_SIZE;
                    let found = pt.leaf_or_hole(&mem, false, at).ok().map(|(_, flags)| {
                        let writes =
                            flags.is_writable() || flags.contains(PageFlags::COPY_ON_WRITE);
                        let p = match (writes, flags.is_executable()) {
                            (true, false) => 0,
                            (false, false) => 1,
                            (false, true) => 2,
                            _ => panic!("page {i} writable and executable after {op:?}"),
                        };
                        (mem.read_u64(pt.translate(&mem, at).unwrap().phys), p)
                    });
                    assert_eq!(found.as_ref(), model.get(&i), "page {i} after {op:?}");
                }
            }
        }
        for (pt, _) in cells {
            destroy(pt, &mut mem, &mut frames);
        }
        assert_eq!(frames.outstanding(), 0);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

        #[test]
        fn parts_of_large_pages_aarch64(ops in proptest::collection::vec(part_op(), 1..40)) {
            parts_model::<Aarch64>(&ops);
        }

        #[test]
        fn parts_of_large_pages_x86_64(ops in proptest::collection::vec(part_op(), 1..40)) {
            parts_model::<X86_64>(&ops);
        }
    }
}
