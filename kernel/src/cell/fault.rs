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

    /// The parts of a group: the other CPUs held once.
    fn flush_some(&mut self, virt: u64, parts: u8) {
        if let Some((gang, cpu)) = self.gang {
            gang.hold_others(cpu);
        }
        CpuTlb.flush_some(virt, parts);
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

    #[inline(always)]
    fn discard(&mut self, addr: u64, len: u64) {
        if let Some(lazy) = self.0.lazy.as_mut() {
            lazy.unmapped(self.2, addr, len);
        }
    }

    fn has_pending(&self) -> bool {
        self.0.lazy.is_some()
    }

    fn is_pending(&self, addr: u64) -> bool {
        self.0.owed(addr).is_some()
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
    may_take_page(meter) && space::back_wx(pt, mem, tlb, frames, wx, addr)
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
    let limited = (frames.metered()).is_some_and(|(_, limit)| limit < Quota::NONE.frames());
    (limited || cells_may_take(FRAME_SIZE))
        && space::grow_stack(pt, &mut DirectMap, tlb, frames, addr)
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

/// The frames of a write fault. A copy replaces the cell's reference to a
/// frame or table it was charged for by its own, so the meter stays as it
/// is (design D1 of `add-cell-quotas`), but nobody was charged for a page
/// of the page cache: its copy counts for the cell, and is refused at the
/// cell's limit. The table that splits a 2 MiB page replaces nothing: it
/// counts for the cell as any table it holds (design D1 of
/// `smaller-diffs`), and is credited when given back.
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
        let phys = KernelFrames
            .alloc_unlimited(size, copied)
            .or_else(|| self.beside_queues(size))?;
        self.meter.set_copied(copied);
        Some(phys)
    }

    /// For a cell with a memory limit, a frame out of what is set aside: a
    /// queue that filled is both taken and there, which is no reason to
    /// refuse the copy.
    #[cold]
    #[inline(never)]
    fn beside_queues(&self, size: PageSize) -> Option<u64> {
        let limited = self.meter.limit() < Quota::NONE.frames();
        (limited && size == PageSize::Small)
            .then(|| cell_frames(&Meter::new(0, 1)).alloc())
            .flatten()
    }

    /// Whether nobody counts the page written: the page cache's, or one a
    /// template keeps.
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
        if self.meter.lacks(LARGE_PAGE_SIZE / FRAME_SIZE) && self.copies_kept() {
            return None;
        }
        self.copy(PageSize::Large)
    }

    /// Not where each has to be asked of a limit ([`copy_set_aside`] does).
    fn copies_parts(&self) -> bool {
        !(self.meter.is_limited() && self.copies_kept())
    }

    /// A part of a group (design D4 of `cow-groups`): counted as a copy
    /// is, but only above the low mark, and never one the meter's limit
    /// would refuse a copy of; nothing dropped, nothing waited for. Those of
    /// a group are counted together, once they are mapped.
    #[inline(always)]
    fn alloc_spare(&mut self, _of: u64) -> Option<u64> {
        if self.meter.lacks(rhizo_mm::cow::GROUP) {
            return None;
        }
        let copied = match self.meter.limit() < Quota::NONE.frames() {
            true => 0,
            false => self.meter.copied() + 1,
        };
        let phys = memory::alloc_spare(copied)?;
        self.meter.set_copied(copied);
        Some(phys)
    }

    /// A 4 KiB frame given back here is a table ([`alloc_table`]), which
    /// the cell was charged for; anything else replaced a reference.
    ///
    /// [`alloc_table`]: Frames::alloc_table
    #[inline(always)]
    fn free(&mut self, phys: u64, size: PageSize) {
        match size {
            PageSize::Small => cell_frames(self.meter).free(phys, size),
            _ => self.free_copied(phys, size),
        }
    }

    #[inline(always)]
    fn free_copied(&mut self, phys: u64, size: PageSize) {
        let meter = self.meter;
        KernelFrames.release(phys, size, |freed| {
            if freed.is_none() {
                meter.set_used(meter.used() + size.bytes() / FRAME_SIZE);
            }
            // The copy of a page nobody counts is one more copied all the
            // same: what a cell without a limit may still copy goes by it.
            let less = freed.unwrap_or(0);
            meter.set_copied(meter.copied().saturating_sub(less));
        });
    }

    fn undo_copy(&mut self, _of: u64, copy: u64) {
        self.free_copied(copy, PageSize::Small);
    }

    /// Counted as the cell's meter counts it.
    fn alloc_table(&mut self, page: u64) -> Option<u64> {
        cell_frames(self.meter).alloc_table(page)
    }

    fn free_table(&mut self, page: u64, table: u64) {
        cell_frames(self.meter).free_table(page, table);
    }

    fn free_run(&mut self, phys: u64, count: u64) {
        let meter = self.meter;
        KernelFrames.release_run(phys, count, |counted, freed| {
            let kept = count - counted;
            meter.set_used(meter.used() + kept);
            meter.set_copied(meter.copied().saturating_sub(freed));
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

    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        KernelFrames.is_shared_run(phys, count)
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
    let resolved = match meter.is_family() {
        true => write_in_family(pt, tlb, meter, addr),
        false => {
            pt.resolve_write(&mut DirectMap, &mut frames, tlb, addr) == Ok(true)
                || copy_set_aside(pt, tlb, meter, addr)
        }
    };
    // A copied page was flushed between its two entries: once is enough.
    if resolved && !tlb.shrank {
        tlb.flush_page(addr);
    }
    tlb.shrank |= shrank;
    resolved
}

/// [`resolve_write`] for a cell of a family of forks: its copies come out of
/// the family's pot (design D2 of `count-inherited-memory`).
#[cold]
#[inline(never)]
fn write_in_family(
    pt: &PageTable<Format>,
    tlb: &mut CellTlb<'_>,
    meter: &Meter,
    addr: u64,
) -> bool {
    pt.resolve_write(&mut DirectMap, &mut cell_frames(meter), tlb, addr) == Ok(true)
}

/// [`resolve_write`] again, when it may have found no frame: a copy of a page
/// nobody counts, and of such tables on its way, counts for the cell, so one
/// with a memory limit has the frames set aside for it.
#[cold]
#[inline(never)]
fn copy_set_aside(pt: &PageTable<Format>, tlb: &mut CellTlb<'_>, meter: &Meter, addr: u64) -> bool {
    meter.limit() < Quota::NONE.frames()
        && CopyFrames { meter, pt, addr }.copies_kept()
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
    let mem = &mut DirectMap;
    let resolved = match meter.is_family() {
        true => pt.resolve_write_wx(mem, &mut cell_frames(meter), tlb, addr),
        false => pt.resolve_write_wx(mem, &mut CopyFrames { meter, pt, addr }, tlb, addr),
    } == Ok(true);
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
        && may_take_page(&live.frames)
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
        || fault.exec_denied().is_some_and(|addr| {
            sharing(live.shares, || {
                resolve_exec(pt, &mut tlb, &live.frames, addr)
            })
        })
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

/// Asks once more for the page of `fault`, about to end `live`, and leaves in
/// [`Live::short`] why it gets none, if that is for want of memory. `true`
/// if it got it: others gave memory back meanwhile, and the cell goes on.
///
/// `true` never sends the cell back to the same fault: each way below says so
/// only once the very page of the fault is there for the instruction. A
/// missing page is mapped at its address (from the snapshot, on the stack, in
/// a write-or-execute range), and the write that was denied finds its page
/// writable, its old translation flushed. The one instruction that could undo
/// it, one that writes the running page it lies in, is not tried.
#[cold]
#[inline(never)]
pub(super) fn last_try(
    live: &mut Live,
    pt: &PageTable<Format>,
    gang: Option<(&Gang, usize)>,
    fault: &UserFault,
) -> bool {
    let _ = memory::refused(); // of an earlier call
    let mut tlb = CellTlb::new(gang);
    let got = if let Some(addr) = fault.missing_page() {
        // Elsewhere it has no page to get.
        let stack = rhizo_cell::STACK_TOP - rhizo_cell::STACK_LIMIT..rhizo_cell::STACK_TOP;
        (live.demand.owed(addr).is_some() || live.demand.wx.contains(addr) || stack.contains(&addr))
            && (live
                .demand
                .lazy
                .as_mut()
                .is_some_and(|l| l.page_in(pt, &live.frames, addr))
                || grow_live(live, pt, gang, addr)
                || back_wx(live, pt, &mut tlb, addr))
    } else if let Some(addr) = fault.write_denied()
        && !writes_own_code(pt, live.cell.regs().pc, addr)
    {
        sharing(live.shares, || {
            resolve_write(pt, &mut tlb, &live.frames, addr)
                || resolve_write_wx(pt, &mut tlb, &live.frames, addr)
        })
    } else {
        false
    };
    if live.demand.lazy.as_ref().is_some_and(|l| l.left == 0) {
        live.demand.lazy = None; // fully restored: drop the snapshot
    }
    if !got {
        live.short = short(&live.frames);
    }
    got
}

/// Why the cell of `meter` was just refused memory on this CPU, if it was.
pub(super) fn short(meter: &Meter) -> Option<Short> {
    let mib = |frames: u64| u16::try_from(frames / (1 << 8)).unwrap_or(u16::MAX);
    memory::refused().map(|by| Short {
        by,
        held: mib(meter.used()),
        copied: mib(meter.copied()),
        limit: mib(meter.limit()),
    })
}

/// Makes the write-or-execute page holding `addr`, writing, running for an
/// instruction fetch (design D3 of `node-jit`): read-only and executable,
/// its old translation flushed through `tlb` from every CPU that may hold
/// it, then (on AArch64) its contents made visible to instruction fetches.
/// Returns `false` for any other page.
/// `meter` counts the tables it copies if the cell is of a family of forks.
pub(super) fn resolve_exec(
    pt: &PageTable<Format>,
    tlb: &mut CellTlb<'_>,
    meter: &Meter,
    addr: u64,
) -> bool {
    let _p = cost::scope(Part::Fault);
    let resolved = match meter.is_family() {
        true => pt.resolve_exec(&mut DirectMap, &mut cell_frames(meter), addr),
        false => pt.resolve_exec(&mut DirectMap, &mut KernelFrames, addr),
    } == Ok(true);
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

#[cfg(feature = "ktest")]
use rhizo_cell::MMAP_BASE;

/// Design D4 of `cow-groups`: a forked 2 MiB page's second write in its
/// split table copies the shared parts of its group while memory is above
/// the low mark, and only the part written below it or with the cell at
/// its limit; each write resolves, and the parts left shared read the
/// template's bytes.
#[cfg(feature = "ktest")]
pub fn groups_stop_at_the_low_mark() {
    use rhizo_hal::PhysicalMemory;
    let write = |pt: &PageTable<Format>, meter: &Meter, at: u64| {
        assert!(
            resolve_write(pt, &mut CellTlb::new(None), meter, at),
            "{at:#x}"
        );
    };
    let template = Meter::new(0, Quota::NONE.frames());
    for case in ["room", "low", "limit"] {
        let pt = {
            let frames = &mut cell_frames(&template);
            let pt =
                PageTable::<Format>::new(&mut DirectMap, &mut || frames.alloc()).expect("a root");
            let page = frames.alloc_large().expect("a 2 MiB page");
            for i in 0..LARGE_PAGE_SIZE / FRAME_SIZE {
                DirectMap.write_u64(page + i * FRAME_SIZE, i + 1);
            }
            let flags = PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::WRITABLE;
            pt.map(
                &mut DirectMap,
                &mut || frames.alloc(),
                MMAP_BASE,
                page,
                PageSize::Large,
                flags,
            )
            .expect("mapped");
            pt
        };
        let meter = Meter::new(0, Quota::NONE.frames());
        let child = pt
            .fork_lower_half(&mut DirectMap, &mut cell_frames(&meter))
            .expect("forked");
        write(&child, &meter, MMAP_BASE);
        if case == "limit" {
            meter.set_limit(meter.used());
        }
        let mut held = u64::MAX;
        while case == "low" && !memory::low() {
            let frame = memory::alloc_for_cell(1).expect("a frame");
            DirectMap.write_u64(frame, held);
            held = frame;
        }
        let before = memory::free_bytes();
        write(&child, &meter, MMAP_BASE + FRAME_SIZE);
        let taken = (before - memory::free_bytes()) / FRAME_SIZE;
        let group = rhizo_mm::cow::GROUP;
        assert_eq!(taken, if case == "room" { group - 1 } else { 1 }, "{case}");
        while held != u64::MAX {
            let next = DirectMap.read_u64(held);
            memory::with_frames(|f| f.free_contiguous(held, 1));
            held = next;
        }
        memory::low(); // clears the mark
        for i in 2..group {
            let t = child
                .translate(&DirectMap, MMAP_BASE + i * FRAME_SIZE)
                .expect("mapped");
            assert_eq!(t.flags.is_writable(), case == "room", "{case}: part {i}");
            assert_eq!(
                DirectMap.read_u64(t.phys & !0xfff),
                i + 1,
                "{case}: part {i}"
            );
        }
        meter.set_limit(Quota::NONE.frames());
        child.destroy_lower_half(&mut DirectMap, &mut cell_frames(&meter));
        pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&template));
        assert_eq!((meter.used(), template.used()), (0, 0), "{case}");
    }
}

/// Frames a hierarchy holds, as its meter should count them: its tables,
/// root included, and its pages, 512 for a 2 MiB one.
#[cfg(feature = "ktest")]
fn held_by(pt: &PageTable<Format>) -> u64 {
    let mut pages = 0;
    pt.for_each_lower_leaf(&DirectMap, &mut |_, _, size, _| {
        pages += size.bytes() / FRAME_SIZE;
    });
    pt.lower_half_tables(&DirectMap) as u64 + pages
}

/// A hierarchy whose meter has `limit` frames, holding one clean 2 MiB
/// page at `MMAP_BASE`.
#[cfg(feature = "ktest")]
fn clean_large_page(meter: &Meter) -> PageTable<Format> {
    let frames = &mut cell_frames(meter);
    let pt = PageTable::<Format>::new(&mut DirectMap, &mut || frames.alloc()).expect("a root");
    let page = frames.alloc_large().expect("a 2 MiB page");
    let flags = PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::CLEAN;
    pt.map(
        &mut DirectMap,
        &mut || frames.alloc(),
        MMAP_BASE,
        page,
        PageSize::Large,
        flags,
    )
    .expect("mapped");
    pt
}

/// Design D1 of `smaller-diffs`, the meter of a cell with a limit, round
/// after round: a clean 2 MiB page split by its first write, written
/// more, forked, copied page by page (`cow-small-pages`), and torn down. After each step the meter counts what a walk of the cell's
/// tables holds, and it ends at zero. Then, a frame or none from its
/// limit, the cell's first write to a clean 2 MiB page makes it writable
/// whole, taking nothing.
#[cfg(feature = "ktest")]
pub fn meter_balances_through_splits() {
    let size_at = |pt: &PageTable<Format>, at| pt.translate(&DirectMap, at).expect("mapped").size;
    fn write(pt: &PageTable<Format>, meter: &Meter, at: u64) {
        assert!(
            resolve_write(pt, &mut CellTlb::new(None), meter, at),
            "{at:#x}"
        );
    }
    let meter = Meter::new(0, 4096);
    let other = Meter::new(0, Quota::NONE.frames());
    for round in 0..3 {
        let pt = clean_large_page(&meter);
        let check = |step: &str| assert_eq!(meter.used(), held_by(&pt), "{step}, round {round}");
        check("mapped");
        write(&pt, &meter, MMAP_BASE);
        assert_eq!(size_at(&pt, MMAP_BASE), PageSize::Small);
        check("split clean");
        for i in 1..32 {
            write(&pt, &meter, MMAP_BASE + i * FRAME_SIZE);
            check("clean fault");
        }
        let child = pt
            .fork_lower_half(&mut DirectMap, &mut cell_frames(&other))
            .expect("forked");
        check("forked");
        for i in 0..12 {
            write(&pt, &meter, MMAP_BASE + i * FRAME_SIZE);
            check("copied");
        }
        child.destroy_lower_half(&mut DirectMap, &mut cell_frames(&other));
        check("the child gone");
        pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&meter));
        assert_eq!(meter.used(), 0, "torn down, round {round}");
    }
    assert_eq!(other.used(), 0);
    for left in [1, 0] {
        let meter = Meter::new(0, Quota::NONE.frames());
        let pt = clean_large_page(&meter);
        let used = meter.used();
        meter.set_limit(used + left);
        write(&pt, &meter, MMAP_BASE);
        let t = pt.translate(&DirectMap, MMAP_BASE).expect("mapped");
        assert_eq!(t.size, PageSize::Large, "{left} left: whole");
        assert!(t.flags.is_writable());
        assert_eq!(meter.used(), used, "{left} left: nothing taken");
        meter.set_limit(Quota::NONE.frames());
        pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&meter));
        assert_eq!(meter.used(), 0);
    }
}

