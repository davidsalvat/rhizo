//! The calls that change a cell's address space.

use super::*;

pub(super) const MAP_PRIVATE: u64 = 0x02;

pub(super) const MAP_FIXED: u64 = 0x10;

pub(super) const MAP_ANONYMOUS: u64 = 0x20;
pub(super) const MADV_DONTNEED: u64 = 4;

pub(super) const PROT_WRITE: u64 = 2;

pub(super) const PROT_EXEC: u64 = 4;

pub(super) fn user_rw() -> PageFlags {
    PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE
}

pub(super) fn brk<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    [want, ..]: [u64; 6],
    before: Option<u64>,
) -> Turn {
    if want < cell.brk_start || want > MMAP_BASE {
        return Turn::Done(cell.brk as i64);
    }
    let (old_end, new_end) = (align_up(cell.brk, FRAME_SIZE), align_up(want, FRAME_SIZE));
    let ok = if new_end > old_end {
        // Memory that cannot be had is refused before any of it is zeroed.
        let room = before.is_some() || cx.can_map(new_end - old_end, false);
        let range = old_end..new_end;
        match room.then(|| map_parts(cell, cx, range, false, user_rw(), None, before)) {
            Some(Ok(Some(parts))) => return Turn::Cut(parts),
            mapped => mapped == Some(Ok(None)),
        }
    } else {
        new_end == old_end
            || match take_away(cell, cx, new_end, old_end, true, before) {
                Turn::Done(result) => result == 0,
                cut => return cut,
            }
    };
    if ok {
        cell.brk = want;
    }
    Turn::Done(cell.brk as i64)
}

/// Whether `prot` asks for writable and executable memory.
pub(super) fn is_wx(prot: u64) -> bool {
    prot & (PROT_WRITE | PROT_EXEC) == PROT_WRITE | PROT_EXEC
}

/// The page permissions of `prot` (`PROT_READ` is implied): writable and
/// executable make a write-or-execute page, writing (change `node-jit`).
pub(super) fn page_flags(prot: u64) -> PageFlags {
    if is_wx(prot) {
        return space::WX_WRITING;
    }
    let mut pf = PageFlags::USER;
    if prot & PROT_WRITE != 0 {
        pf = pf | PageFlags::WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        pf = pf | PageFlags::NO_EXECUTE;
    }
    pf
}

/// The write-or-execute ranges `wx` once `addr..end` is taken out of them,
/// and added back when `add`, or `None` when nothing changes; checked
/// before anything else changes (design D5 of `node-jit`). When `unmap`,
/// the range also leaves the wipe ranges (design D22 of
/// `add-cell-hierarchy`). A cell whose pager keeps no ranges (`None`) can
/// have none.
pub(super) fn wx_after(
    wx: Option<&mut WxRanges>,
    addr: u64,
    end: u64,
    add: bool,
    unmap: bool,
) -> Result<Option<WxRanges>, TooManyRanges> {
    let Some(wx) = wx else {
        return if add { Err(TooManyRanges) } else { Ok(None) };
    };
    if !add && wx.ranges().is_empty() && (!unmap || wx.wiped().is_empty()) {
        return Ok(None);
    }
    let mut after = wx.clone();
    after.remove(addr, end)?;
    if unmap {
        after.keep(addr, end)?;
    }
    if add {
        after.add(addr, end)?;
    }
    Ok(Some(after))
}

/// Called before the wipe ranges change at `addr` and at `end`: a 2 MiB
/// page around either that is split stays so, as part of it may be in a
/// range and part not (change `wiped-parts-stay-split`).
pub(super) fn keep_split<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    end: u64,
) -> Result<(), MapError> {
    for edge in [addr, end] {
        if !edge.is_multiple_of(LARGE_PAGE_SIZE) {
            cx.pt.keep_split(cx.mem, cx.frames, cx.tlb, edge)?;
        }
    }
    Ok(())
}

/// Makes `ranges` (from [`wx_after`]) the cell's write-or-execute ranges.
pub(super) fn set_wx<F: EntryFormat, M: PhysicalMemory>(
    pager: &mut impl Pager<F, M>,
    ranges: Option<WxRanges>,
) {
    if let (Some(ranges), Some(wx)) = (ranges, pager.wx()) {
        *wx = ranges;
    }
}

