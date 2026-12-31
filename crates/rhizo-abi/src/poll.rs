//! Pipes, event counters and waiting on descriptors (spec `linux-abi`:
//! pipes and event counters, non-blocking descriptors, waiting on
//! descriptors; design D3 and D5 of `add-sockets-and-poll`).

use super::*;
use crate::files::err;
use alloc::vec;
use alloc::vec::Vec;
use rhizo_fs::{EpollOp, Error};

const O_NONBLOCK: u64 = 0x800;
const O_CLOEXEC: u64 = 0x8_0000;

pub(crate) const POLLIN: u32 = 0x1;
pub(crate) const POLLOUT: u32 = 0x4;
pub(crate) const POLLERR: u32 = 0x8;
pub(crate) const POLLHUP: u32 = 0x10;
const POLLNVAL: u32 = 0x20;
const POLLRDNORM: u32 = 0x40;
const POLLWRNORM: u32 = 0x100;
const EPOLLONESHOT: u32 = 1 << 30;
/// Flags of an `epoll` entry that are not events.
const EPOLL_FLAGS: u32 = 0xf000_0000;

/// Bytes copied on the kernel stack before falling back to the heap.
const STACK_COPY: usize = 512;
/// The short buffer of [`with_user_bytes`], for the usual small message.
const SMALL_COPY: usize = 64;

/// Pages a read of a pipe brings in before it gives up on one that does not
/// stay.
const FAULTS_MOST: u32 = 64;

/// Runs `f` with the `len` bytes of cell memory at `addr` (`-EFAULT` if
/// they cannot be read).
pub(crate) fn with_user_bytes<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    len: usize,
    f: impl FnOnce(&mut Context<'_, F, M, T, A, S>, &[u8]) -> i64,
) -> i64 {
    // Most messages are small: zero only a short buffer for them.
    if len <= SMALL_COPY {
        let mut buf = [0u8; SMALL_COPY];
        if cx.read(addr, &mut buf[..len]).is_err() {
            return -EFAULT;
        }
        f(cx, &buf[..len])
    } else if len <= STACK_COPY {
        let mut buf = [0u8; STACK_COPY];
        if cx.read(addr, &mut buf[..len]).is_err() {
            return -EFAULT;
        }
        f(cx, &buf[..len])
    } else {
        let mut buf = vec![0u8; len];
        if cx.read(addr, &mut buf).is_err() {
            return -EFAULT;
        }
        f(cx, &buf)
    }
}

/// What a call that would wait returns: `-EAGAIN` on a non-blocking
/// descriptor or once `timeout` passed, else [`BLOCK`].
pub(crate) fn would_wait<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    nonblocking: bool,
    timeout: Option<u64>,
) -> i64 {
    if nonblocking {
        return -EAGAIN;
    }
    block(cx, timeout).unwrap_or(-EAGAIN)
}

pub(crate) fn pipe2<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    flags: u64,
) -> i64 {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    let before = cx.held();
    if !cx.store_queue(crate::PIPE_BYTES) {
        return -ENOMEM;
    }
    let made = cx
        .fs
        .on(|t| t.pipe(flags & O_NONBLOCK != 0, flags & O_CLOEXEC != 0));
    cx.settle_queue(crate::PIPE_BYTES, before);
    let (r, w) = match made {
        Ok(ends) => ends,
        Err(e) => return err(e),
    };
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&r.to_le_bytes());
    out[4..].copy_from_slice(&w.to_le_bytes());
    if cx.write(addr, &out).is_err() {
        let before = cx.held();
        let _ = cx.fs.on(|t| t.close(r));
        let _ = cx.fs.on(|t| t.close(w));
        cx.settle(0, before);
        return -EFAULT;
    }
    0
}