/// Spec `isolation`, "A copy counts the pages it writes": a copy of a
/// template of 2 MiB and 4 KiB pages, under limits that change, writes them
/// in runs and at random, from each of `seeds`. After each write
/// its meter counts what its tables hold, never past the limit; what the
/// limit leaves is set aside; and a write is refused only at the limit.
///
/// With more `processes` than one the copy is a crew's, and each writes in its
/// own tables: their account counts the frames gone from the kernel (design D5
/// of `add-cell-processes`).
#[cfg(feature = "ktest")]
pub fn counts_follow_writes(seeds: core::ops::RangeInclusive<u64>, processes: usize) {
    const LARGE: u64 = 2;
    const SMALL: u64 = 64;
    let parts = LARGE_PAGE_SIZE / FRAME_SIZE;
    for seed in seeds {
        let mut state = seed;
        // xorshift64.
        let mut below = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let source = Meter::new(0, Quota::NONE.frames());
        let frames = &mut cell_frames(&source);
        let pt = PageTable::<Format>::new(&mut DirectMap, &mut || frames.alloc()).expect("a root");
        let flags = PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::WRITABLE;
        for i in 0..LARGE + SMALL {
            let (at, size) = match i.checked_sub(LARGE) {
                None => (i * LARGE_PAGE_SIZE, PageSize::Large),
                Some(i) => (LARGE * LARGE_PAGE_SIZE + i * FRAME_SIZE, PageSize::Small),
            };
            let page = match size {
                PageSize::Small => frames.alloc(),
                _ => frames.alloc_large(),
            };
            let page = page.expect("a page");
            let alloc = &mut || frames.alloc();
            pt.map(&mut DirectMap, alloc, MMAP_BASE + at, page, size, flags)
                .expect("mapped");
        }
        assert!(source.freeze(&pt, &DirectMap, &mut KernelFrames));
        let free = memory::free_bytes();
        let crew = processes > 1;
        let mut meter = match crew {
            false => Meter::new(0, Quota::NONE.frames()),
            true => Meter::family(Quota::NONE.frames()),
        };
        let copy = pt
            .fork_lower_half(&mut DirectMap, &mut cell_frames(&meter))
            .expect("a copy");
        let holds = || {
            let mut held = 0;
            copy.for_each_held(
                &DirectMap,
                &mut KernelFrames,
                &mut |_, phys, size, shared| {
                    if !shared && !is_kept(phys) {
                        held += size.bytes() / FRAME_SIZE;
                    }
                },
            );
            held
        };
        let promised = memory::RESERVE.promised();
        let limits = [16, 40, 300, 512, 530, 700, 1100, 2000];
        let mut limit = limits[below(8) as usize];
        let mut others = Vec::new();
        if crew {
            limit = limit.max(limits[1]);
            meter.set_limit(limit);
            assert!(meter.start_crew());
            others.resize_with(processes - 1, || {
                let process = meter.process().expect("a process");
                let frames = &mut cell_frames(&process);
                let tables = copy.fork_lower_half(&mut DirectMap, frames);
                (tables.expect("its tables"), process)
            });
        } else {
            meter.set_used(holds());
            meter.set_limit(limit);
        }
        let gone = || (free - memory::free_bytes()) / FRAME_SIZE;
        let uncounted = gone() as i64 - meter.counted() as i64;
        let mut at = 0;
        for step in 0..250 * processes {
            if below(20) == 0 {
                limit = match below(2) {
                    0 => meter.counted() + below(4),
                    _ => meter.counted().max(limits[below(8) as usize]),
                };
                meter.set_limit(limit);
            }
            at = match below(12) {
                0 => below(LARGE * parts + SMALL),
                1 => below(LARGE) * parts,
                _ => (at + 1) % (LARGE * parts + SMALL),
            };
            let was = meter.counted();
            let to = MMAP_BASE + at * FRAME_SIZE;
            let (tables, writer) = match crew.then(|| below(processes as u64) as usize) {
                Some(i) if i > 0 => (&others[i - 1].0, &others[i - 1].1),
                _ => (&copy, &meter),
            };
            let wrote = resolve_write(tables, &mut CellTlb::new(None), writer, to);
            let (used, what) = (meter.counted(), (seed, step, at, limit));
            let left = gone() as i64 - uncounted;
            assert_eq!(used as i64, left, "{what:?}: gone, {was} before");
            assert!(crew || used == holds(), "{what:?}: held, {was} before");
            assert!(used <= limit, "{what:?}: {used}, {was} before");
            // A page and the tables on its way.
            assert!(wrote || used + 4 > limit, "{what:?}: refused at {used}");
            let aside = memory::RESERVE.promised() - promised;
            assert_eq!(aside, limit - used, "{what:?}: set aside");
        }
        for (tables, process) in others {
            tables.destroy_lower_half(&mut DirectMap, &mut cell_frames(&process));
        }
        copy.destroy_lower_half(&mut DirectMap, &mut cell_frames(&meter));
        pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&source));
        assert_eq!((meter.counted(), source.used()), (0, 0), "{seed}");
        memory::RESERVE.release(meter.end());
        assert_eq!(memory::RESERVE.promised(), promised, "{seed}: set aside");
    }
}