/// `mmap`: anonymous private memory, or a private mapping of a file's
/// pages (spec `linux-abi`, file mappings), at the next free address or,
/// with `MAP_FIXED`, in place of whatever was mapped at the address given.
/// Anonymous memory both writable and executable becomes a write-or-execute
/// range, backed on first touch (design D5 of `node-jit`).
pub(super) fn mmap<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
    before: Option<u64>,
) -> Turn {
    const MAP_SHARED: u64 = 0x01;
    let (hint, len, prot, flags, fd, offset) = (a[0], a[1], a[2], a[3], a[4], a[5]);
    // A private mapping of `/dev/zero` is anonymous memory.
    let anonymous = flags & MAP_ANONYMOUS != 0
        || flags & MAP_SHARED == 0
            && cx.fs.kind(fd as u32) == Ok(rhizo_fs::Kind::Device(rhizo_fs::Device::Zero))
            && cx.fs.status_flags(fd as u32).is_ok_and(|f| f & 3 != 1);
    if flags & MAP_SHARED != 0 && flags & MAP_PRIVATE == 0 && !anonymous {
        return Turn::Done(-ENODEV); // shared file mappings are not supported
    }
    if len == 0 || flags & (MAP_SHARED | MAP_PRIVATE) != MAP_PRIVATE {
        return Turn::Done(-EINVAL);
    }
    if is_wx(prot) && !anonymous {
        return Turn::Done(-EACCES); // writable and executable: anonymous memory only
    }
    let Some(len) = len
        .checked_add(FRAME_SIZE - 1)
        .map(|l| l & !(FRAME_SIZE - 1))
    else {
        return Turn::Done(-ENOMEM);
    };
    // The file and its first page, checked before anything changes.
    let file = if anonymous {
        None
    } else {
        if !offset.is_multiple_of(FRAME_SIZE) {
            return Turn::Done(-EINVAL);
        }
        match (cx.fs.kind(fd as u32), cx.fs.status_flags(fd as u32)) {
            (Err(_) | Ok(rhizo_fs::Kind::Handle), _) => return Turn::Done(-EBADF),
            (Ok(rhizo_fs::Kind::File), Ok(f)) if f & 3 != 1 => {}
            (Ok(rhizo_fs::Kind::File), _)
            | (Ok(rhizo_fs::Kind::Device(rhizo_fs::Device::Zero)), _) => {
                return Turn::Done(-EACCES); // write-only
            }
            _ => return Turn::Done(-ENODEV),
        }
        match cx.fs.file(fd as u32) {
            Ok((ino, _)) => Some((ino, offset / FRAME_SIZE)),
            Err(e) => return Turn::Done(-e.errno()),
        }
    };
    let fixed = flags & MAP_FIXED != 0;
    let addr = if fixed {
        // Nor the range the kernel keeps for model state (design D10 of
        // `add-accelerators`).
        if !hint.is_multiple_of(FRAME_SIZE)
            || hint
                .checked_add(len)
                .is_none_or(|e| e > USER_END || rhizo_cell::reaches_kv(hint, e))
        {
            return Turn::Done(-EINVAL);
        }
        if hint < USER_START {
            return Turn::Done(-EPERM);
        }
        hint
    } else {
        let addr = next_free(cell, len, anonymous);
        if addr
            .checked_add(len)
            .is_none_or(|end| end > rhizo_cell::KV_BASE)
        {
            return Turn::Done(-ENOMEM);
        }
        addr
    };
    let (end, wx) = (addr + len, is_wx(prot));
    if before.is_none() {
        if prot != 0 && !wx && anonymous && !cx.can_map(len, fixed) {
            return Turn::Done(-ENOMEM); // refused before any of it is zeroed
        }
        let Ok(ranges) = wx_after(cx.pager.wx(), addr, end, wx, fixed) else {
            return Turn::Done(-ENOMEM);
        };
        if fixed
            && (ranges.is_some() && keep_split(cx, addr, end).is_err()
                || cut_ends(cx, addr, len).is_err())
        {
            return Turn::Done(-ENOMEM);
        }
        set_wx(cx.pager, ranges);
    }
    // What was mapped there goes, as on Linux.
    let mapped = if prot != 0 && !wx {
        map_parts(cell, cx, addr..end, fixed, page_flags(prot), file, before)
    } else if fixed {
        // Reserved (spec `linux-abi`), or a write-or-execute range.
        unmap_parts(cell.id, cx, addr, end, before.or(Some(0))).map_err(|_| ())
    } else {
        Ok(None)
    };
    match mapped {
        Ok(None) => {}
        Ok(Some(parts)) => return Turn::Cut(parts),
        Err(()) => return Turn::Done(-ENOMEM),
    }
    if !fixed || (end > cell.mmap_next && end <= rhizo_cell::KV_BASE) {
        cell.mmap_next = end;
    }
    Turn::Done(addr as i64)
}

