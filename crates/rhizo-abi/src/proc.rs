//! What a cell reads of itself under `/proc` (design D3 of
//! `add-bun-workload`): `/proc/self/exe` and `/proc/self/maps`, by these
//! absolute paths only, and only by opening them.

use super::*;
use crate::files::{FILE_BLOCK, O_ACCMODE, O_CLOEXEC, O_CREAT, O_PATH, O_TRUNC, err};
use alloc::vec::Vec;
use core::fmt::Write;
use rhizo_fs::Error;

pub(crate) const EXE: &[u8] = b"/proc/self/exe";
pub(crate) const MAPS: &[u8] = b"/proc/self/maps";

/// Most bytes of `maps`: some 1,300 lines. The areas past them are left out,
/// the stack's never.
const MAPS_MAX: usize = 16 * FILE_BLOCK as usize;
/// Most pages and holes looked at for `maps`, so that a call holds the CPU
/// a bounded time: 128 MiB of 4 KiB pages. Areas past them are left out too.
const STEPS: u32 = 32 << 10;
/// Room for three lines, of 56 bytes at most: the one about to be added, the
/// last area's and the stack's.
const LAST_LINES: usize = 3 * 56;

/// Opens the file the cell was started from, as it was then (`ENOENT`:
/// none is known), to read only (`ETXTBSY`).
pub(crate) fn exe<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    flags: u64,
) -> Result<i64, i64> {
    if flags & (O_ACCMODE | O_TRUNC) != 0 {
        return Err(err(Error::TextBusy));
    }
    let opened = cx.fs.on(|t| t.open_program((flags & O_PATH) as u32));
    descriptor(cx, opened, flags)
}

/// Opens the cell's memory areas as they are now, in Linux's format, in a
/// file of its own that no name refers to: what it says never changes.
pub(crate) fn maps<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: &Cell,
    flags: u64,
) -> Result<i64, i64> {
    const EACCES: i64 = 13;
    if flags & (O_ACCMODE | O_TRUNC | O_CREAT) != 0 {
        return Err(-EACCES);
    }
    // The text and the file it goes to.
    let before = cx.held();
    let most = 2 * MAPS_MAX as u64;
    if !cx.store(most) {
        return Err(-ENOMEM);
    }
    let opened = match text(cx, cell) {
        Some(text) => {
            cx.fs.spare(text.0.len().div_ceil(rhizo_fs::BLOCK));
            cx.fs.on(|t| t.open_data(&text.0, (flags & O_PATH) as u32))
        }
        None => Err(Error::NoMemory),
    };
    cx.settle(most, before);
    descriptor(cx, opened, flags)
}

fn descriptor<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    opened: rhizo_fs::Result<u32>,
    flags: u64,
) -> Result<i64, i64> {
    let fd = opened.map_err(err)?;
    if flags & O_CLOEXEC != 0 {
        let _ = cx.fs.on(|t| t.cloexec(fd, Some(true)));
    }
    Ok(fd.into())
}

/// An area: its addresses, and whether it can be written and executed.
type Area = (u64, u64, bool, bool);

struct Text(Vec<u8>);

impl Write for Text {
    /// Within the room it was made with, or not at all.
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > self.0.capacity() - self.0.len() {
            return Err(fmt::Error);
        }
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

impl Text {
    fn line(&mut self, (start, end, write, exec): Area, name: &str) {
        let w = if write { 'w' } else { '-' };
        let x = if exec { 'x' } else { '-' };
        let _ = writeln!(
            self,
            "{start:08x}-{end:08x} r{w}{x}p 00000000 00:00 0 {name}"
        );
    }
}

/// The areas of `cell`: its mapped pages, those side by side with the same
/// permissions as one, its write-or-execute ranges whole, and its stack.
/// `None` without memory for the text.
fn text<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: &Cell,
) -> Option<Text> {
    let mut out = Vec::new();
    out.try_reserve_exact(MAPS_MAX).ok()?;
    let mut out = Text(out);
    let mut last: Option<Area> = None;
    // Returns whether there is room for more.
    let mut add = |area: Area| {
        match &mut last {
            Some(l) if l.1 == area.0 && (l.2, l.3) == (area.2, area.3) => l.1 = area.1,
            _ if out.0.len() + LAST_LINES > MAPS_MAX => return false,
            _ => {
                if let Some(done) = last.replace(area) {
                    out.line(done, "");
                }
            }
        }
        true
    };
    let ranges: &[(u64, u64)] = cx.pager.wx().map_or(&[], |wx| wx.ranges());
    let mut ranges = ranges.iter().copied().peekable();
    let limit = STACK_TOP - STACK_LIMIT;
    let (mut at, mut steps, mut room) = (0, 0, true);
    while at < limit && steps < STEPS && room {
        steps += 1;
        if let Some((start, end)) = ranges.next_if(|r| r.0 <= at) {
            room = add((start, end, true, true));
            at = end;
            continue;
        }
        let next = ranges.peek().map_or(limit, |r| r.0);
        let end = match cx.pt.leaf_or_hole(cx.mem, cell.tracked, at) {
            Ok((size, flags)) => {
                let write = flags.is_writable() || flags.contains(PageFlags::COPY_ON_WRITE);
                let end = (at | (size.bytes() - 1)) + 1;
                room = add((at, end, write, flags.is_executable()));
                end
            }
            Err(end) => end,
        };
        at = end.min(next);
    }
    // The stack, whatever was left out: from the lowest page it has, or a
    // thread is on. Its pages may not all be in memory yet (a cell just
    // resumed).
    let on_stack = |t: &Thread| Some(t.regs.sp).filter(|sp| (limit..STACK_TOP).contains(sp));
    let mut stack = (cell.threads.iter().filter_map(on_stack).min())
        .map_or(STACK_TOP - FRAME_SIZE, |sp| sp & !(FRAME_SIZE - 1));
    let mut at = limit;
    while at < stack {
        match cx.pt.leaf_or_hole(cx.mem, false, at) {
            Ok(_) => stack = at,
            Err(end) => at = end,
        }
    }
    if let Some(done) = last {
        out.line(done, "");
    }
    out.line((stack, STACK_TOP, true, false), "[stack]");
    Some(out)
}
