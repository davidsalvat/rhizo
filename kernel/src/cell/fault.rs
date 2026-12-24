//! Page faults of cell code: copy-on-write, lazy resume, the stack,
//! and pages that are written or executed in turn (W^X).

use super::*;

/// The TLB as a cell sees it: [`CpuTlb`], noting that the cell's
/// translations shrank, and keeping the other CPUs that run the cell's
/// code out of it until the change is complete (design D7 of
/// `add-parallel-threads`).
pub(super) struct CellTlb<'a> {
    pub(super) shrank: bool,
    /// The gang this CPU runs, and the CPU's number.
    gang: Option<(&'a Gang, usize)>,
}

impl<'a> CellTlb<'a> {
    pub(super) fn new(gang: Option<(&'a Gang, usize)>) -> Self {
        Self {
            shrank: false,
            gang,
        }
    }
}

impl Tlb for CellTlb<'_> {
    fn flush_page(&mut self, virt: u64) {
        if let Some((gang, cpu)) = self.gang {
            gang.hold_others(cpu);
        }
        CpuTlb.flush_page(virt);
        self.shrank = true;
    }

    fn flush_pages(&mut self, virt: u64, count: u64) {
        if let Some((gang, cpu)) = self.gang {
            gang.hold_others(cpu);
        }
        for i in 0..count {
            CpuTlb.flush_page(virt + i * FRAME_SIZE);
        }
        self.shrank = true;
    }
}

/// The pager of system calls: a lazily resumed cell's pending pages, and
/// copy-on-write pages shared after a fork (resolved through the TLB given).
pub(super) struct CellPager<'a, 'g>(
    pub(super) &'a mut OnDemand,
    pub(super) &'a mut CellTlb<'g>,
    pub(super) &'a Meter,
);

impl Pager<Format, DirectMap> for CellPager<'_, '_> {
    fn page_in(
        &mut self,
        pt: &PageTable<Format>,
        _: &mut DirectMap,
        addr: u64,
        write: bool,
    ) -> Paged {
        if self
            .0
            .lazy
            .as_mut()
            .is_some_and(|lazy| lazy.page_in(pt, self.2, addr))
            || (write && resolve_write(pt, self.1, self.2, addr))
        {
            return Paged::Done;
        }
        if let Some(size) = self.0.owed(addr) {
            return Paged::NoMemory(size);
        }
        match grow_stack(pt, self.1, &mut cell_frames(self.2), addr)
            || wx_page_in(&self.0.wx, self.1, self.2, pt, addr, write)
        {
            true => Paged::Done,
            false => Paged::Nothing,
        }
    }

    fn discard(&mut self, addr: u64, len: u64) {
        if let Some(lazy) = self.0.lazy.as_mut() {
            lazy.unmapped(self.2, addr, len);
        }
    }

    fn has_pending(&self) -> bool {
        self.0.lazy.is_some()
    }

    fn wx(&mut self) -> Option<&mut WxRanges> {
        Some(&mut self.0.wx)
    }
}

/// A system call's access to a page of write-or-execute memory (design D5
/// of `node-jit`): a write to a running page makes it writing, and a page
/// of the ranges not mapped yet is backed. Out of line and cold: a cell
/// without such memory never comes here but on a real fault.
#[cold]
#[inline(never)]
fn wx_page_in(
    wx: &WxRanges,
    tlb: &mut CellTlb<'_>,
    meter: &Meter,
    pt: &PageTable<Format>,
    addr: u64,
    write: bool,
) -> bool {
    if write && resolve_write_wx(pt, tlb, meter, addr) {
        return true;
    }
    let (mem, frames) = (&mut DirectMap, &mut cell_frames(meter));
    may_take(meter, FRAME_SIZE) && space::back_wx(pt, mem, tlb, frames, wx, addr)
}

/// The instruction at `pc` in the cell with tables `pt`, if it is mapped
/// (for the faults the kernel answers by emulating the instruction).
pub(super) fn instruction(pt: &PageTable<Format>, pc: u64) -> Option<u32> {
    let mut word = [0; 4];
    rhizo_cell::memory::copy_from(pt, &DirectMap, pc, &mut word).ok()?;
    Some(u32::from_le_bytes(word))
}

/// Grows the stack of the cell with tables `pt` to cover `addr` (design D5
/// of `add-cpython`), if memory allows. Its tables may be shared with a
/// fork's: callers hold [`SHARING`] when the cell shares (design D3 of
/// `lazy-cell-stack`), and `tlb` flushes those it replaced.
pub(super) fn grow_stack(
    pt: &PageTable<Format>,
    tlb: &mut CellTlb<'_>,
    frames: &mut impl Frames,
    addr: u64,
) -> bool {
    let _p = cost::scope(Part::Fault);
    let room = frames
        .metered()
        .is_some_and(|(used, limit)| limit < Quota::NONE.frames() && used < limit);
    (room || cells_may_take(FRAME_SIZE)) && space::grow_stack(pt, &mut DirectMap, tlb, frames, addr)
}

