//! File system calls (spec `linux-abi`: opening and closing files, file
//! input and output, names and metadata), run against the cell's
//! [`rhizo_fs::Fs`]. Descriptors 0–2 start on the console.

use super::*;
use alloc::vec::Vec;
use rhizo_fs::{Device, DirEntry, Error, Kind, OpenFlags, PLACE_MAX, Stat, Whence};

/// `AT_FDCWD`, as the low 32 bits of the argument.
const AT_FDCWD: i32 = -100;
const AT_REMOVEDIR: u64 = 0x200;
pub(crate) const AT_EMPTY_PATH: u64 = 0x1000;
/// Nothing here is a link: it changes nothing.
pub(crate) const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
const RENAME_NOREPLACE: u64 = 1;
pub(crate) const O_ACCMODE: u64 = 3;
pub(crate) const O_CREAT: u64 = 0x40;
const O_EXCL: u64 = 0x80;
pub(crate) const O_TRUNC: u64 = 0x200;
const O_APPEND: u64 = 0x400;
pub(crate) const O_CLOEXEC: u64 = 0x8_0000;
const O_NONBLOCK: u64 = 0x800;
pub(crate) const O_DSYNC: u64 = 0x1000;
/// `O_SYNC`: a bit of its own and `O_DSYNC`.
const O_SYNC: u64 = 0x10_1000;
pub(crate) use rhizo_fs::PATH_MAX;
const ERANGE: i64 = 34;
pub(crate) const ENOSPC: i64 = 28;
/// Kernel heap a new name and inode may take (an estimate, on the high
/// side): asked of [`Services::can_store`] before one is made, so names
/// count against memory like file data (spec `isolation`).
pub(crate) const NAME_BYTES: u64 = 512;
/// A file block: the most data a write piece adds.
pub(crate) const FILE_BLOCK: u64 = rhizo_fs::BLOCK as u64;
/// Largest `getdents64` answer built at once (a caller asking for more gets
/// fewer entries per call, as Linux allows).
const DIRENTS_MAX: u64 = 64 << 10;

/// Most bytes one call moves, as on Linux.
pub(crate) const MAX_COUNT: u64 = 0x7fff_f000;
/// Bytes a call on a file moves before it looks whether its CPU is wanted
/// (design D1 of `bound-long-calls`), and the same on the console, a slow
/// device, and between two buffers of a list.
const LOOK: u64 = 64 << 10;
pub(crate) const SMALL_LOOK: u64 = 4 << 10;
/// Most times the page of one piece of a copy is brought in: each makes
/// progress, unless another thread unmaps it again.
const FAULTS_MAX: u32 = 3;

pub(crate) fn err(e: Error) -> i64 {
    match e {
        Error::Wait => VOLUME,
        e => -e.errno(),
    }
}

/// What a call that failed with `e` returns: the count of the bytes `moved`
/// before it waited, if any.
fn short(moved: u64, e: Error) -> i64 {
    match moved {
        0 => err(e),
        n => n as i64,
    }
}

impl Arch {
    const fn o_directory(self) -> u64 {
        match self {
            Arch::Aarch64 => 0x4000,
            Arch::X86_64 => 0x1_0000,
        }
    }

    const fn o_nofollow(self) -> u64 {
        match self {
            Arch::Aarch64 => 0x8000,
            Arch::X86_64 => 0x2_0000,
        }
    }
}

/// The directory a `*at` call starts from (`None`: the working directory).
pub(crate) fn dirfd(raw: u64) -> Result<Option<u32>, i64> {
    let fd = raw as i32;
    match fd {
        AT_FDCWD => Ok(None),
        fd if fd < 0 => Err(-EBADF),
        fd => Ok(Some(fd as u32)),
    }
}

/// Copies the NUL-terminated path at `addr` (at most `PATH_MAX` bytes with
/// its NUL) without reading past the page that holds the NUL.
pub(crate) fn path<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<Vec<u8>, i64> {
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let at = addr.wrapping_add(out.len() as u64);
        let to_page = (FRAME_SIZE - at % FRAME_SIZE) as usize;
        let n = to_page.min(buf.len()).min(PATH_MAX - out.len());
        if n == 0 {
            return Err(-(Error::NameTooLong.errno()));
        }
        cx.read(at, &mut buf[..n]).map_err(|_| -EFAULT)?;
        if let Some(end) = buf[..n].iter().position(|&b| b == 0) {
            out.extend_from_slice(&buf[..end]);
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Bytes from `addr` to the end of its page, or from a place in a file to the
/// end of its block, at most `left`.
fn piece(addr: u64, left: u64) -> usize {
    (FRAME_SIZE - addr % FRAME_SIZE).min(left) as usize
}

/// How a call on a list of buffers that moved `n` bytes in this turn stops
/// between two of them, if `fd` is a file or the console and the CPU of cell
/// `cell` is wanted (design D1 of
/// `bound-long-calls`). Pipes and sockets hold little.
#[cold]
#[inline(never)]
pub(crate) fn stops<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    fd: u64,
    n: u64,
) -> Option<i64> {
    let result = match cx.fs.look(|t| t.kind(fd as u32)) {
        Ok(Kind::File | Kind::Dir) if n >= LOOK => OWN_PIECE,
        Ok(Kind::Console) => PIECE,
        _ => return None,
    };
    cx.services.wanted(cell).then_some(result)
}

/// The count of the bytes a call moved before it waited for a disk, when
/// another file took its descriptor's number meanwhile.
#[cold]
#[inline(never)]
fn moved(thread: &mut Thread) -> i64 {
    core::mem::take(&mut thread.done).into()
}

/// `read`/`pread64` (with `offset`) and the reading half of `readv`.
pub(crate) fn read<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u64,
    addr: u64,
    len: u64,
    offset: Option<u64>,
) -> i64 {
    let fd = fd as u32;
    match cx.fs.look(|t| t.kind(fd)) {
        Ok(Kind::File | Kind::Dir) => read_file(cx, thread, cell, fd, addr, len, offset),
        Ok(Kind::Device(d)) => match cx.fs.look(|t| t.status_flags(fd)) {
            Ok(f) if u64::from(f) & O_ACCMODE == 1 => -EBADF,
            _ if d == Device::Null => 0,
            _ => DEVICE,
        },
        _ if thread.done != 0 => moved(thread),
        Err(e) => err(e),
        // Opened with `O_PATH`: no input or output.
        Ok(Kind::Handle | Kind::Link) => -EBADF,
        Ok(_) if offset.is_some() => -ESPIPE,
        Ok(Kind::Console) => 0, // standard input is empty
        Ok(Kind::Pipe) => poll::read_pipe(cx, fd, addr, len),
        Ok(Kind::Event) => poll::read_event(cx, fd, addr, len),
        Ok(Kind::Socket) => sockets::recv(cx, fd, addr, len, 0),
        Ok(Kind::Epoll) => -EINVAL,
    }
}