pub(crate) fn eventfd2<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    count: u64,
    flags: u64,
) -> i64 {
    const EFD_SEMAPHORE: u64 = 1;
    if flags & !(EFD_SEMAPHORE | O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    let semaphore = flags & EFD_SEMAPHORE != 0;
    match cx.fs.on(|t| {
        t.eventfd(
            u64::from(count as u32),
            semaphore,
            flags & O_NONBLOCK != 0,
            flags & O_CLOEXEC != 0,
        )
    }) {
        Ok(fd) => fd as i64,
        Err(e) => err(e),
    }
}

pub(crate) fn read_pipe<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    addr: u64,
    len: u64,
) -> i64 {
    if len == 0 {
        return 0;
    }
    if cx.fs.is_shared() && !cx.own_tables() {
        return -ENOMEM;
    }
    if cx.fs.alone().is_none() {
        return read_pipe_in_crew(cx, fd, addr, len);
    }
    let (mut done, mut faulted) = (0u64, false);
    let got = cx.copying(|cx| {
        let (pt, mem, pager) = (&cx.pt, &mut *cx.mem, &mut *cx.pager);
        cx.fs.on(|t| {
            t.read_pipe(fd, len.min(usize::MAX as u64) as usize, &mut |piece| {
                faulted = memory::write(pt, mem, pager, addr.wrapping_add(done), piece).is_err();
                done += piece.len() as u64;
                !faulted
            })
        })
    });
    match got {
        Ok(0) if faulted => -EFAULT,
        Ok(n) => n as i64,
        Err(Error::Again) => {
            let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
            would_wait(cx, nonblocking, None)
        }
        Err(e) => err(e),
    }
}

/// [`read_pipe`] in a crew: a missing page is brought in with the files let
/// go of, before the pipe gives any of what is to go there.
#[inline(never)]
fn read_pipe_in_crew<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    addr: u64,
    len: u64,
) -> i64 {
    let mut len = len.min(rhizo_fs::PIPE_CAP as u64) as usize;
    let mut faults = 0;
    loop {
        let mut missing = None;
        let got = cx.copying(|cx| {
            let (pt, mem) = (&cx.pt, &mut *cx.mem);
            cx.fs.on(|t| {
                let n = t.pipe_bytes(fd)?.min(len);
                missing = memory::writable(pt, mem, addr, n).err();
                if missing.is_some() {
                    return Ok(0);
                }
                let mut at = addr;
                t.read_pipe(fd, len, &mut |piece| {
                    let gave = memory::copy_to(pt, mem, at, piece).is_ok();
                    at += piece.len() as u64;
                    gave
                })
            })
        });
        let Some(fault) = missing else {
            return match got {
                Ok(n) => n as i64,
                Err(Error::Again) => {
                    let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
                    would_wait(cx, nonblocking, None)
                }
                Err(e) => err(e),
            };
        };
        let paged = cx.pager.page_in(&cx.pt, cx.mem, fault.0, true);
        if faults < FAULTS_MOST && paged == memory::Paged::Done {
            faults += 1;
        } else if fault.0 > addr {
            // What fits before it.
            (len, faults) = ((fault.0 - addr) as usize, 0);
        } else {
            return -EFAULT;
        }
    }
}

#[inline(never)] // its buffer is on the stack
pub(crate) fn write_pipe<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    addr: u64,
    len: u64,
    done: &mut u32,
) -> i64 {
    // Only a longer write can be part done.
    if *done != 0 || len == 0 || len > rhizo_fs::PIPE_BUF as u64 {
        return streams::go_on(cx, done, fd.into(), &[(addr, len)], 0, 0);
    }
    if cx.fs.is_shared() && !cx.own_tables() {
        return -ENOMEM;
    }
    // Pipe data lives in the kernel heap, and was counted with the pipe
    // (`PIPE_BYTES`).
    if !cx.has_counted(len) {
        return -ENOBUFS;
    }
    with_user_bytes(cx, addr, len as usize, |cx, bytes| {
        match cx.copying(|cx| cx.fs.on(|t| t.write_pipe(fd, bytes))) {
            Ok(n) => n as i64,
            Err(Error::Again) => {
                let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
                would_wait(cx, nonblocking, None)
            }
            Err(e) => err(e),
        }
    })
}

pub(crate) fn read_event<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    addr: u64,
    len: u64,
) -> i64 {
    if len < 8 {
        return -EINVAL;
    }
    if cx.fs.is_shared() && !cx.own_tables() {
        return -ENOMEM;
    }
    match cx.fs.on(|t| t.read_event(fd)) {
        Ok(value) => match put(cx, addr, &value.to_le_bytes()) {
            0 => 8,
            e => e,
        },
        Err(Error::Again) => {
            let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
            would_wait(cx, nonblocking, None)
        }
        Err(e) => err(e),
    }
}

pub(crate) fn write_event<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
    addr: u64,
    len: u64,
) -> i64 {
    if len < 8 {
        return -EINVAL;
    }
    let mut value = [0u8; 8];
    if cx.read(addr, &mut value).is_err() {
        return -EFAULT;
    }
    if cx.fs.is_shared() && !cx.own_tables() {
        return -ENOMEM;
    }
    match cx.fs.on(|t| t.write_event(fd, u64::from_le_bytes(value))) {
        Ok(()) => 8,
        Err(Error::Again) => {
            let nonblocking = cx.fs.look(|t| t.nonblocking(fd)).unwrap_or(true);
            would_wait(cx, nonblocking, None)
        }
        Err(e) => err(e),
    }
}