/// Where a `mmap` of `len` bytes without `MAP_FIXED` goes. Nothing is ever
/// mapped from `mmap_next` on.
pub(super) fn next_free(cell: &Cell, len: u64, anonymous: bool) -> u64 {
    let large = len >= LARGE_PAGE_SIZE && anonymous;
    align_up(
        cell.mmap_next,
        if large { LARGE_PAGE_SIZE } else { FRAME_SIZE },
    )
}

/// How a turn of a memory call ends (design D3 of `bound-long-calls`).
pub(super) enum Turn {
    /// The call is over, with this result.
    Done(i64),
    /// It gave up the CPU, and goes on from this progress: the 2 MiB parts
    /// done, by [`parts_from`], and [`SECOND`] or [`BACK`].
    Cut(u64),
}

/// In the progress of a memory call that goes over its range twice: the
/// parts are of the second time (`mprotect` changes after it checked).
pub(super) const SECOND: u64 = 1 << 30;

/// Memory ran out, and the call takes its range away again: the parts are
/// those already gone.
pub(super) const BACK: u64 = 1 << 29;

/// Where a call on the range from `addr` on goes on after `progress`.
pub(super) fn part_start(addr: u64, progress: u64) -> u64 {
    match progress & !(SECOND | BACK) {
        0 => addr,
        parts => (addr / LARGE_PAGE_SIZE + parts) * LARGE_PAGE_SIZE,
    }
}

/// The parts of a range from `addr` on that are done at `at`, a 2 MiB
/// boundary.
pub(super) fn parts_from(addr: u64, at: u64) -> u64 {
    at / LARGE_PAGE_SIZE - addr / LARGE_PAGE_SIZE
}

/// Where the part of `at..end` that starts at `at` ends.
pub(super) fn part_end(at: u64, end: u64) -> u64 {
    end.min((at | (LARGE_PAGE_SIZE - 1)) + 1)
}

/// Makes the memory call `call` with arguments `a`, or goes on with it. While
/// it is cut, the other threads of the cell wait for its end (design D4 of
/// `bound-long-calls`). Only then has it progress: what a thread cut in a
/// `getrandom` has, whose code another changed, is none of this call's. A
/// `getrandom` never meets that of a memory call, which the kernel itself
/// goes on with ([`Abi::go_on`]).
pub(super) fn memory_call<
    'c,
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: &mut Cell,
    cx: &mut Context<'c, F, M, T, A, S>,
    arch: Arch,
    a: [u64; 6],
    call: impl FnOnce(&mut Cell, &mut Context<'c, F, M, T, A, S>, [u64; 6], Option<u64>) -> Turn,
) -> Outcome {
    let open = core::mem::take(&mut cell.threads.open);
    let left = parts_done(cell);
    let before = left.filter(|_| open == cell.threads.current().tid);
    match call(cell, cx, a, before) {
        Turn::Done(result) => end_call(cell, result, left.is_some()),
        Turn::Cut(parts) => {
            cell.threads.open = cell.threads.current().tid;
            cut(cell, arch, parts)
        }
    }
}

/// Takes `start..end` away, within one part: also what is still in the
/// snapshot, which counts against the cell's memory.
pub(super) fn take_part<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cx: &mut Context<'_, F, M, T, A, S>,
    start: u64,
    end: u64,
) -> Result<(), space::UnmapError> {
    let mut at = start;
    while at < end {
        at = space::unmap_part(&cx.pt, cx.mem, cx.tlb, cx.frames, at, end)?;
    }
    cx.pager.discard(start, end - start);
    Ok(())
}