/// [`read`] of a file. One that waits for a disk, or gives up the CPU between
/// two pieces, leaves in `thread` what it moved, and goes on from there when
/// it is made again.
#[inline(never)]
fn read_file<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u32,
    addr: u64,
    len: u64,
    offset: Option<u64>,
) -> i64 {
    let len = len.min(MAX_COUNT);
    if offset.is_none() && cx.fs.alone().is_none() {
        return read_in_turn(cx, thread, cell, fd, addr, len);
    }
    let mut done = u64::from(core::mem::take(&mut thread.done));
    let start = match cx.fs.look(|t| t.read_position(fd, offset)) {
        // The offset has passed what was moved before a wait.
        Ok(at) if offset.is_none() => at.wrapping_sub(done),
        Ok(at) => at,
        Err(e) => return short(done, e),
    };
    if cx.fs.is_shared() && !cx.own_tables() {
        return short(done, Error::NoMemory);
    }
    // One copy per piece, file block to cell memory; a piece stays within
    // one cell page and one block, so a fault copies nothing of it. The page
    // is brought in after the copy, which may hold a volume's lock: taking
    // memory may wait for other locks.
    let (mut stops, mut faults, mut look) = (None, 0, done + LOOK);
    while done < len {
        if done >= look {
            if cx.services.wanted(cell) {
                stops = Some(if offset.is_none() { OWN_PIECE } else { PIECE });
                break;
            }
            look = done + LOOK;
        }
        let at = addr.wrapping_add(done);
        let n = piece(at, len - done);
        let (pt, mem) = (&cx.pt, &mut *cx.mem);
        let got = cx.fs.look(|t| {
            t.read_with(fd, start.wrapping_add(done), n, |src| {
                memory::copy_to(pt, mem, at, src).is_ok()
            })
        });
        match got {
            Ok(Some(0)) => break,
            Ok(Some(got)) => (done, faults) = (done + got as u64, 0),
            Ok(None)
                if faults < FAULTS_MAX && cx.pager.page_in(pt, mem, at, true) == Paged::Done =>
            {
                faults += 1
            }
            Err(Error::Wait) => {
                stops = Some(VOLUME);
                break;
            }
            Ok(None) if done == 0 => return -EFAULT,
            Ok(None) => break,
            Err(e) if done == 0 => return err(e),
            Err(_) => break,
        }
    }
    if offset.is_none() {
        let _ = cx.fs.on(|t| t.set_offset(fd, start.wrapping_add(done)));
    }
    if let Some(result) = stops {
        thread.done = done as u32; // at most `MAX_COUNT`
        return result;
    }
    done as i64
}

/// [`read_file`] at the descriptor's offset in a crew: what a piece reads and
/// how far it moves the offset go in one hold, and more than one piece is a
/// turn (design D5 of `add-cell-processes`).
#[inline(never)]
fn read_in_turn<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u32,
    addr: u64,
    len: u64,
) -> i64 {
    let mut done = u64::from(core::mem::take(&mut thread.done));
    let mut faults = 0;
    loop {
        let from = done;
        let end = len.min(from + LOOK);
        let (pt, mem) = (&cx.pt, &mut *cx.mem);
        let spot = |t: &rhizo_fs::Tables| t.spot(fd, true, false);
        let piece = cx.fs.turn(thread.tid, spot, |t| {
            let mut pieces = || {
                while done < end {
                    let start = t.read_position(fd, None)?;
                    let at = addr.wrapping_add(done);
                    let got = t.read_with(fd, start, piece(at, end - done), |src| {
                        memory::copy_to(pt, mem, at, src).is_ok()
                    })?;
                    match got {
                        Some(0) => return Ok(true),
                        Some(n) => {
                            t.set_offset(fd, start + n as u64)?;
                            done += n as u64;
                        }
                        None => return Ok(false),
                    }
                }
                t.read_position(fd, None).map(|_| done == len)
            };
            let over = pieces();
            let goes_on = matches!(over, Ok(false) | Err(Error::Wait));
            (over, goes_on && done != 0)
        });
        if done != from {
            faults = 0;
        }
        match piece.flatten() {
            Ok(true) => return done as i64,
            // Whole, or the page to go on in is missing.
            Ok(false) if done == end => {}
            Ok(false) => {
                let at = addr.wrapping_add(done);
                if faults == FAULTS_MAX || cx.pager.page_in(pt, mem, at, true) != Paged::Done {
                    return if done == 0 { -EFAULT } else { done as i64 };
                }
                faults += 1;
            }
            Err(Error::Wait) => {
                thread.done = done as u32; // at most `MAX_COUNT`
                return VOLUME;
            }
            Err(e) => return short(done, e),
        }
        if done == end && cx.services.wanted(cell) {
            thread.done = done as u32;
            return OWN_PIECE;
        }
    }
}

