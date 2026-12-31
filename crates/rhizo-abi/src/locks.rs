//! `flock` and the record locks of `fcntl` (change `add-file-locks`).

use super::*;
use rhizo_fs::{Error, Held, Holder, LAST, Range};

const F_RDLCK: u16 = 0;
const F_WRLCK: u16 = 1;
const F_UNLCK: u16 = 2;
const EOVERFLOW: i64 = 75;

/// Runs `op` on the cell's files with room for what a lock through `fd`, a
/// `flock` one or a range, may take, or without it (`false`).
fn with_room<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>, R>(
    cx: &mut Context<'_, F, M, T, A, S>,
    (fd, flock): (u32, bool),
    op: impl FnOnce(&mut rhizo_fs::Tables, bool) -> R,
) -> R {
    let (before, most) = (cx.held(), cx.fs.look(|t| t.lock_room(fd, flock)));
    let room = cx.store(most);
    let done = cx.fs.on(|t| op(t, room));
    cx.settle(if room { most } else { 0 }, before);
    done
}

/// `flock(fd, op)` of cell `cell`. One that must wait looks again after a
/// lock on that file is freed.
pub(crate) fn flock<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    fd: u64,
    op: u64,
) -> i64 {
    const LOCK_NB: u64 = 4;
    let exclusive = match op & !LOCK_NB {
        1 => Some(false),
        2 => Some(true),
        8 => None,
        _ => return -EINVAL,
    };
    let wait = op & LOCK_NB == 0;
    let done = with_room(cx, (fd as u32, true), |fs, room| match exclusive {
        Some(_) if !room => Err(Error::NoLocks),
        _ => fs.flock(fd as u32, exclusive, (cell, wait)),
    });
    match done {
        Ok(()) => 0,
        Err(Error::Again) if wait => BLOCK,
        Err(e) => files::err(e),
    }
}

/// `struct flock`: what a request asks for, as a range of the whole file.
fn requested<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    from: &[u8; 32],
) -> Result<(u16, Range), i64> {
    let half = |at: usize| u16::from_le_bytes([from[at], from[at + 1]]);
    let word = |at: usize| i64::from_le_bytes(from[at..at + 8].try_into().unwrap_or_default());
    let base = match half(2) {
        0 => 0,
        1 => cx.fs.look(|t| t.offset(fd)).map_err(files::err)?,
        2 => cx
            .fs
            .look(|t| t.fstat(fd))
            .map_err(files::err)?
            .map_or(0, |s| s.size),
        _ => return Err(-EINVAL),
    };
    let at = base as i128 + word(8) as i128;
    let len = word(16) as i128;
    let (first, end) = match len {
        0 => (at, LAST as i128 + 1),
        1.. => (at, at + len),
        _ => (at + len, at),
    };
    if first < 0 || first > LAST as i128 {
        return Err(if first < 0 { -EINVAL } else { -EOVERFLOW });
    }
    if end > LAST as i128 + 1 {
        return Err(-EOVERFLOW);
    }
    let kind = half(0);
    if kind > F_UNLCK {
        return Err(-EINVAL);
    }
    let range = Range {
        first: first as u64,
        last: (end - 1) as u64,
        exclusive: kind == F_WRLCK,
    };
    Ok((kind, range))
}

/// `F_GETLK`, `F_SETLK` and `F_SETLKW` (5 to 7), of the process, and the same
/// of the open description (`F_OFD_*`, 36 to 38), with the `struct flock` at
/// `arg`.
pub(crate) fn fcntl<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    (pid, cell): (u32, u32),
    fd: u32,
    cmd: u64,
    arg: u64,
) -> i64 {
    let mut lock = [0u8; 32];
    // No lock through an `O_PATH` descriptor, whatever is at `arg`.
    match cx.fs.look(|t| t.status_flags(fd)) {
        Ok(flags) if flags & rhizo_fs::O_PATH_FLAG == 0 => {}
        Ok(_) => return files::err(Error::BadFd),
        Err(e) => return files::err(e),
    }
    if cx.read(arg, &mut lock).is_err() {
        return -EFAULT;
    }
    let holder = match cmd {
        5..=7 => Holder::Process,
        _ => Holder::Description,
    };
    if holder == Holder::Description && lock[24..28] != [0; 4] {
        return -EINVAL;
    }
    let (kind, range) = match requested(cx, fd, &lock) {
        Ok(asked) => asked,
        Err(e) => return e,
    };
    if matches!(cmd, 5 | 36) {
        if kind == F_UNLCK {
            return -EINVAL;
        }
        match cx.fs.look(|t| t.lock_on(fd, holder, range, cell)) {
            Err(e) => return files::err(e),
            Ok(None) => lock[..2].copy_from_slice(&F_UNLCK.to_le_bytes()),
            Ok(Some(Held {
                holder: by,
                elsewhere,
                range: held,
            })) => {
                let kind = if held.exclusive { F_WRLCK } else { F_RDLCK };
                let len = match held.last {
                    LAST => 0,
                    last => last - held.first + 1,
                };
                let pid = match by {
                    Holder::Process if elsewhere => 0,
                    Holder::Process => pid as i32,
                    Holder::Description => -1,
                };
                lock[..2].copy_from_slice(&kind.to_le_bytes());
                lock[2..4].fill(0); // from the start of the file
                lock[8..16].copy_from_slice(&held.first.to_le_bytes());
                lock[16..24].copy_from_slice(&len.to_le_bytes());
                lock[24..28].copy_from_slice(&pid.to_le_bytes());
            }
        }
        return match cx.write(arg, &lock) {
            Ok(()) => 0,
            Err(_) => -EFAULT,
        };
    }
    let wait = matches!(cmd, 7 | 38);
    let done = with_room(cx, (fd, false), |fs, room| match kind {
        F_UNLCK => fs.unlock(fd, holder, range, room, cell),
        _ if room => fs.lock(fd, holder, range, (cell, wait)),
        _ => Err(Error::NoLocks),
    });
    match done {
        Ok(()) => 0,
        Err(Error::Again) if wait => BLOCK,
        Err(e) => files::err(e),
    }
}