/// One part of [`map_parts`], of a range from `start` on. Inlined, as
/// the others a `mmap` or `munmap` of one page goes through: most are short.
#[inline(always)]
pub(super) fn map_part<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    start: u64,
    part: core::ops::Range<u64>,
    flags: PageFlags,
    file: Option<(u32, u64)>,
) -> Result<(), MapError> {
    let (at, len) = (part.start, part.end - part.start);
    let Some((ino, first)) = file else {
        return space::map_anonymous(&cx.pt, cx.mem, cx.tlb, cx.frames, at, len, flags);
    };
    let (fs, pages) = (&*cx.fs, &mut *cx.pages);
    let first = first + (at - start) / FRAME_SIZE;
    space::map_frames(
        &cx.pt,
        cx.mem,
        cx.tlb,
        cx.frames,
        at,
        len,
        flags,
        &mut |i, mem, frames| {
            let page = fs.page(ino, first + i).ok()?;
            pages.frame(&page, mem, frames)
        },
    )
}

/// Maps `range` with `flags`: fresh zeroed memory, or the pages of a file,
/// given by its inode and first page. What is there goes with `replace`, each
/// part as its new pages come, so that no thread meets a hole between two
/// turns; else nothing is. `Ok(None)`: done; `Ok(Some(progress))`: cut, to be
/// called again with it; `Err`: memory ran out, and nothing stays mapped.
#[inline(always)]
pub(super) fn map_parts<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    core::ops::Range { start, end }: core::ops::Range<u64>,
    replace: bool,
    flags: PageFlags,
    file: Option<(u32, u64)>,
    before: Option<u64>,
) -> Result<Option<u64>, ()> {
    let before = before.unwrap_or(0);
    let mut at = part_start(start, before);
    let mut back = before & BACK != 0
        // As in `unmap_parts`.
        || replace && before != 0 && cut_ends(cx, at, end.saturating_sub(at)).is_err();
    while !back {
        let to = part_end(at, end);
        if replace && take_part(cx, at, to).is_err()
            || map_part(cx, start, at..to, flags, file).is_err()
        {
            back = true;
            continue;
        }
        at = to;
        if at == end {
            return Ok(None);
        }
        if cx.services.wanted(cell.id) {
            return Ok(Some(parts_from(start, at)));
        }
    }
    // The way back, over all of it.
    let gone = if before & BACK == 0 { 0 } else { before };
    match unmap_parts(cell.id, cx, start, end, Some(gone)) {
        Ok(Some(parts)) => Ok(Some(BACK | parts)),
        _ => Err(()),
    }
}

/// [`space::cut_ends`]: a page still in the snapshot that `addr..addr + len`
/// splits is brought in first.
#[inline(always)]
pub(super) fn cut_ends<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    len: u64,
) -> Result<(), space::UnmapError> {
    if cx.pager.has_pending() {
        let end = addr + len;
        for at in [addr, end] {
            let inside = if at == addr { at } else { at - 1 };
            if !at.is_multiple_of(LARGE_PAGE_SIZE)
                && cx.pager.is_pending(inside)
                && let Paged::NoMemory(PageSize::Large) =
                    cx.pager.page_in(&cx.pt, cx.mem, inside, false)
            {
                return Err(space::UnmapError::OutOfMemory);
            }
        }
    }
    space::cut_ends(&cx.pt, cx.mem, cx.tlb, cx.frames, addr, len)
}

/// Takes `addr..end` away, also what is still in a lazily resumed cell's
/// snapshot. `Ok(None)`: done; `Ok(Some(progress))`: cut, to be called again
/// with it.
#[inline(always)]
pub(super) fn unmap_parts<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: u32,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    end: u64,
    before: Option<u64>,
) -> Result<Option<u64>, space::UnmapError> {
    // Also when it goes on: a cell resumed meanwhile may have the page at the
    // end whole again.
    let from = part_start(addr, before.unwrap_or(0));
    cut_ends(cx, from, end.saturating_sub(from))?;
    let mut at = from;
    while at < end {
        at = space::unmap_part(&cx.pt, cx.mem, cx.tlb, cx.frames, at, end)?;
        if at < end && cx.services.wanted(cell) {
            // Now: a copy of the cell brings in every page left there.
            cx.pager.discard(from, at - from);
            return Ok(Some(parts_from(addr, at)));
        }
    }
    cx.pager.discard(from, end.saturating_sub(from));
    Ok(None)
}

pub(super) fn munmap<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    [addr, len, ..]: [u64; 6],
    before: Option<u64>,
) -> Turn {
    let end = align_up(addr.saturating_add(len), FRAME_SIZE);
    if len == 0 || !addr.is_multiple_of(FRAME_SIZE) || end > STACK_TOP {
        return Turn::Done(-EINVAL);
    }
    take_away(cell, cx, addr, end, true, before)
}