/// `write`/`pwrite64` (with `offset`) to the console or a file.
pub(crate) fn write<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u64,
    addr: u64,
    len: u64,
    offset: Option<u64>,
) -> i64 {
    let fd = fd as u32;
    match cx.fs.look(|t| t.kind(fd)) {
        Ok(Kind::File | Kind::Dir) => {
            let n = write_file(cx, thread, cell, fd, addr, len, offset);
            written(cx, thread, fd, n)
        }
        Ok(Kind::Pipe) if offset.is_none() => poll::write_pipe(cx, fd, addr, len, &mut thread.done),
        Ok(Kind::Socket) if offset.is_none() => sockets::send(cx, fd, addr, len, &mut thread.done),
        Ok(Kind::Console) if offset.is_none() => console(cx, thread, cell, addr, len),
        _ if thread.done != 0 => moved(thread),
        Err(e) => err(e),
        // Opened with `O_PATH`: no input or output.
        Ok(Kind::Handle | Kind::Link) => -EBADF,
        // What it is given is not looked at.
        Ok(Kind::Device(d)) => match cx.fs.look(|t| t.status_flags(fd)) {
            Ok(f) if u64::from(f) & O_ACCMODE == 0 => -EBADF,
            _ if d == Device::Full && len != 0 => -ENOSPC,
            _ => len.min(MAX_COUNT) as i64,
        },
        Ok(_) if offset.is_some() => -ESPIPE,
        Ok(Kind::Pipe | Kind::Socket | Kind::Console) => -ESPIPE, // answered above
        Ok(Kind::Event) => poll::write_event(cx, fd, addr, len),
        Ok(Kind::Epoll) => -EINVAL,
    }
}

/// One entry of a `writev`, whose end [`written`] sees to once for all.
pub(crate) fn write_entry<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u64,
    addr: u64,
    len: u64,
) -> i64 {
    match cx.fs.look(|t| t.kind(fd as u32)) {
        Ok(Kind::File | Kind::Dir) => write_file(cx, thread, cell, fd as u32, addr, len, None),
        _ => write(cx, thread, cell, fd, addr, len, None),
    }
}

/// [`write`] to a file, stopping as [`read_file`] does.
#[inline(never)]
fn write_file<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u32,
    addr: u64,
    len: u64,
    offset: Option<u64>,
) -> i64 {
    let len = len.min(MAX_COUNT);
    let mut done = u64::from(core::mem::take(&mut thread.done));
    let mut start = match cx.fs.look(|t| t.write_position(fd, offset)) {
        // The offset has passed what was moved before a wait.
        Ok(at) if offset.is_none() => at.wrapping_sub(done),
        Ok(at) => at,
        Err(e) => return short(done, e),
    };
    if cx.fs.is_shared() && !cx.own_tables() {
        return short(done, Error::NoSpace); // as without memory for a block
    }
    // One copy per block of the file, so that others see it whole (spec
    // `files`): from two pages of the cell, unless the second is missing.
    let (mut stops, mut faults, mut look) = (None, 0, done + LOOK);
    let crew = cx.fs.alone().is_none();
    let mut whole = true;
    while done < len {
        if done >= look {
            if cx.services.wanted(cell) {
                stops = Some(if offset.is_none() { OWN_PIECE } else { PIECE });
                break;
            }
            look = done + LOOK;
        }
        let at = addr.wrapping_add(done);
        let page = piece(at, len - done);
        let n = match whole {
            true => piece(start.wrapping_add(done), len - done),
            false => page,
        };
        // A piece takes at most one new block and the holes before it,
        // counted against the cell's memory (design D4 of
        // `add-cell-hierarchy`).
        let (most, copies) = cx.fs.look(|t| t.write_cost(fd, start.wrapping_add(done)));
        let before = cx.held();
        let shared = |fs: &rhizo_fs::Tables| fs.write_cost(fd, start.wrapping_add(done)).1;
        let copy = if copies { cx.start_copy(shared) } else { None };
        let room = match (most, copies) {
            _ if let Some(copy) = copy => copy.has_room(),
            (0, true) if !cx.reserved() => cx.copy_block(),
            (0, _) => cx.has_counted(page as u64),
            _ => cx.store(most),
        };
        if !room {
            if done == 0 {
                return -ENOSPC;
            }
            break;
        }
        let mut missing = at;
        let mut again = false;
        let wrote = cx.copying(|cx| {
            let (pt, mem) = (&cx.pt, &mut *cx.mem);
            if most > 0 || copies {
                cx.fs.spare(1);
            }
            let spot = |t: &rhizo_fs::Tables| t.spot(fd, offset.is_none(), true);
            let wrote = cx.fs.turn(thread.tid, spot, |t| {
                let to = start.wrapping_add(done);
                // Another process may have changed the file since the look, or
                // moved the offset.
                again = crew && {
                    let cost = t.write_cost(fd, to);
                    let moved = offset.is_none() && t.write_position(fd, None) != Ok(to);
                    moved || cost != (0, false) && cost != (most, copies)
                };
                if again {
                    return (Ok(None), done != 0);
                }
                let wrote = t.write_with(fd, to, n, |dst| {
                    let copied = memory::copy_whole(pt, mem, at, dst);
                    copied.map_err(|fault| missing = fault.0).is_ok()
                });
                let end = match wrote {
                    Ok(Some(n)) => done + n as u64,
                    _ => done,
                };
                if crew && end != done && offset.is_none() {
                    let _ = t.set_offset(fd, start.wrapping_add(end));
                }
                (wrote, end != 0 && end < len)
            });
            wrote.flatten()
        });
        cx.end_copy(copy);
        cx.settle(most, before);
        if again {
            if offset.is_none() {
                match cx.fs.look(|t| t.write_position(fd, None)) {
                    Ok(at) => start = at.wrapping_sub(done),
                    Err(e) => return short(done, e),
                }
            }
            look = done; // it stops there if its slice is over
            continue;
        }
        match wrote {
            Ok(Some(n)) => (done, faults, whole) = (done + n as u64, 0, true),
            Ok(None) => {
                if faults < FAULTS_MAX
                    && cx.pager.page_in(&cx.pt, cx.mem, missing, false) == Paged::Done
                {
                    faults += 1;
                } else if n > page {
                    whole = false;
                } else if done == 0 {
                    return -EFAULT;
                } else {
                    break;
                }
                // Another cell may have appended to the file meanwhile.
                if done == 0
                    && let Ok(at) = cx.fs.look(|t| t.write_position(fd, offset))
                {
                    start = at;
                }
            }
            Err(Error::Wait) => {
                stops = Some(VOLUME);
                break;
            }
            Err(Error::NoMemory) if done == 0 => return -ENOSPC,
            Err(e) if done == 0 => return err(e),
            Err(_) => break,
        }
    }
    if offset.is_none() && !crew {
        let _ = cx.fs.on(|t| t.set_offset(fd, start.wrapping_add(done)));
    }
    if let Some(result) = stops {
        thread.done = done as u32; // at most `MAX_COUNT`
        return result;
    }
    done as i64
}