/// Spec `isolation`, "A copy that writes 2 MiB pages": a limited copy of a
/// template writes a running write-or-execute page of 2 MiB beside a machine
/// otherwise full, taken by `take_all`, until it is at its limit.
#[cfg(feature = "ktest")]
pub fn writes_a_running_page(
    take_all: impl FnOnce() -> alloc::vec::Vec<u64>,
    free: impl FnOnce(alloc::vec::Vec<u64>),
) {
    let source = Meter::new(0, Quota::NONE.frames());
    let frames = &mut cell_frames(&source);
    let pt = PageTable::<Format>::new(&mut DirectMap, &mut || frames.alloc()).expect("a root");
    let page = frames.alloc_large().expect("a 2 MiB page");
    let running = PageFlags::USER | PageFlags::WRITE_OR_EXEC;
    let tables = &mut || frames.alloc();
    pt.map(
        &mut DirectMap,
        tables,
        MMAP_BASE,
        page,
        PageSize::Large,
        running,
    )
    .expect("mapped");
    assert!(source.freeze(&pt, &DirectMap, &mut KernelFrames));
    let meter = Meter::new(0, Quota::NONE.frames());
    let copy = pt
        .fork_lower_half(&mut DirectMap, &mut cell_frames(&meter))
        .expect("a copy");
    meter.set_used(1);
    meter.set_limit(40);
    let taken = take_all();
    let mut wrote = 0;
    let tlb = &mut CellTlb::new(None);
    while resolve_write_wx(&copy, tlb, &meter, MMAP_BASE + wrote * FRAME_SIZE) {
        wrote += 1;
    }
    let (used, size) = (
        meter.used(),
        copy.translate(&DirectMap, MMAP_BASE).map(|t| t.size),
    );
    free(taken);
    // Its root and three tables count too.
    assert_eq!((wrote, used, size), (36, 40, Some(PageSize::Small)));
    meter.set_limit(Quota::NONE.frames());
    copy.destroy_lower_half(&mut DirectMap, &mut cell_frames(&meter));
    pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&source));
}