/// [`grow_stack`] of `live`, run alone or by a CPU of its gang, unless the
/// page at `addr` is still owed by its snapshot. Out of line: in the
/// slice's loop, its call would cost every fault registers.
#[cold]
#[inline(never)]
pub(super) fn grow_live(
    live: &Live,
    pt: &PageTable<Format>,
    gang: Option<(&Gang, usize)>,
    addr: u64,
) -> bool {
    live.demand.owed(addr).is_none()
        && sharing(live.shares, || {
            let frames = &mut cell_frames(&live.frames);
            grow_stack(pt, &mut CellTlb::new(gang), frames, addr)
        })
}

/// The frames of a write to a shared page. A copy replaces the cell's
/// reference to a frame or table it was charged for by its own, so the
/// meter stays as it is (design D1 of `add-cell-quotas`), but nobody was
/// charged for a page of the page cache: its copy counts for the cell, and
/// is refused at the cell's limit.
struct CopyFrames<'a> {
    meter: &'a Meter,
    pt: &'a PageTable<Format>,
    /// The address written.
    addr: u64,
}

impl CopyFrames<'_> {
    /// Frames for a copy of `size`: for a cell without a memory limit, under
    /// the rule for such cells by what it copied, whatever else it holds.
    #[inline(always)]
    fn copy(&mut self, size: PageSize) -> Option<u64> {
        let copied = match self.meter.limit() < Quota::NONE.frames() {
            true => 0,
            false => self.meter.copied() + size.bytes() / FRAME_SIZE,
        };
        let phys = KernelFrames.alloc_unlimited(size, copied)?;
        self.meter.set_copied(copied);
        Some(phys)
    }

    /// Whether the page written is the page cache's.
    #[cold]
    #[inline(never)]
    fn copies_kept(&self) -> bool {
        self.pt
            .translate(&DirectMap, self.addr)
            .is_some_and(|t| is_kept(t.phys))
    }
}

impl Frames for CopyFrames<'_> {
    #[inline(always)]
    fn alloc(&mut self) -> Option<u64> {
        if self.meter.is_full() && self.copies_kept() {
            return None;
        }
        self.copy(PageSize::Small)
    }

    #[inline(always)]
    fn alloc_large(&mut self) -> Option<u64> {
        self.copy(PageSize::Large)
    }

    #[inline(always)]
    fn free(&mut self, phys: u64, size: PageSize) {
        let meter = self.meter;
        KernelFrames.release(phys, size, |freed| {
            if freed.is_none() {
                meter.set_used(meter.used() + 1);
            }
            // The copy of a page the kernel keeps counts there instead.
            let less = freed.unwrap_or(1);
            meter.set_copied(meter.copied().saturating_sub(less));
        });
    }

    fn free_run(&mut self, phys: u64, count: u64) {
        let meter = self.meter;
        KernelFrames.release_run(phys, count, |counted, freed| {
            let kept = count - counted;
            meter.set_used(meter.used() + kept);
            meter.set_copied(meter.copied().saturating_sub(kept + freed));
        });
    }

    #[inline(always)]
    fn share(&mut self, phys: u64, size: PageSize) {
        KernelFrames.share(phys, size);
    }

    #[inline(always)]
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        KernelFrames.is_shared(phys, size)
    }

    #[inline(always)]
    fn split(&mut self, phys: u64) -> bool {
        KernelFrames.split(phys)
    }
}

/// Resolves a write refused because the page is shared (copy-on-write).
///
/// `meter` counts only the copies of the page cache's pages
/// ([`CopyFrames`]).
pub(super) fn resolve_write(
    pt: &PageTable<Format>,
    tlb: &mut CellTlb<'_>,
    meter: &Meter,
    addr: u64,
) -> bool {
    let _p = cost::scope(Part::Cow);
    let shrank = core::mem::replace(&mut tlb.shrank, false);
    let mut frames = CopyFrames { meter, pt, addr };
    let resolved = pt.resolve_write(&mut DirectMap, &mut frames, tlb, addr) == Ok(true)
        || copy_set_aside(pt, tlb, meter, addr);
    // A copied page was flushed between its two entries: once is enough.
    if resolved && !tlb.shrank {
        tlb.flush_page(addr);
    }
    tlb.shrank |= shrank;
    resolved
}