/// What a write on `fd` that gave `result` returns: with `O_SYNC` or
/// `O_DSYNC` on a volume, once its bytes are durable. They are so too before
/// the call waits for the disk again, as a signal may end it there, or stops
/// between two pieces, as a close may.
pub(crate) fn written<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    fd: u32,
    result: i64,
) -> i64 {
    if cx.fs.look(|t| t.syncs(fd, O_DSYNC as u32))
        && (result > 0 || matches!(result, VOLUME | PIECE | OWN_PIECE) && thread.done != 0)
    {
        return commit(cx, thread, fd, result);
    }
    result
}

/// `result`, returned once every change so far to the volume `fd` is open on
/// is durable; at once for files in memory.
#[cold]
#[inline(never)]
fn commit<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    fd: u32,
    result: i64,
) -> i64 {
    match cx.fs.look(|t| t.sync(fd)) {
        Ok(None) => result,
        Ok(Some((mount, number))) => {
            thread.wait = Wait::Commit {
                result,
                mount,
                number,
            };
            COMMIT
        }
        Err(e) => {
            thread.done = 0;
            err(e)
        }
    }
}

/// Console output of cell `cell` in small steps, so a fault reports what
/// was written; each step goes to the cell's observers too. It gives up the
/// CPU between two pieces as [`write_file`] does.
fn console<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    base: u64,
    len: u64,
) -> i64 {
    let len = len.min(MAX_COUNT);
    let mut off = u64::from(core::mem::take(&mut thread.done));
    let mut look = off + SMALL_LOOK;
    cx.services.expect_output(len.saturating_sub(off));
    while off < len {
        if off >= look {
            if cx.services.wanted(cell) {
                cx.services.less_output();
                thread.done = off as u32; // at most `MAX_COUNT`
                return PIECE;
            }
            look = off + SMALL_LOOK;
        }
        let n = (len - off).min(CHUNK as u64) as usize;
        let mut buf = [0u8; CHUNK];
        if cx.read(base.wrapping_add(off), &mut buf[..n]).is_err() {
            cx.services.less_output();
            return if off == 0 { -EFAULT } else { off as i64 };
        }
        cx.services.write_bytes(&buf[..n]);
        let party = cx.party(cell);
        cx.net.output(party, &buf[..n]);
        off += n as u64;
    }
    off as i64
}

pub(crate) fn openat<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    cell: &Cell,
    dir: u64,
    addr: u64,
    flags: u64,
) -> i64 {
    // As on Linux, `O_PATH` leaves out every flag but these.
    let flags = match flags & O_PATH {
        0 => flags,
        _ => flags & (O_PATH | arch.o_directory() | arch.o_nofollow() | O_CLOEXEC),
    };
    let mut run = || -> Result<i64, i64> {
        if flags & O_CREAT != 0 && flags & arch.o_directory() != 0 {
            return Err(-EINVAL);
        }
        let dir = dirfd(dir)?;
        let name = path(cx, addr)?;
        let access = flags & O_ACCMODE;
        if access == 3 {
            return Err(-EINVAL);
        }
        if name == GENERATION {
            return generation(cx, cell, access, flags);
        }
        if name == proc::EXE {
            return proc::exe(cx, flags);
        }
        if name == proc::MAPS {
            return proc::maps(cx, cell, flags);
        }
        let how = OpenFlags {
            read: access != 1,
            write: access != 0,
            create: flags & O_CREAT != 0,
            exclusive: flags & O_EXCL != 0,
            truncate: flags & O_TRUNC != 0,
            append: flags & O_APPEND != 0,
            directory: flags & arch.o_directory() != 0,
            nofollow: flags & arch.o_nofollow() != 0,
        };
        let most = if how.create { NAME_BYTES } else { 0 };
        let before = cx.held();
        if most != 0 && !cx.store(most) {
            return Err(-ENOSPC);
        }
        let kept = (flags & (O_ACCMODE | O_APPEND | O_SYNC | O_PATH)) as u32;
        let spot = |t: &rhizo_fs::Tables| match how.truncate {
            true => t.spot_at(dir, &name),
            false => rhizo_fs::Spot::NONE,
        };
        let opened = cx.copying(|cx| {
            let open = |t: &mut rhizo_fs::Tables| (t.open(dir, &name, how, kept), false);
            cx.fs.turn(0, spot, open).flatten()
        });
        cx.settle(most, before);
        let fd = match opened {
            Ok(fd) => fd,
            // An entry of `/run/rhizo` (design D9 of `add-cell-hierarchy`).
            Err(Error::NoDevice) => match cx.fs.look(|t| t.rhizo_entry(dir, &name)) {
                // A cell handle's entry opened with `O_PATH`: a descriptor
                // only signals go through (design D8 of `add-signals`).
                Ok(rhizo_fs::Kept::Grant(g)) if flags & O_PATH != 0 => {
                    return handle_fd(cx, cell, g, &name, flags);
                }
                Ok(rhizo_fs::Kept::Generation) => return generation(cx, cell, access, flags),
                Ok(entry) => {
                    let nonblock = flags & O_NONBLOCK != 0;
                    let cloexec = flags & O_CLOEXEC != 0;
                    let label = name.rsplit(|&b| b == b'/').next().unwrap_or_default();
                    let how = (access, nonblock, cloexec);
                    let id = cx.party(cell.id);
                    return Ok(crate::packets::open(cx, id, entry, label, how));
                }
                Err(_) => return Err(err(Error::NoDevice)),
            },
            Err(e) => return Err(err(e)),
        };
        if flags & O_CLOEXEC != 0 {
            let _ = cx.fs.on(|t| t.cloexec(fd, Some(true)));
        }
        Ok(fd as i64)
    };
    run().unwrap_or_else(|e| e)
}

/// `O_PATH`, the same on both architectures.
pub(crate) const O_PATH: u64 = rhizo_fs::O_PATH_FLAG as u64;