/// The call that takes away `addr..end`, checked to be the cell's own
/// addresses: `munmap`, whose range also leaves the wipe ranges, or, without
/// `gone`, `mprotect` with no permission. Done with 0 once all of it went.
#[inline(always)]
pub(super) fn take_away<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    end: u64,
    gone: bool,
    before: Option<u64>,
) -> Turn {
    let Ok(ranges) = wx_after(cx.pager.wx(), addr, end, false, gone) else {
        return Turn::Done(-ENOMEM); // as Linux, when a split needs one area too many
    };
    if before.is_none() && gone && ranges.is_some() && keep_split(cx, addr, end).is_err() {
        return Turn::Done(-ENOMEM);
    }
    match unmap_parts(cell.id, cx, addr, end, before) {
        Ok(None) => {
            set_wx(cx.pager, ranges);
            Turn::Done(0)
        }
        Ok(Some(parts)) => Turn::Cut(parts),
        Err(space::UnmapError::OutOfMemory) => Turn::Done(-ENOMEM),
        Err(_) if gone => Turn::Done(-EINVAL),
        Err(_) => Turn::Done(-ENOMEM),
    }
}

/// `madvise(MADV_DONTNEED)` (design D8 of `add-bun-workload`): the pages of
/// anonymous memory in `addr..addr + len` read as zero afterwards. The first
/// page of a file is the answer (`EINVAL`), as is one there is no memory to
/// replace (`ENOMEM`): both keep their bytes. Addresses with no page stay so.
pub(super) fn dontneed<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    [addr, len, ..]: [u64; 6],
    before: Option<u64>,
) -> Turn {
    let end = addr.checked_add(len).map(|e| align_up(e, FRAME_SIZE));
    let Some(end) = end.filter(|_| addr.is_multiple_of(FRAME_SIZE)) else {
        return Turn::Done(-EINVAL);
    };
    if len == 0 {
        return Turn::Done(0);
    }
    if addr < USER_START || end > USER_END {
        return Turn::Done(-ENOMEM);
    }
    let mut at = part_start(addr, before.unwrap_or(0));
    // Also when it goes on, as in `unmap_parts`.
    if cut_ends(cx, at, end.saturating_sub(at)).is_err() {
        return Turn::Done(-ENOMEM);
    }
    while at < end {
        let to = part_end(at, end);
        while at < to {
            if cx.pager.is_pending(at)
                && let Paged::NoMemory(_) = cx.pager.page_in(&cx.pt, cx.mem, at, false)
            {
                return Turn::Done(-ENOMEM);
            }
            at = match cx.pt.zero_page(cx.mem, cx.frames, cx.tlb, at) {
                Ok(Some(size)) => at + size.bytes(),
                Ok(None) if cx.pt.is_file(cx.mem, at) => return Turn::Done(-EINVAL),
                Ok(None) if cx.pager.has_pending() => at + FRAME_SIZE,
                Ok(None) => cx.pt.hole_end(cx.mem, at).unwrap_or(at + FRAME_SIZE),
                Err(_) => return Turn::Done(-ENOMEM),
            };
        }
        if at < end && cx.services.wanted(cell.id) {
            return Turn::Cut(parts_from(addr, at));
        }
    }
    Turn::Done(0)
}