/// The events of `fd`, as `poll` reports them (`POLLRDNORM` and
/// `POLLWRNORM` with `POLLIN` and `POLLOUT`).
fn events_of<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    fd: u32,
) -> Result<u32, Error> {
    let events = |t: &rhizo_fs::Tables, socket: &dyn Fn(u32) -> u32| {
        if t.status_flags(fd)? & rhizo_fs::O_PATH_FLAG != 0 {
            return Ok(POLLNVAL);
        }
        Ok(with_normal(t.poll(fd, socket)?))
    };
    if cx.fs.alone().is_none() {
        return ask(cx, |t, seen| events(t, &|h| seen(h).0), |_, _| ());
    }
    // The sockets are locked only if `fd` is one, or an `epoll` instance
    // holding one.
    let net = core::cell::RefCell::new(&mut *cx.net);
    cx.fs
        .look(|t| events(t, &|h| net.borrow_mut().net().poll(h)))
}

/// The events of a socket and its [edges](rhizo_net::Net::edges), read
/// together.
type Seen = (u32, Option<u32>);

/// What `walk` finds in a crew's files, which gives what is [`Seen`] of the
/// sockets it asks for. They are locked before the files and never while those are
/// held (design D5 of `add-cell-processes`): a first walk tells which to
/// ask, and a second is given what they said. A socket that is new to the
/// second has no events: the files changed, so the call looks again
/// ([`Files::waits`]). `note` is given what is found before the files are let go
/// of.
#[inline(never)]
fn ask<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>, R>(
    cx: &mut Context<'_, F, M, T, A, S>,
    walk: impl Fn(&rhizo_fs::Fs, &dyn Fn(u32) -> Seen) -> R,
    note: impl Fn(&mut rhizo_fs::Fs, &R),
) -> R {
    let asked = core::cell::RefCell::new(Vec::new());
    let found = cx.fs.whole(|fs| {
        let found = walk(fs, &|h| {
            asked.borrow_mut().push((h, (0, None)));
            (0, None)
        });
        if asked.borrow().is_empty() {
            note(fs, &found);
        }
        found
    });
    let mut asked = asked.into_inner();
    if asked.is_empty() {
        return found;
    }
    asked.sort_unstable();
    asked.dedup();
    for (h, seen) in &mut asked {
        let net = cx.net.net();
        *seen = (net.poll(*h), net.edges(*h));
    }
    cx.fs.whole(|fs| {
        let found = walk(fs, &|h| {
            let i = asked.binary_search_by_key(&h, |&(h, _)| h);
            i.map_or((0, None), |i| asked[i].1)
        });
        note(fs, &found);
        found
    })
}

/// `ev`, with `POLLRDNORM` beside `POLLIN` and `POLLWRNORM` beside `POLLOUT`.
fn with_normal(ev: u32) -> u32 {
    ev | if ev & POLLIN != 0 { POLLRDNORM } else { 0 }
        | if ev & POLLOUT != 0 { POLLWRNORM } else { 0 }
}

/// A `timespec` timeout at `addr` (null: none), in nanoseconds.
pub(crate) fn timespec_timeout<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<Option<u64>, i64> {
    timeout_at(cx, addr, 1_000_000_000)
}

/// A `timeval` timeout at `addr` (null: none), in nanoseconds.
pub(crate) fn timeval_timeout<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<Option<u64>, i64> {
    timeout_at(cx, addr, 1_000_000)
}