/// A descriptor of the entry `name` of grant `g` (its last component the
/// handle's label), opened with `O_PATH`: `ENXIO` unless it is a cell
/// handle still the cell's under that label. Its object counts as a file
/// block against the cell's memory, as an event counter's does.
fn handle_fd<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: &Cell,
    g: u32,
    name: &[u8],
    flags: u64,
) -> Result<i64, i64> {
    const ENXIO: i64 = 6;
    let label = name.rsplit(|&b| b == b'/').next().unwrap_or_default();
    let id = cx.party(cell.id);
    let on_cell = cx
        .net
        .handles()
        .and_then(|hs| hs.grants.entry(id, label, g))
        .is_some_and(|x| matches!(x.object(), rhizo_cap::Object::Cell(_)));
    if !on_cell {
        return Err(-ENXIO);
    }
    let before = cx.held();
    if !cx.store(FILE_BLOCK) {
        return Err(-ENOMEM);
    }
    let opened = cx.fs.on(|t| t.handle_fd(label, flags & O_CLOEXEC != 0));
    cx.settle(FILE_BLOCK, before);
    Ok(opened.map_err(err)?.into())
}

/// Where a cell reads its copy generation (design D22 of
/// `add-cell-hierarchy`), by this absolute path only.
const GENERATION: &[u8] = b"/run/rhizo/generation";

/// Opens the cell's copy generation: 8 bytes, little endian, as they are
/// when it is opened, in a file of its own that no name refers to. Read
/// only (`EROFS`).
fn generation<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: &Cell,
    access: u64,
    flags: u64,
) -> Result<i64, i64> {
    const EROFS: i64 = 30;
    if access != 0 || flags & (O_CREAT | O_TRUNC) != 0 {
        return Err(-EROFS);
    }
    let before = cx.held();
    let most = FILE_BLOCK + rhizo_fs::SLOT_COST;
    if !cx.store(most) {
        return Err(-ENOSPC);
    }
    cx.fs.spare(1);
    let opened = cx
        .fs
        .on(|t| t.open_data(&cell.generation.to_le_bytes(), (flags & O_PATH) as u32));
    cx.settle(most, before);
    let fd = opened.map_err(err)?;
    if flags & O_CLOEXEC != 0 {
        let _ = cx.fs.on(|t| t.cloexec(fd, Some(true)));
    }
    Ok(fd.into())
}

pub(crate) fn close<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
) -> i64 {
    let before = cx.held();
    let closed = cx.copying(|cx| cx.fs.on(|t| t.close(fd as u32)));
    cx.settle(0, before);
    match closed {
        Ok(()) => 0,
        Err(e) => err(e),
    }
}

/// Whether a `close_range` only marks its descriptors close-on-exec, or
/// `None` if its arguments are not valid. With `CLOSE_RANGE_UNSHARE` the
/// caller gets a table of descriptors of its own: the one it has if it is
/// the cell's only thread (`alone`), and refused otherwise, as threads have
/// one between them.
pub(crate) fn close_range_flags(first: u32, last: u32, flags: u32, alone: bool) -> Option<bool> {
    const UNSHARE: u32 = 2;
    const CLOEXEC: u32 = 4;
    let known = if alone { UNSHARE | CLOEXEC } else { CLOEXEC };
    (first <= last && flags & !known == 0).then_some(flags & CLOEXEC != 0)
}

pub(crate) fn close_range<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    first: u32,
    last: u32,
) -> i64 {
    let before = cx.held();
    let closed = cx.copying(|cx| cx.fs.on(|t| t.close_range(first, last)));
    cx.settle(0, before);
    closed.map_or_else(err, |()| 0)
}

pub(crate) fn lseek<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
    offset: u64,
    whence: u64,
) -> i64 {
    let whence = match whence {
        0 => Whence::Set,
        1 => Whence::Current,
        2 => Whence::End,
        _ => return -EINVAL,
    };
    match cx.fs.look(|t| t.kind(fd as u32)) {
        Err(e) => err(e),
        Ok(kind @ (Kind::File | Kind::Dir)) => {
            // A directory's place may go.
            let before = (kind == Kind::Dir).then(|| cx.held());
            let spot = |t: &rhizo_fs::Tables| t.spot(fd as u32, true, false);
            let seek = |t: &mut rhizo_fs::Tables| t.seek(fd as u32, offset as i64, whence);
            let at = cx.fs.turn(0, spot, |t| (seek(t), false)).flatten();
            if let Some(before) = before {
                cx.settle(0, before);
            }
            match at {
                Ok(at) => at as i64,
                Err(e) => err(e),
            }
        }
        Ok(Kind::Handle) => -EBADF,
        // No place to go to, as on Linux.
        Ok(Kind::Device(_)) => 0,
        Ok(_) => -ESPIPE,
    }
}

pub(crate) fn ftruncate<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    fd: u64,
    len: u64,
) -> i64 {
    match cx.fs.look(|t| t.kind(fd as u32)) {
        Err(e) => err(e),
        Ok(Kind::File) if (len as i64) >= 0 => {
            let cost = |fs: &rhizo_fs::Tables| fs.truncate_cost(fd as u32, len);
            let crew = cx.fs.alone().is_none();
            let cut = loop {
                let (most, copies) = cx.fs.look(cost);
                let copy = cx.start_copy(|fs| cost(fs).1);
                let room = match copy {
                    Some(copy) => copy.has_room(),
                    None if most > 0 => cx.store(most),
                    None => cx.reserved() || !copies || cx.copy_block(),
                };
                if !room {
                    return -ENOSPC;
                }
                let before = cx.held();
                let mut again = false;
                let cut = cx.copying(|cx| {
                    if most > 0 || copies {
                        cx.fs.spare(1);
                    }
                    let spot = |t: &rhizo_fs::Tables| t.spot(fd as u32, false, true);
                    let cut = cx.fs.turn(0, spot, |t| {
                        // Another process may have changed it since the look.
                        again = crew && {
                            let cost = cost(t);
                            cost != (0, false) && cost != (most, copies)
                        };
                        let cut = match again {
                            true => Ok(()),
                            false => t.truncate(fd as u32, len),
                        };
                        (cut, false)
                    });
                    cut.flatten()
                });
                cx.end_copy(copy);
                cx.settle(most, before);
                if !again {
                    break cut;
                }
                if cx.services.wanted(cell) {
                    return PIECE; // made again
                }
            };
            match cut {
                Ok(()) => 0,
                // As a write without memory.
                Err(Error::NoMemory) => -ENOSPC,
                Err(e) => err(e),
            }
        }
        Ok(Kind::Handle) => -EBADF,
        Ok(_) => -EINVAL,
    }
}