/// `madvise`: other advice is taken and ignored, except `MADV_WIPEONFORK` and
/// `MADV_KEEPONFORK` (design D22 of `add-cell-hierarchy`), which add the
/// cell's memory in `addr..addr + len` to its wipe ranges, which read as
/// zero in every copy of the cell, or take it out. Below a cell's first
/// address nothing is ever mapped: `ENOMEM`, by which Bun knows (design D2 of
/// `add-bun-workload`). For those two, as on Linux, the range
/// must be mapped (`ENOMEM`); here no 2 MiB page may lie partly outside it
/// (`EINVAL`).
pub(super) fn madvise<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    len: u64,
    advice: u64,
) -> i64 {
    const MADV_WIPEONFORK: u64 = 18;
    const MADV_KEEPONFORK: u64 = 19;
    if advice != MADV_WIPEONFORK && advice != MADV_KEEPONFORK {
        return if addr < USER_START && len != 0 {
            -ENOMEM
        } else {
            0
        };
    }
    let Some(end) = addr
        .checked_add(len)
        .map(|e| align_up(e, FRAME_SIZE))
        .filter(|&e| e <= USER_END && addr.is_multiple_of(FRAME_SIZE))
    else {
        return -EINVAL;
    };
    let mut at = addr;
    while at < end {
        // Pages still in a snapshot, or of a stack still to grow, first.
        let t = cx.pt.translate(cx.mem, at).or_else(|| {
            (cx.pager.page_in(&cx.pt, cx.mem, at, false) == Paged::Done)
                .then(|| cx.pt.translate(cx.mem, at))?
        });
        let Some(t) = t else {
            return -ENOMEM;
        };
        let base = at & !(t.size.bytes() - 1);
        if base < addr || base + t.size.bytes() > end {
            return -EINVAL;
        }
        at = base + t.size.bytes();
    }
    if keep_split(cx, addr, end).is_err() {
        return -ENOMEM;
    }
    let Some(marks) = cx.pager.wx() else {
        return -EINVAL;
    };
    let done = if advice == MADV_WIPEONFORK {
        marks.wipe(addr, end)
    } else {
        marks.keep(addr, end)
    };
    if done.is_ok() { 0 } else { -ENOMEM }
}

pub(super) fn mprotect<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    [addr, len, prot, ..]: [u64; 6],
    before: Option<u64>,
) -> Turn {
    const PROT_READ: u64 = 1;
    if !addr.is_multiple_of(FRAME_SIZE) || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return Turn::Done(-EINVAL);
    }
    // Only the cell's own addresses (spec `isolation`): on x86_64 its table
    // also holds the kernel half, whose pages must never become the cell's.
    let Some(end) = addr
        .checked_add(len)
        .map(|e| align_up(e, FRAME_SIZE))
        .filter(|&e| e <= USER_END)
    else {
        return Turn::Done(-ENOMEM);
    };
    if prot == 0 {
        // Inaccessible pages hold nothing: their memory goes, and in the
        // mapping area their addresses stay reserved (design D4 of
        // `add-dynamic-linking`).
        return take_away(cell, cx, addr, end, false, before);
    }
    // Write-or-execute ranges lose what this call covers, or take it all
    // (design D5 of `node-jit`); checked before anything changes.
    let Ok(ranges) = wx_after(cx.pager.wx(), addr, end, is_wx(prot), false) else {
        return Turn::Done(-ENOMEM);
    };
    if is_wx(prot) {
        return match protect_wx(cell, cx, addr, end, before) {
            Ok(None) => {
                set_wx(cx.pager, Some(ranges.unwrap_or_default()));
                Turn::Done(0)
            }
            Ok(Some(parts)) => Turn::Cut(parts),
            Err(e) => Turn::Done(e),
        };
    }
    set_wx(cx.pager, ranges);
    if before.is_none() && part_end(addr, end) < end {
        // Part of a 2 MiB page at either end: split before any part changes.
        if cut_ends(cx, addr, end - addr).is_err() {
            return Turn::Done(-ENOMEM);
        }
    }
    let mut at = part_start(addr, before.unwrap_or(0));
    while at < end {
        let to = part_end(at, end);
        if let Err(e) = protect_part(cell.mmap_next, cx, at, to, page_flags(prot)) {
            return Turn::Done(e);
        }
        at = to;
        if at < end && cx.services.wanted(cell.id) {
            return Turn::Cut(parts_from(addr, at));
        }
    }
    Turn::Done(0)
}