fn timeout_at<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    per_second: i64,
) -> Result<Option<u64>, i64> {
    if addr == 0 {
        return Ok(None);
    }
    let mut t = [0u8; 16];
    cx.read(addr, &mut t).map_err(|_| -EFAULT)?;
    let sec = i64::from_le_bytes(t[..8].try_into().unwrap_or_default());
    let frac = i64::from_le_bytes(t[8..].try_into().unwrap_or_default());
    if sec < 0 || !(0..per_second).contains(&frac) {
        return Err(-EINVAL);
    }
    Ok(Some(
        (sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(frac as u64 * (1_000_000_000 / per_second as u64)),
    ))
}

/// `poll`/`ppoll` (the signal mask is ignored: no signals are delivered).
pub(crate) fn poll<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    nfds: u64,
    timeout: Option<u64>,
) -> i64 {
    if nfds > rhizo_fs::FD_MAX as u64 {
        return -EINVAL;
    }
    let mut fds = vec![0u8; nfds as usize * 8];
    if cx.read(addr, &mut fds).is_err() {
        return -EFAULT;
    }
    let mut ready = 0;
    for entry in fds.chunks_exact_mut(8) {
        let fd = i32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let wanted = u32::from(u16::from_le_bytes([entry[4], entry[5]]));
        let revents = if fd < 0 {
            0
        } else {
            match events_of(cx, fd as u32) {
                Ok(ev) => ev & (wanted | POLLERR | POLLHUP | POLLNVAL),
                Err(_) => POLLNVAL,
            }
        };
        entry[6..8].copy_from_slice(&(revents as u16).to_le_bytes());
        ready += i64::from(revents != 0);
    }
    if ready == 0
        && timeout != Some(0)
        && let Some(b) = block(cx, timeout)
    {
        return b;
    }
    match cx.write(addr, &fds) {
        Ok(()) => ready,
        Err(_) => -EFAULT,
    }
}

/// `select`/`pselect6` with descriptors: `a` = nfds, read, write and
/// exception sets.
pub(crate) fn select<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    a: [u64; 6],
    timeout: Option<u64>,
) -> i64 {
    let nfds = a[0] as i32;
    if nfds < 0 || nfds as usize > rhizo_fs::FD_MAX {
        return -EINVAL;
    }
    let bytes = (nfds as usize).div_ceil(64) * 8;
    let mut sets = [vec![0u8; bytes], vec![0u8; bytes], vec![0u8; bytes]];
    for (set, &addr) in sets.iter_mut().zip(&a[1..4]) {
        if addr != 0 && cx.read(addr, set).is_err() {
            return -EFAULT;
        }
    }
    let mut out = [vec![0u8; bytes], vec![0u8; bytes], vec![0u8; bytes]];
    let mut ready = 0;
    for fd in 0..nfds as usize {
        let (byte, bit) = (fd / 8, 1u8 << (fd % 8));
        if sets.iter().all(|s| s[byte] & bit == 0) {
            continue;
        }
        let ev = match events_of(cx, fd as u32) {
            Ok(ev) => ev,
            Err(e) => return err(e),
        };
        let hits = [
            ev & (POLLIN | POLLHUP | POLLERR) != 0,
            ev & (POLLOUT | POLLERR) != 0,
            false, // no urgent data
        ];
        for i in 0..3 {
            if sets[i][byte] & bit != 0 && hits[i] {
                out[i][byte] |= bit;
                ready += 1;
            }
        }
    }
    if ready == 0
        && timeout != Some(0)
        && let Some(b) = block(cx, timeout)
    {
        return b;
    }
    for (set, &addr) in out.iter().zip(&a[1..4]) {
        if addr != 0 && cx.write(addr, set).is_err() {
            return -EFAULT;
        }
    }
    ready
}

pub(crate) fn epoll_create<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    flags: u64,
) -> i64 {
    if flags & !O_CLOEXEC != 0 {
        return -EINVAL;
    }
    match cx.fs.on(|t| t.epoll_create(flags != 0)) {
        Ok(fd) => fd as i64,
        Err(e) => err(e),
    }
}

pub(crate) fn epoll_ctl<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    epfd: u64,
    op: u64,
    fd: u64,
    event: u64,
) -> i64 {
    let op = match op {
        1 => EpollOp::Add,
        2 => EpollOp::Delete,
        3 => EpollOp::Modify,
        _ => return -EINVAL,
    };
    let (mut events, mut data) = (0, 0);
    if op != EpollOp::Delete {
        let (size, at) = arch.epoll_event();
        let mut e = [0u8; 16];
        if cx.read(event, &mut e[..size]).is_err() {
            return -EFAULT;
        }
        // Errors and hang-ups are always asked for.
        events = u32::from_le_bytes([e[0], e[1], e[2], e[3]]) | POLLERR | POLLHUP;
        data = u64::from_le_bytes(e[at..at + 8].try_into().unwrap_or_default());
    }
    // A new entry counts against the cell's memory (spec `isolation`).
    let most = match op {
        EpollOp::Add => rhizo_fs::INTEREST_COST,
        _ => 0,
    };
    let before = cx.held();
    if most > 0 && !cx.store(most) {
        return -ENOMEM;
    }
    let done = cx.copying(|cx| {
        cx.fs
            .on(|t| t.epoll_ctl(epfd as u32, op, fd as u32, events, data))
    });
    cx.settle(most, before);
    match done {
        Ok(()) => 0,
        Err(e) => err(e),
    }
}