/// `fsync`/`fdatasync`: waits for a volume's changes; files in memory have
/// nothing to wait for, and pipes, sockets and other objects cannot be
/// synced.
pub(crate) fn fsync<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    fd: u64,
) -> i64 {
    match cx.fs.look(|t| t.kind(fd as u32)) {
        Ok(Kind::File | Kind::Dir) => commit(cx, thread, fd as u32, 0),
        Ok(Kind::Console) => 0,
        Ok(Kind::Handle) => -EBADF,
        Ok(_) => -EINVAL,
        Err(e) => err(e),
    }
}

/// `dup` (`min` 0), `fcntl(F_DUPFD)` (`min`), `dup2`/`dup3` (`exact`).
pub(crate) fn dup<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
    min: u64,
    exact: bool,
    cloexec: bool,
) -> i64 {
    if min >= rhizo_fs::FD_MAX as u64 {
        return if exact { -EBADF } else { -EINVAL };
    }
    // `dup2` may close what `min` held.
    let before = cx.held();
    let duped = cx.copying(|cx| cx.fs.on(|t| t.dup(fd as u32, min as u32, exact, cloexec)));
    cx.settle(0, before);
    match duped {
        Ok(new) => new as i64,
        Err(e) => err(e),
    }
}

/// Whether [`dup3`] with these arguments puts a file in place of `new`.
pub(crate) fn can_dup3<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    old: u64,
    new: u64,
    flags: u64,
) -> bool {
    old != new && flags & !O_CLOEXEC == 0 && cx.fs.look(|t| t.kind(old as u32)).is_ok()
}

pub(crate) fn dup3<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    old: u64,
    new: u64,
    flags: u64,
) -> i64 {
    if old == new || flags & !O_CLOEXEC != 0 {
        return -EINVAL;
    }
    dup(cx, old, new, true, flags != 0)
}

/// The `ioctl` requests known, all on a descriptor's flags.
pub(crate) const FIONBIO: u64 = 0x5421;
pub(crate) const FIONCLEX: u64 = 0x5450;
pub(crate) const FIOCLEX: u64 = 0x5451;

/// `ioctl`: the generic descriptor requests (the same numbers on both
/// architectures) that CPython's sockets and `os.set_inheritable` make:
/// `FIONBIO` (non-blocking mode, as `F_SETFL` with `O_NONBLOCK`), `FIOCLEX`
/// and `FIONCLEX` (close-on-exec). There are no terminals or devices: any
/// other request is `ENOTTY`.
pub(crate) fn ioctl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
    request: u64,
    arg: u64,
) -> i64 {
    let fd32 = fd as u32;
    let done = |r: Result<(), Error>| r.map_or_else(err, |()| 0);
    if cx.fs.look(|t| t.kind(fd32)) == Ok(Kind::Handle) {
        return -EBADF;
    }
    match request {
        FIONBIO => {
            let mut on = [0u8; 4];
            if cx.read(arg, &mut on).is_err() {
                return -EFAULT;
            }
            done(cx.fs.on(|t| {
                let flags = t.status_flags(fd32)?;
                let flags = match u32::from_le_bytes(on) {
                    0 => flags & !rhizo_fs::O_NONBLOCK_FLAG,
                    _ => flags | rhizo_fs::O_NONBLOCK_FLAG,
                };
                t.set_status_flags(fd32, flags)
            }))
        }
        FIOCLEX | FIONCLEX => done(
            cx.fs
                .on(|t| t.cloexec(fd32, Some(request == FIOCLEX)))
                .map(|_| ()),
        ),
        _ => -ENOTTY,
    }
}

pub(crate) fn fcntl<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    who: (u32, u32),
    fd: u64,
    cmd: u64,
    arg: u64,
) -> i64 {
    const FD_CLOEXEC: u64 = 1;
    let fd32 = fd as u32;
    let done = |r: Result<i64, Error>| r.unwrap_or_else(err);
    match cmd {
        0 => dup(cx, fd, arg, false, false),   // F_DUPFD
        1030 => dup(cx, fd, arg, false, true), // F_DUPFD_CLOEXEC
        1 => done(cx.fs.on(|t| t.cloexec(fd32, None)).map(i64::from)), // F_GETFD
        2 => done(
            cx.fs
                .on(|t| t.cloexec(fd32, Some(arg & FD_CLOEXEC != 0)))
                .map(|_| 0),
        ), // F_SETFD
        3 => done(cx.fs.look(|t| t.status_flags(fd32)).map(i64::from)), // F_GETFL
        4 => done(
            cx.fs
                .on(|t| t.set_status_flags(fd32, arg as u32))
                .map(|_| 0),
        ), // F_SETFL
        5..=7 | 36..=38 => locks::fcntl(cx, who, fd32, cmd, arg),
        _ => match cx.fs.look(|t| t.kind(fd32)) {
            Err(e) => err(e),
            Ok(Kind::Handle) => -EBADF,
            Ok(_) => -EINVAL,
        },
    }
}

/// `struct stat` in each architecture's layout; `None` is the console.
/// Inode number, mode, links and size of what `stat` describes (`None`:
/// the console).
fn stat_fields(stat: Option<Stat>) -> (u64, u64, u32, u64) {
    const S_IFIFO: u64 = 0o010_000;
    const S_IFCHR: u64 = 0o020_000;
    const S_IFDIR: u64 = 0o040_000;
    const S_IFREG: u64 = 0o100_000;
    const S_IFLNK: u64 = 0o120_000;
    const S_IFSOCK: u64 = 0o140_000;
    match stat {
        None => (1, S_IFCHR | 0o620, 1, 0),
        Some(s) => match s.kind {
            Kind::Dir => (s.ino, S_IFDIR | 0o755, s.links, s.size),
            Kind::Pipe => (s.ino, S_IFIFO | 0o600, s.links, s.size),
            Kind::Socket => (s.ino, S_IFSOCK | 0o777, s.links, s.size),
            Kind::Device(_) => (s.ino, S_IFCHR | 0o666, s.links, s.size),
            Kind::Link => (s.ino, S_IFLNK | 0o777, s.links, s.size),
            Kind::Event | Kind::Epoll => (s.ino, 0o600, s.links, s.size),
            _ => (s.ino, S_IFREG | 0o644, s.links, s.size),
        },
    }
}

