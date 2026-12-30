//! Reads of `/dev/zero`, `/dev/full` and the random devices, and
//! `getrandom` (change `add-device-files`): bytes with no end, made in the
//! cell's memory in pieces, so that a long call gives up the CPU between two
//! (design D1 of `bound-long-calls`).

use super::*;
use rhizo_fs::{Device, Kind};

/// Bytes made between two looks at whether the CPU is wanted.
pub(crate) const PIECE: u64 = 16 * 1024;

/// What a cut call left in [`Thread::done`]: the bytes it gave.
pub(crate) fn given(done: u32) -> u64 {
    u64::from(done & !Thread::CUT) * PIECE
}

/// Why [`fill`] stopped.
enum Stop {
    /// All of it is there.
    Full,
    /// The CPU is wanted; at the end of a piece.
    Wanted,
    Fault,
}

/// Fills the `len` bytes at `addr`, those before `done` already there, with
/// random bytes or zeros; `done` counts them.
fn fill<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    random: bool,
    (addr, len): (u64, u64),
    done: &mut u64,
) -> Stop {
    const ZEROS: [u8; 4096] = [0; 4096];
    loop {
        let end = len.min(*done + PIECE);
        while *done < end {
            let at = addr.wrapping_add(*done);
            let wrote = if random {
                let n = (end - *done).min(CHUNK as u64) as usize;
                let mut buf = [0u8; CHUNK];
                cx.services.random(&mut buf[..n]);
                cx.write(at, &buf[..n]).map(|_| n)
            } else {
                // To the end of a page, so that a fault loses no more.
                let n = (FRAME_SIZE - at % FRAME_SIZE).min(end - *done) as usize;
                cx.write(at, &ZEROS[..n]).map(|_| n)
            };
            match wrote {
                Ok(n) => *done += n as u64,
                Err(_) => return Stop::Fault,
            }
        }
        if *done >= len {
            return Stop::Full;
        }
        if cx.services.wanted(cell) {
            return Stop::Wanted;
        }
    }
}

/// Whether a read of device `fd` gives random bytes (else zeros).
fn is_random<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
) -> bool {
    matches!(
        cx.fs.look(|t| t.kind(fd as u32)),
        Ok(Kind::Device(Device::Random { .. }))
    )
}

/// One buffer of a `readv` from device `fd`: short, as Linux may leave it
/// at a signal, once the CPU is wanted.
#[cold]
#[inline(never)]
pub(crate) fn read_some<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    fd: u64,
    addr: u64,
    len: u64,
) -> i64 {
    let random = is_random(cx, fd);
    let mut done = 0;
    match fill(cx, cell, random, (addr, len), &mut done) {
        Stop::Fault if done == 0 => -EFAULT,
        _ => done as i64,
    }
}

impl Abi {
    /// `read` and `pread64` from device `fd`, as [`fill_all`](Self::fill_all)
    /// does it.
    #[cold]
    #[inline(never)]
    pub(crate) fn read_device<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
        [fd, addr, len, ..]: [u64; 6],
    ) -> Outcome {
        let random = is_random(cx, fd);
        self.fill_all(cell, cx, random, addr, len.min(files::MAX_COUNT))
    }

    /// Fills all of `addr..addr + len`, giving up the CPU between two pieces
    /// when it is wanted. The other threads of the cell go on meanwhile
    /// (design D4 of `bound-long-calls`).
    #[inline(never)]
    pub(crate) fn fill_all<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
        random: bool,
        addr: u64,
        len: u64,
    ) -> Outcome {
        let was_cut = cell.threads.current().done & Thread::CUT != 0;
        if was_cut {
            self.own_cuts(cell);
        }
        let mut done = parts_done(cell).unwrap_or(0) * PIECE;
        let result = match fill(cx, cell.id, random, (addr, len), &mut done) {
            Stop::Wanted => {
                self.own_cuts(cell);
                return cut(cell, self.arch, done / PIECE);
            }
            Stop::Fault if done == 0 => -EFAULT,
            _ => done as i64,
        };
        end_call(cell, result, was_cut)
    }
}