/// `mprotect` of `addr..end`, within one 2 MiB part. Pages not in memory yet
/// (lazy resume) are brought in first; holes below `mmap_next` are reserved
/// (`PROT_NONE`) addresses, backed now (spec `linux-abi`, reserved mappings;
/// design D6 of `add-threads`). Any other missing page is the answer
/// (`ENOMEM`), so a huge range of nothing costs one step (spec `isolation`).
pub(super) fn protect_part<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    mmap_next: u64,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    end: u64,
    flags: PageFlags,
) -> Result<(), i64> {
    // Where the page at `at` ends, `None` for a hole.
    let page_end = |cx: &mut Context<'_, F, M, T, A, S>, at: u64| {
        if let Some(t) = cx.pt.translate(cx.mem, at) {
            return Ok(Some((at | (t.size.bytes() - 1)) + 1));
        }
        match cx.pager.page_in(&cx.pt, cx.mem, at, false) {
            Paged::Done => Ok(Some(at + FRAME_SIZE)),
            Paged::Nothing => Ok(None),
            Paged::NoMemory(_) => Err(-ENOMEM),
        }
    };
    let mut at = addr;
    while at < end {
        if let Some(next) = page_end(cx, at)? {
            at = next;
            continue;
        }
        if !(MMAP_BASE..mmap_next).contains(&at) {
            return Err(-ENOMEM);
        }
        let hole = at;
        // Up to where a wipe range starts or ends: no 2 MiB page lies partly
        // in one.
        let edge = cx.pager.wx().map_or(u64::MAX, |wx| wx.wiped_until(hole));
        let limit = end.min(mmap_next).min(edge);
        while at < limit && page_end(cx, at) == Ok(None) {
            at += FRAME_SIZE;
        }
        space::map_anonymous(&cx.pt, cx.mem, cx.tlb, cx.frames, hole, at - hole, flags)
            .map_err(|_| -ENOMEM)?;
    }
    match space::protect(&cx.pt, cx.mem, cx.tlb, cx.frames, addr, end - addr, flags) {
        Ok(()) => Ok(()),
        Err(_) => Err(-ENOMEM),
    }
}

/// `mprotect` with `PROT_WRITE|PROT_EXEC` over `addr..end` (design D5 of
/// `node-jit`): every page the cell has (brought in first if still pending)
/// becomes a write-or-execute page, writing, keeping its frame; the holes
/// must be reserved addresses, which take no memory (the caller adds them
/// to the write-or-execute ranges). Every page is checked before one
/// changes; a hole costs one step per empty table entry unless pages are
/// still pending (spec `isolation`). `Ok(Some(progress))`: cut, to be called
/// again with it.
pub(super) fn protect_wx<
    F: EntryFormat,
    M: PhysicalMemory,
    T: Tlb,
    A: Frames,
    S: Kernel<F, M, A>,
>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    end: u64,
    before: Option<u64>,
) -> Result<Option<u64>, i64> {
    let reserved = MMAP_BASE..cell.mmap_next;
    let pending = cx.pager.has_pending();
    let before = before.unwrap_or(0);
    let mut at = part_start(addr, before);
    while before & SECOND == 0 && at < end {
        let to = part_end(at, end);
        while at < to {
            let found = match cx.pt.translate(cx.mem, at) {
                Some(_) => Paged::Done,
                None => cx.pager.page_in(&cx.pt, cx.mem, at, false),
            };
            if let Paged::NoMemory(_) = found {
                return Err(-ENOMEM);
            }
            if found == Paged::Nothing {
                let hole_end = match pending {
                    true => at + FRAME_SIZE,
                    false => cx.pt.hole_end(cx.mem, at).unwrap_or(at + FRAME_SIZE),
                };
                if at < reserved.start || hole_end.min(end) > reserved.end {
                    return Err(-ENOMEM);
                }
                at = hole_end;
                continue;
            }
            let size = cx
                .pt
                .translate(cx.mem, at)
                .map_or(FRAME_SIZE, |t| t.size.bytes());
            at = (at & !(size - 1)) + size;
        }
        if at < end && cx.services.wanted(cell.id) {
            return Ok(Some(parts_from(addr, at)));
        }
    }
    if before & SECOND == 0 {
        at = addr;
    }
    // Every page is in memory: split at the ends, also when it goes on, as
    // in `unmap_parts`.
    space::cut_ends(
        &cx.pt,
        cx.mem,
        cx.tlb,
        cx.frames,
        at,
        end.saturating_sub(at),
    )
    .map_err(|_| -ENOMEM)?;
    while at < end {
        let to = part_end(at, end);
        while at < to {
            let Some(t) = cx.pt.translate(cx.mem, at) else {
                at = cx.pt.hole_end(cx.mem, at).unwrap_or(at + FRAME_SIZE);
                continue;
            };
            let size = t.size.bytes();
            space::protect(
                &cx.pt,
                cx.mem,
                cx.tlb,
                cx.frames,
                at,
                size,
                space::WX_WRITING,
            )
            .map_err(|_| -ENOMEM)?;
            at += size;
        }
        if at < end && cx.services.wanted(cell.id) {
            return Ok(Some(SECOND | parts_from(addr, at)));
        }
    }
    Ok(None)
}