/// An entry to report: its events, and its
/// [stamp](rhizo_fs::Tables::edge_stamp) if it is edge-triggered.
type Found = (u32, rhizo_fs::Interest, Option<u32>);

impl Arch {
    /// Size of `struct epoll_event` and offset of its data.
    const fn epoll_event(self) -> (usize, usize) {
        match self {
            Arch::X86_64 => (12, 4), // packed
            Arch::Aarch64 => (16, 8),
        }
    }

    /// Entries and their events as `struct epoll_event`s.
    fn epoll_events(self, out: &[Found]) -> Vec<u8> {
        let (size, at) = self.epoll_event();
        let mut bytes = vec![0u8; out.len() * size];
        for (slot, (events, e, _)) in bytes.chunks_exact_mut(size).zip(out) {
            slot[..4].copy_from_slice(&events.to_le_bytes());
            slot[at..at + 8].copy_from_slice(&e.data.to_le_bytes());
        }
        bytes
    }
}

/// [`epoll_wait`] in a crew: the event of a one-shot entry goes to one of
/// those that wait for it, and another process may close what is listed.
#[inline(never)]
fn epoll_wait_in_crew<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    arch: Arch,
    epfd: u64,
    addr: u64,
    max: usize,
    timeout_ms: u64,
) -> i64 {
    let epfd = epfd as u32;
    let once = |e: &rhizo_fs::Interest| e.events & EPOLLONESHOT != 0;
    let ms = timeout_ms as i32;
    let timeout = (ms >= 0).then(|| ms as u64 * 1_000_000);
    let out = loop {
        let walk = |fs: &rhizo_fs::Fs, seen: &dyn Fn(u32) -> Seen| {
            let (mut out, mut unseen) = (Vec::new(), 0);
            for (i, e) in fs.epoll_interests(epfd)?.iter().enumerate() {
                if out.len() == max {
                    unseen = i;
                    break;
                }
                // A one-shot entry that already fired asks for nothing.
                if e.events & !EPOLL_FLAGS == 0 {
                    continue;
                }
                let stamp = fs.edge_stamp(e, &|h| seen(h).1);
                if stamp.is_some_and(|stamp| fs.edge_is_old(epfd, e, stamp)) {
                    continue;
                }
                let ev = with_normal(fs.poll_listed(e, &|h| seen(h).0, true));
                let hit = ev & (e.events | POLLERR | POLLHUP) & !EPOLL_FLAGS;
                if hit != 0 {
                    out.push((hit, *e, stamp));
                }
            }
            Ok((out, unseen))
        };
        // An edge is taken in the hold that saw it, so no other has it too.
        let found = ask(cx, walk, |fs, found| {
            let changes = fs.changes();
            for (_, e, stamp) in found.iter().flat_map(|(out, _)| out) {
                if let Some(stamp) = *stamp {
                    fs.edge_told(epfd, e, changes, stamp);
                }
            }
        });
        let (mut out, unseen) = match found {
            Ok(found) => found,
            Err(e) => return err(e),
        };
        let found = out.len();
        if unseen > 0 || out.iter().any(|(_, e, _)| once(e)) {
            let claimed = cx.copying(|cx| {
                cx.fs.on(|t| {
                    t.own_epoll(epfd)?;
                    out.retain(|(_, e, _)| !once(e) || t.epoll_claim(epfd, e, EPOLL_FLAGS));
                    t.epoll_rotate(epfd, unseen)
                })
            });
            if let Err(e) = claimed {
                cx.fs.on(|t| t.tell_edges_again());
                return err(e);
            }
        }
        // If others took all of them, it looks again.
        if found == 0 || !out.is_empty() {
            break out;
        }
        // Others may ask for the same events again and take them, over and
        // over: only the end of this slice ends that. It is woken at once.
        if cx.services.wanted(cell) {
            cx.fs.on(|t| t.tell_edges_again());
            return block(cx, timeout.filter(|&t| t != 0)).unwrap_or(0);
        }
    };
    if out.is_empty() {
        return match timeout {
            Some(0) => 0,
            _ => block(cx, timeout).unwrap_or(0),
        };
    }
    if cx.write(addr, &arch.epoll_events(&out)).is_err() {
        cx.fs.on(|t| {
            for (_, e, _) in out.iter().filter(|(_, e, _)| once(e)) {
                t.epoll_unclaim(epfd, e, EPOLL_FLAGS);
            }
            t.tell_edges_again();
        });
        return -EFAULT;
    }
    out.len() as i64
}

