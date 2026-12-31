//! Writes to pipes and stream sockets that wait until every byte is
//! written (design D1 and D2 of `complete-blocking-calls`).

use super::*;
use crate::files::{MAX_COUNT, err};
use crate::poll::{POLLOUT, would_wait};
use crate::sockets::{send_bytes, socket_of};
use alloc::vec;
use rhizo_fs::{Kind, PIPE_BUF};
use rhizo_net::{Family, Type};

/// Bytes copied from the cell at a time.
const PIECE: u64 = 64 << 10;
/// Bytes copied on the kernel stack.
const STACK_COPY: usize = 512;

/// Whether `fd` is a pipe or a stream socket.
pub(crate) fn is_stream<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
) -> bool {
    match cx.fs.look(|t| t.kind(fd as u32)) {
        Ok(Kind::Pipe) => true,
        Ok(Kind::Socket) => matches!(socket_of(cx, fd), Ok((_, _, Type::Stream))),
        _ => false,
    }
}

/// The rest of a write of the buffers `iov` (address and length) to `fd`,
/// with `send` flags `flags`: past the `done` bytes written before the call
/// last waited, and the `first` it wrote since. Returns the count once every
/// byte is written or the write cannot go on; [`BLOCK`] or, for `SIGPIPE`,
/// `-EPIPE` with the bytes written so far in `done`.
#[inline(never)]
pub(crate) fn go_on<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    done: &mut u32,
    fd: u64,
    iov: &[(u64, u64)],
    flags: u64,
    first: u64,
) -> i64 {
    let total = iov
        .iter()
        .fold(0, |sum: u64, &(_, len)| sum.saturating_add(len))
        .min(MAX_COUNT);
    let mut moved = first != 0;
    let mut at = u64::from(core::mem::take(done)) + first;
    if at >= total {
        return match cx.fs.look(|t| t.pipe_room(fd as u32)) {
            // The read end of a pipe takes not even nothing.
            Err(e @ rhizo_fs::Error::BadFd) if at == 0 => err(e),
            _ => at as i64,
        };
    }
    while at < total {
        let n = match cx.fs.look(|t| t.kind(fd as u32)) {
            Ok(Kind::Pipe) => pipe(cx, fd as u32, iov, at, total),
            Ok(Kind::Socket) => socket(cx, fd, iov, at, total, flags, moved),
            // Another file took the descriptor's number.
            _ => -EBADF,
        };
        if n <= 0 {
            // A broken pipe also raises `SIGPIPE`; a socket that took bytes
            // does not.
            let raises = n == -EPIPE && matches!(cx.fs.look(|t| t.kind(fd as u32)), Ok(Kind::Pipe));
            if at == 0 || n == BLOCK || raises {
                *done = at as u32; // at most `MAX_COUNT`
                return n;
            }
            break;
        }
        at += n as u64;
        moved = true;
    }
    at as i64
}

/// Writes to pipe `fd` what it has room for of `iov` past `at` bytes.
fn pipe<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    iov: &[(u64, u64)],
    at: u64,
    total: u64,
) -> i64 {
    let room = match cx.fs.look(|t| t.pipe_room(fd)) {
        Ok(room) => room as u64,
        Err(e) => return err(e),
    };
    // A write of at most `PIPE_BUF` bytes, all its buffers together, is
    // written whole.
    if room == 0 || total <= PIPE_BUF as u64 && room < total {
        let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
        return would_wait(cx, nonblocking, None);
    }
    if cx.fs.is_shared() && !cx.own_tables() {
        return -ENOMEM;
    }
    let n = room.min(total - at);
    // Counted with the pipe (`PIPE_BYTES`).
    if !cx.has_counted(n) {
        return -ENOBUFS;
    }
    gather(cx, iov, at, n, |cx, bytes| {
        match cx.copying(|cx| cx.fs.on(|t| t.write_pipe(fd, bytes))) {
            Ok(n) => n as i64,
            // Another process filled it since the look.
            Err(rhizo_fs::Error::Again) if cx.fs.alone().is_none() => {
                let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
                would_wait(cx, nonblocking, None)
            }
            Err(e) => err(e),
        }
    })
}

/// Sends on stream socket `fd` what it has room for of `iov` past `at`
/// bytes; `moved`: the call sent some since it last waited.
fn socket<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u64,
    iov: &[(u64, u64)],
    at: u64,
    total: u64,
    flags: u64,
    moved: bool,
) -> i64 {
    let (h, family) = match socket_of(cx, fd) {
        Ok((h, family, Type::Stream)) => (h, family),
        Ok(_) => return -EBADF, // another took its number
        Err(e) => return e,
    };
    // As on Linux, the send timeout of a Unix socket starts again once
    // bytes moved; that of a TCP one bounds the call.
    if moved && family == Family::Unix {
        cx.deadline = None;
    }
    // Little is copied for a full one to refuse.
    let most = match cx.net.net().poll(h) & POLLOUT {
        0 => STACK_COPY as u64,
        _ => PIECE,
    };
    let n = (total - at).min(most);
    gather(cx, iov, at, n, |cx, bytes| {
        send_bytes(cx, fd, h, bytes, None, flags)
    })
}

/// Runs `f` with `n` bytes of the buffers `iov` past the first `skip`, or
/// those before the first that cannot be read (`-EFAULT` if that is none).
fn gather<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    iov: &[(u64, u64)],
    mut skip: u64,
    n: u64,
    f: impl FnOnce(&mut Context<'_, F, M, T, A, S>, &[u8]) -> i64,
) -> i64 {
    let (mut few, mut many);
    let buf = if n <= STACK_COPY as u64 {
        few = [0u8; STACK_COPY];
        &mut few[..n as usize]
    } else {
        many = vec![0u8; n as usize];
        &mut many[..]
    };
    let mut got = 0;
    for &(base, len) in iov {
        let skipped = skip.min(len);
        skip -= skipped;
        let piece = (len - skipped).min((buf.len() - got) as u64) as usize;
        let from = base.wrapping_add(skipped);
        if piece != 0 && cx.read(from, &mut buf[got..got + piece]).is_err() {
            if got == 0 {
                return -EFAULT;
            }
            break;
        }
        got += piece;
    }
    f(cx, &buf[..got])
}