/// The minor number of a device file; the major is 1.
fn minor(kind: Kind) -> Option<u32> {
    match kind {
        Kind::Device(d) => Some(d.minor()),
        _ => None,
    }
}

fn stat_bytes(arch: Arch, stat: Option<Stat>) -> ([u8; 144], usize) {
    let (ino, mode, links, size) = stat_fields(stat);
    let device = stat.map_or(0, |s| minor(s.kind).map_or(0, |n| 1 << 8 | u64::from(n)));
    let blocks = size.div_ceil(512);
    let mut st = [0u8; 144];
    let mut set =
        |at: usize, v: u64, n: usize| st[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
    set(8, ino, 8);
    set(48, size, 8);
    set(64, blocks, 8);
    let len = match arch {
        // st_dev, st_ino, st_nlink (8), st_mode (4), ..., st_rdev at 40,
        // st_blksize at 56
        Arch::X86_64 => {
            set(16, u64::from(links), 8);
            set(24, mode, 4);
            set(40, device, 8);
            set(56, 4096, 8);
            144
        }
        // st_dev, st_ino, st_mode (4) at 16, st_nlink (4), ..., st_rdev at
        // 32, st_blksize (4) at 56
        Arch::Aarch64 => {
            set(16, mode, 4);
            set(20, u64::from(links), 4);
            set(32, device, 8);
            set(56, 4096, 4);
            128
        }
    };
    (st, len)
}

pub(crate) fn fstat<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    fd: u64,
    addr: u64,
) -> i64 {
    match cx.fs.look(|t| t.fstat(fd as u32)) {
        Ok(stat) => {
            let (st, len) = stat_bytes(arch, stat);
            put(cx, addr, &st[..len])
        }
        Err(e) => err(e),
    }
}

/// `newfstatat`, and `stat`/`lstat` (with `AT_FDCWD`).
pub(crate) fn newfstatat<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    dir: u64,
    addr: u64,
    out: u64,
    flags: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        let stat = stat_at(cx, dir, addr, flags)?;
        let (st, len) = stat_bytes(arch, stat);
        Ok(put(cx, out, &st[..len]))
    };
    run().unwrap_or_else(|e| e)
}

/// What `dir` and the path at `addr` name (`AT_EMPTY_PATH` in `flags`:
/// `dir` itself; `AT_SYMLINK_NOFOLLOW`: a link itself).
fn stat_at<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    dir: u64,
    addr: u64,
    flags: u64,
) -> Result<Option<Stat>, i64> {
    let dir = dirfd(dir)?;
    let name = path(cx, addr)?;
    if name.is_empty() && flags & AT_EMPTY_PATH != 0 {
        return match dir {
            Some(fd) => cx.fs.look(|t| t.fstat(fd)).map_err(err),
            None => Ok(Some(cx.fs.look(|t| t.stat(None, b".")).map_err(err)?)),
        };
    }
    let stat = match flags & AT_SYMLINK_NOFOLLOW {
        0 => cx.fs.look(|t| t.stat(dir, &name)),
        _ => cx.fs.look(|t| t.lstat(dir, &name)),
    };
    Ok(Some(stat.map_err(err)?))
}

/// `statx`: the fields of `newfstatat` (`STATX_BASIC_STATS`); times are
/// zero, as there, and no attribute is known.
pub(crate) fn statx<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
) -> i64 {
    const STATX_BASIC_STATS: u32 = 0x7ff;
    let mut run = || -> Result<i64, i64> {
        let stat = stat_at(cx, a[0], a[1], a[2])?;
        let (ino, mode, links, size) = stat_fields(stat);
        let mut stx = [0u8; 256];
        stx[..4].copy_from_slice(&STATX_BASIC_STATS.to_le_bytes());
        stx[4..8].copy_from_slice(&4096u32.to_le_bytes()); // stx_blksize
        stx[16..20].copy_from_slice(&links.to_le_bytes());
        stx[28..30].copy_from_slice(&(mode as u16).to_le_bytes());
        stx[32..40].copy_from_slice(&ino.to_le_bytes());
        stx[40..48].copy_from_slice(&size.to_le_bytes());
        stx[48..56].copy_from_slice(&size.div_ceil(512).to_le_bytes());
        if let Some(n) = stat.and_then(|s| minor(s.kind)) {
            stx[128..132].copy_from_slice(&1u32.to_le_bytes()); // stx_rdev_major
            stx[132..136].copy_from_slice(&n.to_le_bytes());
        }
        Ok(put(cx, a[4], &stx))
    };
    run().unwrap_or_else(|e| e)
}

/// `faccessat`/`faccessat2`/`access`: cells run as root, so only execute permission on a
/// file (whose mode has no execute bit) is refused.
pub(crate) fn faccessat<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    dir: u64,
    addr: u64,
    mode: u64,
    flags: u64,
) -> i64 {
    const X_OK: u64 = 1;
    let mut run = || -> Result<i64, i64> {
        if mode & !7 != 0 {
            return Err(-EINVAL);
        }
        let kind = stat_at(cx, dir, addr, flags & AT_SYMLINK_NOFOLLOW)?.map(|s| s.kind);
        Ok(
            if mode & X_OK != 0 && matches!(kind, Some(Kind::File | Kind::Device(_))) {
                -EACCES
            } else {
                0
            },
        )
    };
    run().unwrap_or_else(|e| e)
}

/// `fchmodat`/`chmod`: files keep fixed modes, so a change of mode of a
/// file that exists succeeds and changes nothing.
pub(crate) fn fchmodat<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    dir: u64,
    addr: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        let dir = dirfd(dir)?;
        let name = path(cx, addr)?;
        cx.fs.look(|t| t.stat(dir, &name)).map_err(err)?;
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}