/// `epoll_wait`/`epoll_pwait` (the signal mask is ignored).
pub(crate) fn epoll_wait<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    cell: u32,
    arch: Arch,
    epfd: u64,
    addr: u64,
    max: u64,
    timeout_ms: u64,
) -> i64 {
    let max = max as i32;
    if max <= 0 {
        return -EINVAL;
    }
    if cx.fs.alone().is_none() {
        return epoll_wait_in_crew(cx, cell, arch, epfd, addr, max as usize, timeout_ms);
    }
    // Read before anything is looked at: a change after this is a new edge.
    let changes = cx.fs.look(|t| t.changes());
    let listed = |t: &rhizo_fs::Tables| t.epoll_interests(epfd as u32).map(<[_]>::to_vec);
    let interests = match cx.fs.look(listed) {
        Ok(list) => list,
        Err(e) => return err(e),
    };
    let mut out = Vec::new();
    let mut unseen = 0; // the first entry a full answer left out
    for (i, e) in interests.into_iter().enumerate() {
        if out.len() == max as usize {
            unseen = i;
            break;
        }
        if e.events & !EPOLL_FLAGS == 0 {
            continue; // a one-shot entry that already fired
        }
        let net = core::cell::RefCell::new(&mut *cx.net);
        let edges = |h| net.borrow_mut().net().edges(h);
        let mut stamp = None;
        if let Some(fs) = cx.fs.alone() {
            stamp = fs.look(|t| t.edge_stamp(&e, &edges));
            if stamp.is_some_and(|stamp| fs.edge_is_old(epfd as u32, &e, stamp)) {
                continue;
            }
        }
        let socket = |h| net.borrow_mut().net().poll(h);
        let ev = with_normal(cx.fs.look(|t| t.poll_listed(&e, &socket, true)));
        let hit = ev & (e.events | POLLERR | POLLHUP) & !EPOLL_FLAGS;
        if hit != 0 {
            out.push((hit, e, stamp));
        }
    }
    if out.is_empty() {
        let ms = timeout_ms as i32;
        let timeout = (ms >= 0).then(|| ms as u64 * 1_000_000);
        if timeout != Some(0)
            && let Some(b) = block(cx, timeout)
        {
            return b;
        }
        return 0;
    }
    // Refused before the cell sees any event.
    if unseen > 0 || out.iter().any(|(_, e, _)| e.events & EPOLLONESHOT != 0) {
        if cx.fs.is_shared() && !cx.own_tables() {
            return -ENOMEM;
        }
        if let Err(e) = cx.copying(|cx| cx.fs.on(|t| t.own_epoll(epfd as u32))) {
            return err(e);
        }
    }
    if cx.write(addr, &arch.epoll_events(&out)).is_err() {
        return -EFAULT;
    }
    if unseen > 0 {
        let _ = cx.fs.on(|t| t.epoll_rotate(epfd as u32, unseen));
    }
    for (_, e, stamp) in &out {
        if let (Some(fs), Some(stamp)) = (cx.fs.alone(), *stamp) {
            fs.edge_told(epfd as u32, e, changes, stamp);
        }
        if e.events & EPOLLONESHOT != 0 {
            let _ = cx.fs.on(|t| t.epoll_mask(epfd as u32, e, EPOLL_FLAGS));
        }
    }
    out.len() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Arch;
    use crate::tests::{DATA, World};

    /// A pipe's 64 KiB are counted when it is made: with the memory no
    /// reservation holds exhausted by others, a cell with a memory limit
    /// still writes to it; a cell without one is refused.
    #[test]
    fn a_reserved_cell_writes_to_its_pipe_when_the_kernel_is_short() {
        for (limit, result) in [(None, -ENOBUFS), (Some((0, 1024)), 8)] {
            let mut w = World::new(Arch::Aarch64);
            w.frames.metered = limit;
            assert_eq!(w.call(59 /* pipe2 */, &[DATA, 0]).0, 0);
            let end = w.peek(DATA + 4, 4);
            let end = u32::from_le_bytes(end.try_into().unwrap());
            w.services.room = Some(0);
            let wrote = w.call(64 /* write */, &[end as u64, DATA, 8]).0;
            assert_eq!(wrote, result, "limit {limit:?}");
        }
    }
}