/// [`resolve_write`] again, when it may have found no frame: a copy of a page of the
/// page cache counts for the cell, so one with a memory limit has a frame
/// set aside for it. The tables on the way do not count: they are made the
/// cell's own first, without that memory.
#[cold]
#[inline(never)]
fn copy_set_aside(pt: &PageTable<Format>, tlb: &mut CellTlb<'_>, meter: &Meter, addr: u64) -> bool {
    meter.limit() < Quota::NONE.frames()
        && CopyFrames { meter, pt, addr }.copies_kept()
        && pt
            .unshare_path(&mut DirectMap, &mut KernelFrames, tlb, addr)
            .is_ok()
        && pt.resolve_write(&mut DirectMap, &mut cell_frames(meter), tlb, addr) == Ok(true)
}

/// Makes the running write-or-execute page holding `addr` writing for a
/// write (design D3 of `node-jit`), copying a frame still shared, its old
/// translation flushed through `tlb`. Metered as [`resolve_write`].
#[cold]
#[inline(never)]
pub(super) fn resolve_write_wx(
    pt: &PageTable<Format>,
    tlb: &mut CellTlb<'_>,
    meter: &Meter,
    addr: u64,
) -> bool {
    let _p = cost::scope(Part::Fault);
    let resolved = pt.resolve_write_wx(
        &mut DirectMap,
        &mut CopyFrames { meter, pt, addr },
        tlb,
        addr,
    ) == Ok(true);
    if resolved {
        tlb.flush_page(addr);
    }
    resolved
}

/// Backs the page of `live`'s write-or-execute ranges holding `addr` with
/// a zeroed page, writing, if it is not mapped and memory and the cell's
/// quota allow (design D5 of `node-jit`).
pub(super) fn back_wx(
    live: &Live,
    pt: &PageTable<Format>,
    tlb: &mut CellTlb<'_>,
    addr: u64,
) -> bool {
    let _p = cost::scope(Part::Fault);
    let (mem, frames) = (&mut DirectMap, &mut cell_frames(&live.frames));
    let wx = &live.demand.wx;
    wx.contains(addr)
        && live.demand.owed(addr).is_none()
        && may_take(&live.frames, FRAME_SIZE)
        && sharing(live.shares, || {
            space::back_wx(pt, mem, tlb, frames, wx, addr)
        })
}

/// A fault of `live`'s code on `cpu`, run alone, resolved for its
/// write-or-execute memory (design D3 and D5 of `node-jit`): a page of a
/// range backed, a writing page made running, or a running page made
/// writing (unless the instruction writes the page it runs from). Only
/// faults no other path resolved come here: the cell loop is unchanged.
#[cold]
#[inline(never)]
pub(super) fn wx_fault(
    live: &mut Live,
    pt: &PageTable<Format>,
    cpu: usize,
    fault: &UserFault,
) -> bool {
    let mut tlb = CellTlb::new(None);
    let pc = live.cell.regs().pc;
    let resolved = fault
        .missing_page()
        .is_some_and(|addr| back_wx(live, pt, &mut tlb, addr))
        || fault
            .exec_denied()
            .is_some_and(|addr| sharing(live.shares, || resolve_exec(pt, &mut tlb, addr)))
        || fault.write_denied().is_some_and(|addr| {
            !writes_own_code(pt, pc, addr)
                && sharing(live.shares, || {
                    resolve_write_wx(pt, &mut tlb, &live.frames, addr)
                })
        });
    // Whatever came of it: a stack that could not grow, or a write refused
    // as copy-on-write, may have replaced a table before it came here.
    live.clean = flushed_by_kernel_on(cpu);
    resolved
}

/// Makes the write-or-execute page holding `addr`, writing, running for an
/// instruction fetch (design D3 of `node-jit`): read-only and executable,
/// its old translation flushed through `tlb` from every CPU that may hold
/// it, then (on AArch64) its contents made visible to instruction fetches.
/// Returns `false` for any other page.
pub(super) fn resolve_exec(pt: &PageTable<Format>, tlb: &mut CellTlb<'_>, addr: u64) -> bool {
    let _p = cost::scope(Part::Fault);
    let resolved = pt.resolve_exec(&mut DirectMap, &mut KernelFrames, addr) == Ok(true);
    tlb.flush_page(addr);
    if !resolved {
        return false;
    }
    if let Some(t) = pt.translate(&DirectMap, addr) {
        let size = t.size.bytes();
        user::sync_code(DirectMap::virt(t.phys & !(size - 1)), size);
    }
    prof::add(Count::WxFlips, 1);
    true
}

/// Whether a write fault at `addr` from the instruction at `pc` writes the
/// running write-or-execute page it runs from: no change of state lets it
/// complete, so it is a fault (spec `linux-abi`, design D3 of `node-jit`).
pub(super) fn writes_own_code(pt: &PageTable<Format>, pc: u64, addr: u64) -> bool {
    pc >> 12 == addr >> 12
        && pt
            .translate(&DirectMap, addr)
            .is_some_and(|t| t.flags.contains(PageFlags::WRITE_OR_EXEC) && t.flags.is_executable())
}