/// `utimensat(dirfd, path, times, flags)`: files keep no times, so setting
/// those of a file that exists succeeds and changes nothing. Without a path,
/// of `dirfd` itself.
pub(crate) fn utimensat<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    [dir, addr, times, flags, ..]: [u64; 6],
) -> i64 {
    const UTIME_NOW: u64 = (1 << 30) - 1;
    const UTIME_OMIT: u64 = (1 << 30) - 2;
    let mut run = || -> Result<i64, i64> {
        if times != 0 {
            let mut both = [0u8; 32];
            cx.read(times, &mut both).map_err(|_| -EFAULT)?;
            for ns in [&both[8..16], &both[24..]] {
                let ns = u64::from_le_bytes(ns.try_into().unwrap_or_default());
                if ns >= 1_000_000_000 && ns != UTIME_NOW && ns != UTIME_OMIT {
                    return Err(-EINVAL);
                }
            }
        }
        if flags & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH) != 0 {
            return Err(-EINVAL);
        }
        if addr == 0 {
            let fd = dirfd(dir)?.ok_or(-EFAULT)?;
            cx.fs.look(|t| t.fstat(fd)).map_err(err)?;
        } else {
            stat_at(cx, dir, addr, flags)?;
        }
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}

pub(crate) fn getdents64<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
    addr: u64,
    count: u64,
) -> i64 {
    const DT_FIFO: u8 = 1;
    const DT_CHR: u8 = 2;
    const DT_DIR: u8 = 4;
    const DT_REG: u8 = 8;
    const DT_SOCK: u8 = 12;
    const DT_LNK: u8 = 10;
    let count = count.min(DIRENTS_MAX);
    let mut out = Vec::new();
    let mut full = false;
    let emit = |e: &DirEntry| {
        // d_ino, d_off, d_reclen, d_type, name, NUL, padded to 8 bytes.
        let reclen = (19 + e.name.len() + 1).next_multiple_of(8);
        if (out.len() + reclen) as u64 > count {
            full = true;
            return false;
        }
        out.extend_from_slice(&e.ino.to_le_bytes());
        out.extend_from_slice(&e.next.to_le_bytes());
        out.extend_from_slice(&(reclen as u16).to_le_bytes());
        out.push(match e.kind {
            Kind::Dir => DT_DIR,
            Kind::File => DT_REG,
            Kind::Console | Kind::Device(_) => DT_CHR,
            Kind::Socket => DT_SOCK,
            Kind::Link => DT_LNK,
            Kind::Pipe => DT_FIFO,
            Kind::Event | Kind::Epoll | Kind::Handle => 0,
        });
        out.extend_from_slice(&e.name);
        out.resize(out.len() + reclen - 19 - e.name.len(), 0);
        true
    };
    // Its place in the directory counts against the cell's memory (spec
    // `isolation`). A cell with none left, which may be about to remove its
    // files, still reads what needs no place.
    let before = cx.held();
    let counted = if cx.store(PLACE_MAX) { PLACE_MAX } else { 0 };
    // The place is its turn until the entries are with the cell.
    let spot = |t: &rhizo_fs::Tables| t.spot(fd as u32, true, false);
    let read = cx.fs.turn(0, spot, |t| {
        let was = t.dir_place(fd as u32);
        let read = match counted {
            0 => t.read_dir_to_end(fd as u32, emit),
            _ => t.read_dir(fd as u32, emit).map(Some),
        };
        ((was, read), true)
    });
    let (was, read) = match read {
        Ok(read) => read,
        Err(e) => (Err(e), Err(e)),
    };
    let done = match read {
        Err(e) => err(e),
        Ok(None) => -ENOMEM,
        Ok(Some(0)) if full => -EINVAL, // the next entry does not fit
        Ok(Some(_)) => match cx.write(addr, &out) {
            Ok(()) => out.len() as i64,
            Err(_) => {
                // The next answer has the entries this one lost.
                if let Ok(was) = was {
                    cx.fs.on(|t| t.set_dir_place(fd as u32, was));
                }
                -EFAULT
            }
        },
    };
    cx.settle(counted, before);
    done
}

pub(crate) fn mkdirat<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    dir: u64,
    addr: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        let dir = dirfd(dir)?;
        let name = path(cx, addr)?;
        let before = cx.held();
        if !cx.store(NAME_BYTES) {
            return Err(-ENOSPC);
        }
        let made = cx.copying(|cx| cx.fs.on(|t| t.mkdir(dir, &name)));
        cx.settle(NAME_BYTES, before);
        made.map_err(err)?;
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}

pub(crate) fn unlinkat<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    dir: u64,
    addr: u64,
    flags: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        if flags & !AT_REMOVEDIR != 0 {
            return Err(-EINVAL);
        }
        let dir = dirfd(dir)?;
        let name = path(cx, addr)?;
        let before = cx.held();
        let gone = cx.copying(|cx| {
            cx.fs
                .on(|t| t.unlink(dir, &name, flags & AT_REMOVEDIR != 0))
        });
        cx.settle(0, before);
        gone.map_err(err)?;
        // A cell handle unlinked from `/run/rhizo/cell/` (design D9 of
        // `add-cell-hierarchy`).
        if cx.fs.look(|t| t.has_dropped()) {
            let cell = cx.party(cell);
            crate::packets::drop_entries(cx, cell);
        }
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}

pub(crate) fn renameat<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
    flags: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        if flags & !RENAME_NOREPLACE != 0 {
            return Err(-EINVAL);
        }
        let (from_dir, to_dir) = (dirfd(a[0])?, dirfd(a[2])?);
        let (from, to) = (path(cx, a[1])?, path(cx, a[3])?);
        // The new name may be longer than the old one.
        let before = cx.held();
        if !cx.store(NAME_BYTES) {
            return Err(-ENOSPC);
        }
        let moved = cx.copying(|cx| match flags {
            0 => cx.fs.on(|t| t.rename(from_dir, &from, to_dir, &to)),
            _ => cx.fs.on(|t| t.rename_new(from_dir, &from, to_dir, &to)),
        });
        cx.settle(NAME_BYTES, before);
        moved.map_err(err)?;
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}

pub(crate) fn getcwd<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    size: u64,
) -> i64 {
    let mut cwd = match cx.fs.look(|t| t.getcwd()) {
        Ok(cwd) => cwd,
        Err(e) => return err(e),
    };
    cwd.push(0);
    if (cwd.len() as u64) > size {
        return -ERANGE;
    }
    match cx.write(addr, &cwd) {
        Ok(()) => cwd.len() as i64,
        Err(_) => -EFAULT,
    }
}

pub(crate) fn chdir<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        let name = path(cx, addr)?;
        cx.copying(|cx| cx.fs.on(|t| t.chdir(&name))).map_err(err)?;
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}
