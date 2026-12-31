//! The Linux system-call interface of Rhizo cells (spec `linux-abi`).
//!
//! [`Abi::handle`] decodes the call from a cell's saved registers with the
//! Linux convention of its architecture, runs it against the cell's address
//! space and the kernel [`Services`], and writes the result (or the negated
//! `errno`) back. Everything goes through traits, so it is tested on the host.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod calls;
mod count;
mod devices;
mod exec;
mod execve;
mod files;
mod links;
mod locks;
mod maps;
mod packets;
mod pages;
mod poll;
mod proc;
mod process;
mod services;
mod signals;
mod sockets;
pub mod start;
mod streams;
mod system;
mod threads;

pub use calls::Arch;
pub use count::{PIPE_BYTES, files_hold, queues_hold, sums_hold};
pub use exec::{ExecError, exec};
pub use execve::first_line;
pub use pages::{FilePages, PageCache, own_copy};
pub use services::{Handles, Kernel, Services, Sockets, drop_handed_back};
pub use signals::frame;

use calls::*;
use core::fmt;
use maps::*;
use rhizo_cell::memory::{self, Paged, Pager};
use rhizo_cell::quota::Quota;
use rhizo_cell::space::{self, Frames, TooManyRanges, WxRanges};
use rhizo_cell::threads::{Thread, Wait};
use rhizo_cell::{Cell, FpState, MMAP_BASE, STACK_LIMIT, STACK_TOP, USER_END, USER_START};
use rhizo_fs::Files;
use rhizo_hal::{Console, PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, MapError, PageFlags, PageSize, PageTable};
use rhizo_mm::{FRAME_SIZE, LARGE_PAGE_SIZE, align_up};
use rhizo_net::Ports;
use system::*;

/// Linux `errno` values used here.
pub mod errno {
    pub const EPERM: i64 = 1;
    pub const ENOENT: i64 = 2;
    pub const E2BIG: i64 = 7;
    pub const ENOEXEC: i64 = 8;
    pub const EBADF: i64 = 9;
    pub const EAGAIN: i64 = 11;
    pub const ENOMEM: i64 = 12;
    pub const EACCES: i64 = 13;
    pub const EFAULT: i64 = 14;
    pub const EINVAL: i64 = 22;
    pub const ESRCH: i64 = 3;
    pub const EINTR: i64 = 4;
    pub const ENODEV: i64 = 19;
    pub const ENOTTY: i64 = 25;
    pub const ESPIPE: i64 = 29;
    pub const EPIPE: i64 = 32;
    pub const ENOSYS: i64 = 38;
    pub const ENOTSOCK: i64 = 88;
    pub const ENOPROTOOPT: i64 = 92;
    pub const EPROTONOSUPPORT: i64 = 93;
    pub const ESOCKTNOSUPPORT: i64 = 94;
    pub const EOPNOTSUPP: i64 = 95;
    pub const EAFNOSUPPORT: i64 = 97;
    pub const EADDRINUSE: i64 = 98;
    pub const ENOBUFS: i64 = 105;
    pub const ENOTCONN: i64 = 107;
    pub const EINPROGRESS: i64 = 115;
    pub const ETIMEDOUT: i64 = 110;
}
use errno::*;

/// What the cell does after a system call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Return to the calling thread (the result is in its registers).
    Resume,
    /// Let other cells run first, then resume the cell.
    Yield,
    /// The calling thread stopped: it waits (a sleep, a futex or
    /// descriptors, recorded in the cell's thread table) or it exited.
    /// Another thread of the cell runs, or the cell waits as its threads
    /// say. A thread waiting on descriptors ([`Wait::Io`]) is back at its
    /// system-call instruction: when it runs again, it makes the call again
    /// (design D3 of `add-sockets-and-poll`).
    Block,
    /// The cell exited with this status (0–255).
    Exit(i32),
    /// Return to the cell once the kernel delivered the signals now
    /// deliverable to its threads ([`Abi::deliver`]; change `add-signals`,
    /// design D4). The thread's FP/SIMD state may have changed in memory.
    Signal,
    /// The program an `execve` starts is whole, and takes the place of the
    /// cell's once the kernel lets it ([`Abi::let_replace`]) and goes on with
    /// the call, on one CPU and with no other in the cell. Else as
    /// [`Yield`](Self::Yield).
    Replace,
    /// The cell ends by this signal's default action (design D7).
    Signaled(u8),
}

pub use process::{Fork, put_number};
pub use signals::Delivered;

pub use rhizo_cell::memory::NoPager;

/// A write's result on a broken pipe, matched in the dispatch.
const EPIPE_RESULT: i64 = -EPIPE;

/// Wakes the threads of `cell` waiting on descriptors if its pipes, event
/// counters or `epoll` instances `changed` (kept off the common path).
#[cold]
#[inline(never)]
fn wake_on_fs_change(cell: &mut Cell, changed: bool) {
    if changed {
        cell.threads.wake_io();
    }
}

/// Whether the call of `thread` moved bytes and is to be made again.
fn goes_on(thread: &Thread) -> bool {
    thread.done != 0 && thread.done & Thread::CUT == 0 && thread.wait != Wait::Closed
}

/// Ends the turns of `cell`'s calls that are over, in a crew: the threads
/// that may wait for one make their calls again.
#[inline(always)]
fn end_turns(cell: &mut Cell, files: &mut impl rhizo_fs::Files) {
    if files.in_turn() && files.end_turns(|tid| cell.threads.get(tid).is_some_and(goes_on)) {
        let me = cell.threads.current().tid;
        for t in cell.threads.iter_mut().filter(|t| t.tid != me) {
            if let Wait::Volume = t.wait {
                t.wait = Wait::Answered;
            }
        }
    }
}

/// Everything a call needs to reach the cell's memory and the kernel.
pub struct Context<'a, F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>> {
    pub pt: PageTable<F>,
    pub mem: &'a mut M,
    pub tlb: &'a mut T,
    pub frames: &'a mut A,
    pub services: &'a mut S::Services,
    /// The cell's files and descriptors.
    pub fs: &'a mut S::Files,
    /// The sockets of every cell (spec `networking`), reached only by the
    /// calls that use them.
    pub net: &'a mut S::Sockets,
    /// On entry, the deadline of the blocked call the thread makes again,
    /// if any (it keeps its timeout); a call that blocks on descriptors sets
    /// the deadline it waits for ([`Wait::Io`]).
    pub deadline: Option<u64>,
    /// Brings in pages that are not mapped yet (lazy resume); [`NoPager`]
    /// otherwise.
    pub pager: &'a mut S::Pager,
    /// The frames of mapped file pages.
    pub pages: &'a mut S::Pages,
}

impl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>> fmt::Debug
    for Context<'_, F, M, T, A, S>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context").finish_non_exhaustive()
    }
}

impl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>> Context<'_, F, M, T, A, S> {
    /// Copies cell memory at `addr` into `out`.
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), memory::Fault> {
        memory::read(&self.pt, self.mem, self.pager, addr, out)
    }

    /// Copies `data` to cell memory at `addr`.
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), memory::Fault> {
        memory::write(&self.pt, self.mem, self.pager, addr, data)
    }

    /// [`Services::party`]; a cell of one process asks nothing.
    #[inline(always)]
    fn party(&mut self, cell: u32) -> u32 {
        match S::Files::CREW {
            true => self.services.party(cell),
            false => cell,
        }
    }
}

/// The system-call handler.
#[derive(Debug)]
pub struct Abi {
    arch: Arch,
    /// Unimplemented call numbers already reported: one bit each below 1023
    /// (beyond every Linux call number), and bit 1023 for all larger ones,
    /// so no cell can make the kernel print without end.
    reported: [u64; 16],
    /// Where the cell's ephemeral ports go next, 0 before the first (design
    /// D2 of `close-cross-cell-leaks`): two bytes, so the handler, kept
    /// with every cell, does not grow.
    next_port: u16,
    /// Whether a `getrandom` was cut in this cell: what its threads have of
    /// one before that comes from the cell it is a copy of, which was given
    /// the same bytes (design D2 of `bound-long-calls`).
    cut: bool,
    /// The program an `execve` is loading (design D4 of
    /// `add-cell-processes`): only while that call is cut.
    exec: Option<alloc::boxed::Box<execve::Exec>>,
}

/// `AT_FDCWD` as a system-call argument.
const AT_FDCWD: u64 = -100i64 as u64;
/// What a call returns when it must wait ([`Outcome::Block`]); never a
/// Linux result.
const BLOCK: i64 = i64::MIN;
/// As [`BLOCK`], for the disk of a volume ([`Wait::Volume`]).
const VOLUME: i64 = BLOCK + 1;
/// As [`BLOCK`], with the thread's [`Wait::Commit`] already set.
const COMMIT: i64 = BLOCK + 2;
/// As [`BLOCK`], of a call that moves bytes and gives up the CPU between two
/// pieces, its count in [`Thread::done`] ([`Outcome::Yield`]).
const PIECE: i64 = BLOCK + 3;
/// As [`PIECE`], at the descriptor's own offset: the other threads of the
/// cell wait for the end of the call (design D4 of `bound-long-calls`).
const OWN_PIECE: i64 = BLOCK + 4;
/// As [`BLOCK`]: a read of a device, which [`Abi::read_device`] makes.
const DEVICE: i64 = BLOCK + 5;
/// As [`BLOCK`], for the host's answer to a [`Fork`] ([`Wait::Reply`]).
const REPLY: i64 = BLOCK + 6;
/// Bytes copied per step when moving data between a cell and the kernel.
const CHUNK: usize = 256;

impl Abi {
    /// A handler for cells of `arch`.
    pub const fn new(arch: Arch) -> Self {
        Self {
            arch,
            reported: [0; 16],
            next_port: 0,
            cut: false,
            exec: None,
        }
    }

    /// Delivers the signals `cell`'s current thread can take now (change
    /// `add-signals`, design D4): handlers entered, one frame on another,
    /// or the cell ends by a default action.
    pub fn deliver<F, M, T, A, S>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
    ) -> Delivered
    where
        F: EntryFormat,
        M: PhysicalMemory,
        T: Tlb,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        let delivered = signals::deliver(cell, cx, self.arch);
        end_turns(cell, cx.fs);
        delivered
    }

    /// Whether [`notice`](Self::notice) of `n` would wake a thread of
    /// `cell`, which may write its memory: decided from its records alone,
    /// for a cell whose tables are not there (a parked one).
    pub fn notice_wakes(&self, cell: &Cell, n: &rhizo_cell::signals::Notice) -> bool {
        signals::notice_wakes(cell, n)
    }

    /// Whether `n`, which wakes a thread of `cell`, ends the cell once that
    /// thread takes it: decided from its records alone, too.
    pub fn notice_ends(&self, cell: &Cell, n: &rhizo_cell::signals::Notice) -> bool {
        signals::notice_ends(cell, n)
    }

    /// Posts a signal another cell or the host sent `cell` (change
    /// `add-signals`, design D8): the threads it interrupts wake. Returns
    /// whether a thread of `cell` can run now.
    pub fn notice<F, M, T, A, S>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
        notice: rhizo_cell::signals::Notice,
    ) -> bool
    where
        F: EntryFormat,
        M: PhysicalMemory,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        signals::notice(cell, cx, self.arch, notice)
    }

    /// Fires `cell`'s timer if it is due, out of any thread's turn (task 3.1
    /// of `add-signals`): its signal is posted and the threads it
    /// interrupts wake.
    pub fn fire_timer<F, M, T, A, S>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
    ) where
        F: EntryFormat,
        M: PhysicalMemory,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        signals::fire_timer(cell, cx, self.arch);
    }

    /// Wakes the threads of `cell`, just restored from a snapshot, that a
    /// signal pending in it interrupts (change `add-signals`, design D11).
    pub fn wake<F, M, T, A, S>(&self, cell: &mut Cell, cx: &mut Context<'_, F, M, T, A, S>)
    where
        F: EntryFormat,
        M: PhysicalMemory,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        signals::wake_waiters(cell, cx, self.arch);
    }

    /// A fault of `cell`'s current thread that the kernel does not resolve
    /// raised `sig` with `info` (`esr`: the AArch64 syndrome; change
    /// `add-signals`, design D7): its handler is entered, or the cell ends.
    pub fn fault<F, M, T, A, S>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
        sig: u8,
        info: rhizo_cell::signals::Info,
        esr: Option<u64>,
    ) -> Delivered
    where
        F: EntryFormat,
        M: PhysicalMemory,
        T: Tlb,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        let delivered = signals::fault(cell, cx, self.arch, sig, info, esr);
        end_turns(cell, cx.fs);
        delivered
    }

    /// Runs the system call saved in `cell`'s registers and stores its result
    /// there.
    #[inline(always)]
    pub fn handle<F, M, T, A, S>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
    ) -> Outcome
    where
        F: EntryFormat,
        M: PhysicalMemory,
        T: Tlb,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        cx.fs.begins();
        let outcome = self.call(cell, cx);
        end_turns(cell, cx.fs);
        outcome
    }

    // Called from one place, on every system call: too large to be inlined
    // there unasked, which costs a call 17 instructions.
    #[inline(always)]
    fn call<F, M, T, A, S>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
    ) -> Outcome
    where
        F: EntryFormat,
        M: PhysicalMemory,
        T: Tlb,
        A: Frames,
        S: Kernel<F, M, A>,
    {
        let (nr, a) = self.arch.call(cell);
        // Only another thread of the cell can wait for its pipes, event
        // counters and `epoll` instances (design D3 of
        // `add-socket-wait-queues`).
        let fs_seen = if cell.threads.look() {
            let tid = cell.threads.current().tid;
            if cell.threads.waits_for_open(tid) {
                // Made again, runnable, once the memory call of another
                // thread ended (design D4 of `bound-long-calls`).
                cell.regs_mut().pc -= self.arch.syscall_len();
                return Outcome::Block;
            }
            let wait = cell.threads.current().wait;
            if let Wait::Closed = wait {
                return Self::end_closed(cell);
            }
            cell.threads.looked();
            Some((cx.fs.look(|t| t.changes()), wait == Wait::Cut))
        } else {
            None
        };
        #[cfg(debug_assertions)]
        let tables = cx.fs.alone().map(|fs| fs.tables());
        let result = match self.arch.decode(nr) {
            // The first change after a copy of the cell was made. This is the
            // one list of the calls that may change the tables: others pay
            // nothing for it, and one missing here is caught below.
            // `epoll_wait` asks once it has something to change, and reads
            // and writes once they know that it is no socket.
            Some(
                sys @ (Sys::Openat
                | Sys::Open
                | Sys::Close
                | Sys::CloseRange
                | Sys::Lseek
                | Sys::Getdents64
                | Sys::Mkdirat
                | Sys::Mkdir
                | Sys::Symlinkat
                | Sys::Symlink
                | Sys::Unlinkat
                | Sys::Unlink
                | Sys::Rmdir
                | Sys::Renameat
                | Sys::Renameat2
                | Sys::Rename
                | Sys::Chdir
                | Sys::Fchdir
                | Sys::Ftruncate
                | Sys::Dup
                | Sys::Dup2
                | Sys::Dup3
                | Sys::Fcntl
                | Sys::Flock
                | Sys::Ioctl
                | Sys::Pipe2
                | Sys::Pipe
                | Sys::Eventfd2
                | Sys::Eventfd
                | Sys::EpollCreate1
                | Sys::EpollCreate
                | Sys::EpollCtl
                | Sys::Socket
                | Sys::Socketpair
                | Sys::Bind
                | Sys::Connect
                | Sys::Accept
                | Sys::Accept4
                | Sys::Recvmsg),
            ) if cx.fs.is_shared()
                && let Some(refused) = cx.without_tables(sys, a) =>
            {
                refused
            }
            // One thread of several: only it ends.
            Some(Sys::Exit) if cell.threads.len() > 1 => {
                threads::exit_thread(cell, cx);
                return Outcome::Block;
            }
            Some(Sys::Exit | Sys::ExitGroup) => {
                let status = (a[0] & 0xff) as i32;
                cell.exit_status = Some(status);
                return Outcome::Exit(status);
            }
            Some(Sys::Clone) => {
                let args = threads::clone_args(a, self.arch == Arch::X86_64);
                threads::clone(cell, cx, args)
            }
            Some(Sys::Fork) => process::ask(cell, cx.services, Fork::plain(false)),
            Some(Sys::Vfork) => process::ask(cell, cx.services, Fork::plain(true)),
            Some(Sys::Clone3) => match threads::clone3_args(cx, a[0], a[1]) {
                Ok(args) => threads::clone(cell, cx, args),
                Err(e) => e,
            },
            Some(Sys::Write) => {
                let thread = cell.threads.current_mut();
                match files::write(cx, thread, cell.id, a[0], a[1], a[2], None) {
                    EPIPE_RESULT => return signals::broken_pipe(cell, cx, a[0], 0),
                    r => r,
                }
            }
            Some(Sys::Writev) => {
                let thread = cell.threads.current_mut();
                match writev(cx, thread, cell.id, a[0], a[1], a[2], false) {
                    EPIPE_RESULT => return signals::broken_pipe(cell, cx, a[0], 0),
                    r => files::written(cx, thread, a[0] as u32, r),
                }
            }
            Some(Sys::Readv) => {
                let thread = cell.threads.current_mut();
                writev(cx, thread, cell.id, a[0], a[1], a[2], true)
            }
            Some(Sys::Pipe2) => poll::pipe2(cx, a[0], a[1]),
            Some(Sys::Pipe) => poll::pipe2(cx, a[0], 0),
            Some(Sys::Eventfd2) => poll::eventfd2(cx, a[0], a[1]),
            Some(Sys::Eventfd) => poll::eventfd2(cx, a[0], 0),
            Some(Sys::Poll) => {
                let ms = a[2] as i32;
                poll::poll(cx, a[0], a[1], (ms >= 0).then(|| ms as u64 * 1_000_000))
            }
            Some(Sys::Ppoll) => match signals::masked(cell, cx, a[3], a[4], |cx| {
                match poll::timespec_timeout(cx, a[2]) {
                    Ok(timeout) => poll::poll(cx, a[0], a[1], timeout),
                    Err(e) => e,
                }
            }) {
                Ok(r) => r,
                Err(interrupted) => return interrupted,
            },
            Some(Sys::EpollCreate1) => poll::epoll_create(cx, a[0]),
            Some(Sys::EpollCreate) if (a[0] as i32) <= 0 => -EINVAL,
            Some(Sys::EpollCreate) => poll::epoll_create(cx, 0),
            Some(Sys::EpollCtl) => poll::epoll_ctl(cx, self.arch, a[0], a[1], a[2], a[3]),
            Some(Sys::EpollWait) => {
                poll::epoll_wait(cx, cell.id, self.arch, a[0], a[1], a[2], a[3])
            }
            Some(Sys::EpollPwait) => {
                let (arch, id) = (self.arch, cell.id);
                match signals::masked(cell, cx, a[4], a[5], |cx| {
                    poll::epoll_wait(cx, id, arch, a[0], a[1], a[2], a[3])
                }) {
                    Ok(r) => r,
                    Err(interrupted) => return interrupted,
                }
            }
            // Sockets belong to the cell's own network (design D5 of
            // `add-cell-hierarchy`).
            Some(Sys::Socket) => {
                self.with_ports(cell, cx, |cx, _| sockets::socket(cx, a[0], a[1], a[2]))
            }
            Some(Sys::Socketpair) => self.with_ports(cell, cx, |cx, _| sockets::socketpair(cx, a)),
            Some(Sys::Bind) => {
                self.with_ports(cell, cx, |cx, _| sockets::bind(cx, a[0], a[1], a[2]))
            }
            Some(Sys::Listen) => self.with_ports(cell, cx, |cx, _| sockets::listen(cx, a[0], a[1])),
            Some(Sys::Accept) => sockets::accept(cx, a[0], a[1], a[2], 0),
            Some(Sys::Accept4) => sockets::accept(cx, a[0], a[1], a[2], a[3]),
            Some(Sys::Connect) => {
                let id = cx.party(cell.id);
                self.with_ports(cell, cx, |cx, _| sockets::connect(cx, id, a[0], a[1], a[2]))
            }
            Some(Sys::Getsockname) => sockets::name(cx, a[0], a[1], a[2], false),
            Some(Sys::Getpeername) => sockets::name(cx, a[0], a[1], a[2], true),
            Some(Sys::Sendto) => {
                match self.with_ports(cell, cx, |cx, done| sockets::sendto(cx, a, done)) {
                    EPIPE_RESULT => return signals::broken_pipe(cell, cx, a[0], a[3]),
                    r => r,
                }
            }
            Some(Sys::Recvfrom) => sockets::recvfrom(cx, a),
            Some(Sys::Sendmsg) => {
                let id = cx.party(cell.id);
                match self.with_ports(cell, cx, |cx, done| {
                    sockets::sendmsg(cx, id, a[0], a[1], a[2], done)
                }) {
                    EPIPE_RESULT => return signals::broken_pipe(cell, cx, a[0], a[2]),
                    r => r,
                }
            }
            Some(Sys::Recvmsg) => {
                let id = cx.party(cell.id);
                sockets::recvmsg(cx, id, a[0], a[1], a[2])
            }
            Some(Sys::Shutdown) => sockets::shutdown(cx, a[0], a[1]),
            Some(Sys::Setsockopt) => sockets::setsockopt(cx, a),
            Some(Sys::Getsockopt) => sockets::getsockopt(cx, a),
            Some(Sys::Brk) => return memory_call(cell, cx, self.arch, a, brk),
            Some(Sys::Mmap) => return memory_call(cell, cx, self.arch, a, mmap),
            Some(Sys::Execve) => {
                let from = execve::From {
                    dir: AT_FDCWD,
                    path: a[0],
                    argv: a[1],
                    envp: a[2],
                    flags: 0,
                };
                return execve::execve(&mut self.exec, cell, cx, self.arch, &from);
            }
            Some(Sys::Execveat) => {
                let from = execve::From {
                    dir: a[0],
                    path: a[1],
                    argv: a[2],
                    envp: a[3],
                    flags: a[4],
                };
                return execve::execve(&mut self.exec, cell, cx, self.arch, &from);
            }
            Some(Sys::Munmap) => return memory_call(cell, cx, self.arch, a, munmap),
            Some(Sys::Getpid) => cell.pid as i64,
            Some(Sys::Getppid) => i64::from(cx.services.parent(cell.id)),
            Some(Sys::Gettid) => cell.threads.current().tid as i64,
            Some(Sys::SetTidAddress) => {
                let thread = cell.threads.current_mut();
                thread.clear_tid = a[0];
                thread.tid as i64
            }
            Some(Sys::Uname) => uname(cx, self.arch, a[0]),
            Some(Sys::ClockGettime) => clock_gettime(cx, a[0], a[1]),
            Some(Sys::Time) => time(cx, a[0]),
            Some(Sys::Gettimeofday) => gettimeofday(cx, a[0], a[1]),
            Some(Sys::ClockGetres) => clock_getres(cx, a[0], a[1]),
            Some(Sys::Capget) => capget(cx, a[0], a[1]),
            Some(Sys::Prctl) => prctl(cx, a[0], a[1]),
            Some(Sys::SchedGetparam) => sched_policy(cell, cx, a[0], Some(a[1])),
            Some(Sys::SchedGetscheduler) => sched_policy(cell, cx, a[0], None),
            // Declined on purpose, as `rseq`: libuv falls back to `epoll`.
            Some(Sys::IoUringSetup) => -ENOSYS,
            Some(Sys::Getrandom) => return self.fill_all(cell, cx, true, a[0], a[1]),
            Some(Sys::RtSigaction) => signals::rt_sigaction(cell, cx, self.arch == Arch::X86_64, a),
            Some(Sys::RtSigprocmask) => return signals::rt_sigprocmask(cell, cx, a),
            Some(Sys::RtSigreturn) => return signals::rt_sigreturn(cell, cx, self.arch),
            Some(Sys::RtSigpending) => signals::rt_sigpending(cell, cx, a[0], a[1]),
            Some(Sys::Getitimer) => signals::getitimer(cell, cx, a[0], a[1]),
            Some(Sys::Setitimer) => return signals::setitimer(cell, cx, a[0], a[1], a[2]),
            Some(Sys::Alarm) => return signals::alarm(cell, cx, a[0]),
            Some(Sys::Kill) => return signals::kill(cell, cx, self.arch, a[0], a[1]),
            Some(Sys::Tkill) => return signals::tgkill(cell, cx, self.arch, None, a[0], a[1]),
            Some(Sys::Tgkill) => {
                return signals::tgkill(cell, cx, self.arch, Some(a[0]), a[1], a[2]);
            }
            Some(Sys::PidfdSendSignal) => signals::pidfd_send_signal(cell, cx, a),
            Some(Sys::RtSigsuspend) => return signals::suspend(cell, cx, a[0], a[1]),
            Some(Sys::Pause) => return signals::suspend(cell, cx, 0, 0),
            Some(Sys::RtSigtimedwait) => return signals::rt_sigtimedwait(cell, cx, a),
            Some(Sys::Ioctl) => files::ioctl(cx, a[0], a[1], a[2]),
            Some(Sys::ArchPrctl) => arch_prctl(cell, cx, a[0], a[1]),
            Some(Sys::Mprotect) => return memory_call(cell, cx, self.arch, a, mprotect),
            Some(Sys::Madvise) if a[2] == MADV_DONTNEED => {
                return memory_call(cell, cx, self.arch, a, dontneed);
            }
            Some(Sys::Sysinfo) => sysinfo(cell, cx, a[0]),
            Some(Sys::Statx) => files::statx(cx, a),
            // One CPU: what a cell's threads may count on running at once.
            Some(Sys::SchedGetaffinity) if a[1] < 8 => -EINVAL,
            Some(Sys::SchedGetaffinity) => match put(cx, a[2], &1u64.to_le_bytes()) {
                0 => 8,
                e => e,
            },
            // Advice changes nothing for files in memory.
            Some(Sys::Fadvise64) => match cx.fs.look(|t| t.kind(a[0] as u32)) {
                Ok(rhizo_fs::Kind::Pipe | rhizo_fs::Kind::Socket) => -ESPIPE,
                Ok(rhizo_fs::Kind::Handle) => -EBADF,
                Ok(_) => 0,
                Err(e) => -e.errno(),
            },
            // Robust futex lists are never walked (no thread dies holding a
            // lock without its cell ending too: a signal that ends a
            // thread ends the cell).
            Some(Sys::SetRobustList) => 0,
            // Declined on purpose (as on Linux built without it): libc falls
            // back, so it is not reported as missing.
            Some(Sys::Rseq) => -ENOSYS,
            Some(Sys::Prlimit64) => rlimit(cx, &cell.quota, a[1], a[3]),
            Some(Sys::Getrlimit) => rlimit(cx, &cell.quota, a[0], a[1]),
            Some(Sys::Readlink) => links::readlinkat(cx, AT_FDCWD, a[0], a[1], a[2]),
            Some(Sys::Readlinkat) => links::readlinkat(cx, a[0], a[1], a[2], a[3]),
            Some(Sys::Symlink) => links::symlinkat(cx, a[0], AT_FDCWD, a[1]),
            Some(Sys::Symlinkat) => links::symlinkat(cx, a[0], a[1], a[2]),
            // Cells run as root of their own world: uid, gid 0; no parent.
            Some(Sys::Ids) => 0,
            // Files keep fixed modes (0644, directories 0755): the mask
            // they show, which a cell reads and cannot change.
            Some(Sys::Umask) => 0o022,
            // The same modes: a change of mode of a file that exists
            // succeeds and changes nothing.
            Some(Sys::Chmod) => files::fchmodat(cx, AT_FDCWD, a[0]),
            Some(Sys::Fchmodat) => files::fchmodat(cx, a[0], a[1]),
            Some(Sys::Fchmod) => match cx.fs.look(|t| t.kind(a[0] as u32)) {
                Ok(rhizo_fs::Kind::Handle) => -EBADF,
                kind => kind.map_or_else(files::err, |_| 0),
            },
            Some(Sys::Sigaltstack) => {
                signals::sigaltstack(cell, cx, self.arch == Arch::X86_64, a[0], a[1])
            }
            Some(Sys::Madvise) => madvise(cx, a[0], a[1], a[2]),
            Some(Sys::Futex) => match threads::futex(cell, cx, a) {
                Some(result) => result,
                None => return Outcome::Block,
            },
            Some(Sys::Fstat) => files::fstat(cx, self.arch, a[0], a[1]),
            Some(Sys::Newfstatat) => files::newfstatat(cx, self.arch, a[0], a[1], a[2], a[3]),
            Some(Sys::Stat) => files::newfstatat(cx, self.arch, AT_FDCWD, a[0], a[1], 0),
            Some(Sys::Lstat) => {
                let flags = files::AT_SYMLINK_NOFOLLOW;
                files::newfstatat(cx, self.arch, AT_FDCWD, a[0], a[1], flags)
            }
            Some(Sys::Openat) => files::openat(cx, self.arch, cell, a[0], a[1], a[2]),
            Some(Sys::Open) => files::openat(cx, self.arch, cell, AT_FDCWD, a[0], a[1]),
            Some(Sys::Close) => {
                self.replaced(cell, cx, a[0]);
                files::close(cx, a[0])
            }
            Some(Sys::Read) => {
                let thread = cell.threads.current_mut();
                files::read(cx, thread, cell.id, a[0], a[1], a[2], None)
            }
            Some(Sys::Pread) => match a[3] as i64 {
                at if at < 0 => -EINVAL,
                at => {
                    let thread = cell.threads.current_mut();
                    files::read(cx, thread, cell.id, a[0], a[1], a[2], Some(at as u64))
                }
            },
            Some(Sys::Pwrite) => match a[3] as i64 {
                at if at < 0 => -EINVAL,
                at => {
                    let thread = cell.threads.current_mut();
                    files::write(cx, thread, cell.id, a[0], a[1], a[2], Some(at as u64))
                }
            },
            Some(Sys::Lseek) => files::lseek(cx, a[0], a[1], a[2]),
            Some(Sys::Getdents64) => files::getdents64(cx, a[0], a[1], a[2]),
            Some(Sys::Mkdirat) => files::mkdirat(cx, a[0], a[1]),
            Some(Sys::Mkdir) => files::mkdirat(cx, AT_FDCWD, a[0]),
            Some(Sys::Unlinkat) => files::unlinkat(cx, cell.id, a[0], a[1], a[2]),
            Some(Sys::Unlink) => files::unlinkat(cx, cell.id, AT_FDCWD, a[0], 0),
            Some(Sys::Rmdir) => files::unlinkat(cx, cell.id, AT_FDCWD, a[0], 0x200),
            Some(Sys::Renameat) => files::renameat(cx, a, 0),
            Some(Sys::Renameat2) => files::renameat(cx, a, a[4]),
            Some(Sys::Rename) => files::renameat(cx, [AT_FDCWD, a[0], AT_FDCWD, a[1], 0, 0], 0),
            Some(Sys::Getcwd) => files::getcwd(cx, a[0], a[1]),
            Some(Sys::Chdir) => files::chdir(cx, a[0]),
            Some(Sys::Fchdir) => {
                (cx.fs.on(|t| t.fchdir(a[0] as u32))).map_or_else(files::err, |()| 0)
            }
            Some(Sys::Utimensat) => files::utimensat(cx, a),
            Some(Sys::Ftruncate) => files::ftruncate(cx, cell.id, a[0], a[1]),
            Some(Sys::Fsync) => files::fsync(cx, cell.threads.current_mut(), a[0]),
            Some(Sys::Dup) => files::dup(cx, a[0], 0, false, false),
            Some(Sys::CloseRange) => {
                let (first, last) = (a[0] as u32, a[1] as u32);
                let alone = cell.threads.len() == 1;
                match files::close_range_flags(first, last, a[2] as u32, alone) {
                    None => -EINVAL,
                    Some(true) => {
                        cx.fs.on(|t| t.mark_cloexec(first, last));
                        0
                    }
                    Some(false) => {
                        if !alone {
                            self.end_calls_on(cell, cx, first, last);
                        }
                        files::close_range(cx, first, last)
                    }
                }
            }
            Some(Sys::Dup2) => match cx.fs.look(|t| t.kind(a[0] as u32)) {
                Ok(_) if a[0] as u32 == a[1] as u32 => (a[1] as u32).into(),
                Ok(_) => {
                    self.replaced(cell, cx, a[1]);
                    files::dup(cx, a[0], a[1], true, false)
                }
                Err(e) => files::err(e),
            },
            Some(Sys::Dup3) => {
                if files::can_dup3(cx, a[0], a[1], a[2]) {
                    self.replaced(cell, cx, a[1]);
                }
                files::dup3(cx, a[0], a[1], a[2])
            }
            Some(Sys::Fcntl) => files::fcntl(cx, (cell.pid, cell.id), a[0], a[1], a[2]),
            Some(Sys::Flock) => locks::flock(cx, cell.id, a[0], a[1]),
            Some(Sys::Faccessat) => files::faccessat(cx, a[0], a[1], a[2], 0),
            Some(Sys::Faccessat2) => files::faccessat(cx, a[0], a[1], a[2], a[3]),
            Some(Sys::Access) => files::faccessat(cx, AT_FDCWD, a[0], a[1], 0),
            Some(Sys::SchedYield) => {
                cell.regs_mut().gpr[0] = 0;
                return Outcome::Yield;
            }
            Some(Sys::Nanosleep) => match sleep_until(cx, 1, 0, a[0]) {
                Ok(until) => return signals::sleep(cell, cx, until, a[1]),
                Err(e) => e,
            },
            Some(Sys::Select) if a[0] != 0 => match poll::timeval_timeout(cx, a[4]) {
                Ok(timeout) => poll::select(cx, a, timeout),
                Err(e) => e,
            },
            // Without descriptors, `select` is a sleep (how MicroPython's
            // `time.sleep` waits).
            Some(Sys::Select) => match select_sleep(cx, a[4], true) {
                Ok(until) => return signals::sleep(cell, cx, until, 0),
                Err(e) => e,
            },
            Some(Sys::Pselect6) => match signals::pselect6(cell, cx, a) {
                Ok(r) => r,
                Err(out) => return out,
            },
            Some(Sys::ClockNanosleep) => match sleep_until(cx, a[0], a[1], a[2]) {
                // An absolute sleep leaves no time to tell.
                Ok(until) => return signals::sleep(cell, cx, until, (a[1] & 1 == 0) as u64 * a[3]),
                Err(e) => e,
            },
            None => {
                self.report_unimplemented(cell.id, nr, cx.services);
                -ENOSYS
            }
        };
        #[cfg(debug_assertions)]
        assert!(
            !cx.fs.is_shared() || cx.fs.alone().map(|fs| fs.tables()) == tables,
            "call {nr} copied shared tables without asking"
        );
        // Sockets whose last descriptor the call closed.
        if cx.fs.look(|t| t.has_released()) {
            for h in cx.fs.on(|t| t.take_released()) {
                cx.net.net().release(h);
            }
        }
        // Another thread of the cell may wait for what changed in its pipes,
        // event counters or `epoll` instances (design D3 of
        // `add-socket-wait-queues`).
        let mut was_cut = false;
        if let Some((seen, cut)) = fs_seen {
            wake_on_fs_change(cell, cx.fs.look(|t| t.changes()) != seen);
            was_cut = cut;
        }
        // One comparison with a number the instruction holds: no Linux result
        // is that low.
        if result <= -4096 {
            if result == DEVICE {
                return self.read_device(cell, cx, a);
            }
            if result != BLOCK {
                let outcome = self.wait_for_disk(cell, result);
                cx.fs.look(|t| cx.services.disk_wanted(t));
                return outcome;
            }
            cell.regs_mut().pc -= self.arch.syscall_len();
            cx.fs.waits();
            cell.threads.block(Wait::Io { until: cx.deadline });
            return Outcome::Block;
        }
        // A signal that came between two pieces waited for this.
        if was_cut && cell.signals.is_some() {
            cell.regs_mut().gpr[0] = result as u64;
            return Outcome::Signal;
        }
        // The result goes in x0 / rax, which is gpr[0] on both.
        cell.regs_mut().gpr[0] = result as u64;
        Outcome::Resume
    }

    /// The calling thread waits for the disk, as `result` says ([`VOLUME`]
    /// or [`COMMIT`]), or for the host ([`REPLY`]), or can run and stopped between two pieces ([`PIECE`]
    /// or [`OWN_PIECE`]).
    #[cold]
    #[inline(never)]
    fn wait_for_disk(&self, cell: &mut Cell, result: i64) -> Outcome {
        if matches!(result, PIECE | OWN_PIECE) {
            cell.threads.cut(result == OWN_PIECE);
            cell.regs_mut().pc -= self.arch.syscall_len();
            return Outcome::Yield;
        }
        debug_assert!(
            matches!(result, VOLUME | COMMIT | REPLY),
            "no such wait: {result}"
        );
        let thread = cell.threads.current_mut();
        match result {
            VOLUME => thread.wait = Wait::Volume,
            REPLY => thread.wait = Wait::Reply,
            _ => {}
        }
        if result != COMMIT || thread.done != 0 {
            thread.regs.pc -= self.arch.syscall_len(); // made again
        }
        Outcome::Block
    }

    /// The calling thread closes descriptor `fd`, or puts another file in its
    /// place: calls other threads make again on it are over, as those would
    /// look the number up again (design D6 of `bound-long-calls`).
    #[inline(always)]
    fn replaced<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
        &self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
        fd: u64,
    ) {
        if cell.threads.len() > 1 {
            self.end_calls_on(cell, cx, fd as u32, fd as u32);
        }
    }

    /// [`replaced`](Self::replaced) in a cell with other threads, for the
    /// descriptors open from `first` to `last`. One that
    /// was woken may run on another CPU already, its registers there: each
    /// is told, and ends its call itself ([`end_closed`](Self::end_closed)).
    /// One waiting for the commit of the bytes it moved sleeps on: its call
    /// is over, and returns their count then. The bytes of the others are
    /// durable if they are to be ([`files::written`]).
    #[cold]
    #[inline(never)]
    fn end_calls_on<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
        &self,
        cell: &mut Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
        first: u32,
        last: u32,
    ) {
        let mut gone = |fd| (first..=last).contains(&fd) && cx.fs.look(|t| t.kind(fd)).is_ok();
        let me = cell.threads.current().tid;
        for t in cell.threads.iter_mut().filter(|t| t.tid != me) {
            let (nr, a) = self.arch.call_in(&t.regs);
            let Some(sys) = self.arch.decode(nr).filter(|sys| sys.uses(a, &mut gone)) else {
                continue;
            };
            match &mut t.wait {
                // Between two pieces of a read of a device: it gave these, or in a
                // copy, which starts again, none ([`own_cuts`](Self::own_cuts)).
                Wait::Ready
                    if t.done & Thread::CUT != 0 && matches!(sys, Sys::Read | Sys::Pread) =>
                {
                    t.done = if self.cut {
                        devices::given(t.done) as u32
                    } else {
                        0
                    };
                    t.wait = Wait::Closed;
                }
                Wait::Again | Wait::Answered | Wait::Cut | Wait::Io { .. } | Wait::Volume => {
                    t.wait = Wait::Closed;
                }
                Wait::Commit { result, .. } if t.done != 0 => {
                    *result = core::mem::take(&mut t.done).into();
                    t.regs.pc += self.arch.syscall_len();
                }
                _ => {}
            }
        }
    }

    /// Readies `cell`, one of whose threads was cut in the middle of a call,
    /// for the next [`handle`](Self::handle), which goes on with it, without
    /// the thread making the call again.
    pub fn go_on(&self, cell: &mut Cell) {
        cell.threads.make_current(cell.threads.open);
        cell.regs_mut().pc += self.arch.syscall_len();
        // A memory call sees to it itself.
        if cell.threads.current().done & Thread::CUT == 0 {
            cell.threads.open = 0;
        }
    }

    /// The program an `execve` loaded ([`Outcome::Replace`]) may take the
    /// place of the cell's when the kernel goes on with that call: its root
    /// is then another, and the old one is the kernel's to give back.
    pub fn let_replace(&mut self) {
        if let Some(exec) = &mut self.exec {
            exec.replaces = true;
        }
    }

    /// Gives the program an unfinished `execve` was loading back to `frames`:
    /// the cell ends, or makes the call again from its start.
    pub fn give_up_exec<F: EntryFormat>(
        &mut self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) {
        if let Some(exec) = self.exec.take() {
            exec.give_up::<F>(mem, frames);
        }
    }

    /// Called before `cell` is suspended or becomes a template: its memory
    /// call cut half way, if any, is made again from its start, and what the
    /// call mapped where that start would meet it goes (design D2 of
    /// `bound-long-calls`). `false` when memory for a table of its own ran
    /// out: the call then goes on, to fail for the same. A call that moves
    /// bytes keeps its count, and goes on in the copy or after the load.
    pub fn undo_cut<F: EntryFormat>(
        &mut self,
        cell: &mut Cell,
        mem: &mut impl PhysicalMemory,
        tlb: &mut impl Tlb,
        frames: &mut impl Frames,
    ) -> bool {
        self.give_up_exec::<F>(mem, frames);
        let pt = PageTable::<F>::from_root(cell.root);
        let Some(t) = cell.threads.get(cell.threads.open) else {
            return true;
        };
        if t.done & Thread::CUT == 0 {
            return true;
        }
        let (nr, a) = self.arch.call_in(&t.regs);
        let mapped = match self.arch.decode(nr) {
            Some(Sys::Brk) if a[0] > cell.brk => {
                let old_end = align_up(cell.brk, FRAME_SIZE);
                Some((old_end, align_up(a[0], FRAME_SIZE) - old_end))
            }
            Some(Sys::Mmap) if a[3] & MAP_FIXED == 0 => {
                let len = align_up(a[1], FRAME_SIZE);
                Some((next_free(cell, len, a[3] & MAP_ANONYMOUS != 0), len))
            }
            _ => None,
        };
        let undone =
            mapped.is_none_or(|(at, len)| space::unmap(&pt, mem, tlb, frames, at, len).is_ok());
        let open = cell.threads.open;
        if let Some(t) = cell.threads.get_mut(open) {
            t.done = if undone { 0 } else { Thread::CUT | BACK as u32 };
        }
        if undone {
            cell.threads.open = 0;
        }
        undone
    }

    /// The first time a `getrandom` is cut in this cell, or goes on: any
    /// progress its threads have is that of the cell it is a copy of, and of
    /// a `getrandom`, as a cut memory call ends before any other. Asked
    /// here so that a copy, made far more often, pays nothing.
    fn own_cuts(&mut self, cell: &mut Cell) {
        if !core::mem::replace(&mut self.cut, true) {
            cell.threads.forget_cuts();
        }
    }

    /// The calling thread makes a call again whose descriptor another thread
    /// closed or replaced: it ends with the count of the bytes it moved, or
    /// with `EBADF`.
    #[cold]
    #[inline(never)]
    fn end_closed(cell: &mut Cell) -> Outcome {
        cell.threads.looked();
        let t = cell.threads.current_mut();
        let result = match core::mem::take(&mut t.done) {
            0 => -EBADF,
            moved => moved.into(),
        };
        t.regs.gpr[0] = result as u64;
        signals::waits::mask_back(cell, result);
        // One that came meanwhile waited for the call to end.
        match cell.signals {
            Some(_) => Outcome::Signal,
            None => Outcome::Resume,
        }
    }

    /// The disk answered requests of volumes `cell` has, or one of its views
    /// was revoked: threads waiting for a block make their calls again, and
    /// the calls whose commit is durable, or never will be (`EIO`), end
    /// (design D6 of `add-volumes`). Returns whether a thread can run now
    /// that could not. To be called before anything else is mounted in
    /// place of a view revoked.
    pub fn disk_answered(&self, cell: &mut Cell, fs: &mut impl rhizo_fs::Files) -> bool {
        let mut woken = false;
        for t in cell.threads.iter_mut() {
            match t.wait {
                Wait::Volume => t.wait = Wait::Answered,
                Wait::Commit {
                    result,
                    mount,
                    number,
                } => match fs.look(|t| t.is_durable(mount, number)) {
                    Ok(false) => continue,
                    Ok(true) if t.done != 0 => t.wait = Wait::Answered,
                    Ok(true) => {
                        t.regs.gpr[0] = result as u64;
                        t.wait = Wait::Ready;
                    }
                    Err(e) => {
                        if core::mem::take(&mut t.done) != 0 {
                            t.regs.pc += self.arch.syscall_len();
                        }
                        t.regs.gpr[0] = files::err(e) as u64;
                        t.wait = Wait::Ready;
                    }
                },
                _ => continue,
            }
            woken = true;
        }
        end_turns(cell, fs);
        woken
    }

    /// The calls of `cell` that moved bytes of a file, are to be made again
    /// and have their turn there: in a copy of a crew, whose files note none.
    pub fn take_turns<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
        &self,
        cell: &Cell,
        cx: &mut Context<'_, F, M, T, A, S>,
    ) {
        for t in cell.threads.iter().filter(|t| goes_on(t)) {
            let (nr, a) = self.arch.call_in(&t.regs);
            let (offset, changes) = match self.arch.decode(nr) {
                Some(Sys::Read | Sys::Readv) => (true, false),
                Some(Sys::Write | Sys::Writev) => (true, true),
                Some(Sys::Pwrite) => (false, true),
                _ => continue,
            };
            let fd = a[0] as u32;
            if let Ok(rhizo_fs::Kind::File) = cx.fs.look(|t| t.kind(fd)) {
                let spot = |t: &rhizo_fs::Tables| t.spot(fd, offset, changes);
                let _ = cx.fs.turn(t.tid, spot, |_| ((), true));
            }
        }
    }

    /// Runs `call`, a socket call that may make a socket or bind an
    /// ephemeral port, with the cell's own network and ports entered into
    /// the sockets (design D2 of `close-cross-cell-leaks`, D5 of
    /// `add-cell-hierarchy`), and the count its thread keeps.
    fn with_ports<'c, F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
        &mut self,
        cell: &mut Cell,
        cx: &mut Context<'c, F, M, T, A, S>,
        call: impl FnOnce(&mut Context<'c, F, M, T, A, S>, &mut u32) -> i64,
    ) -> i64 {
        // A cell with a memory limit is in a reserved domain, whose sockets
        // were admitted (design D4 of `add-cell-hierarchy`).
        let reserved = cx.reserved();
        let ports = Ports {
            next: self.next_port,
            reserved,
            domain: cell.domain,
            ..Ports::new(cx.party(cell.id))
        };
        cx.net.net().enter(ports);
        let result = call(cx, &mut cell.threads.current_mut().done);
        let ports = cx.net.net().leave();
        self.next_port = ports.map_or(0, |p| p.next);
        // A cell that reached the network card may hold a secret from
        // outside (design D22 of `add-cell-hierarchy`).
        cell.exposed |= ports.is_some_and(|p| p.out);
        if let Some((proto, ip, port)) = ports.and_then(|p| p.denied) {
            cx.services.egress_denied(cell.id, proto, ip, port);
        }
        result
    }

    fn report_unimplemented(&mut self, cell: u32, nr: u64, out: &mut impl Services) {
        let bit = nr.min(1023);
        let word = &mut self.reported[(bit / 64) as usize];
        if *word & (1 << (bit % 64)) != 0 {
            return;
        }
        *word |= 1 << (bit % 64);
        out.log(format_args!("cell {cell}: unimplemented syscall {nr}"));
    }
}

/// `writev`, or `readv` with `read`; made again after a wait or between two
/// pieces, it skips the bytes `thread` already moved.
fn writev<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u64,
    iov: u64,
    count: u64,
    read: bool,
) -> i64 {
    if count > 1024 {
        return -EINVAL;
    }
    if !read && count != 0 && streams::is_stream(cx, fd) {
        return write_stream(cx, thread, fd, iov, count);
    }
    if read
        || !matches!(
            cx.fs.look(|t| t.kind(fd as u32)),
            Ok(rhizo_fs::Kind::Console)
        )
    {
        return each_buffer(cx, thread, cell, fd, iov, count, read);
    }
    // Room for all it prints: past the first buffer the call may hold the
    // sockets, for the cell's observers.
    let done = u64::from(thread.done);
    let mut all = 0u64;
    for i in 0..count {
        let mut len = [0u8; 8];
        if cx.read(iov.wrapping_add(i * 16 + 8), &mut len).is_err() {
            break;
        }
        all = all.saturating_add(u64::from_le_bytes(len));
    }
    let all = all.min(files::MAX_COUNT);
    cx.services.expect_output(all.saturating_sub(done));
    let result = each_buffer(cx, thread, cell, fd, iov, count, read);
    if result != all as i64 {
        cx.services.less_output();
    }
    result
}

/// The buffers of a [`writev`], one after the other.
#[inline(always)]
fn each_buffer<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    cell: u32,
    fd: u64,
    iov: u64,
    count: u64,
    read: bool,
) -> i64 {
    let mut skip = u64::from(core::mem::take(&mut thread.done));
    let mut total = skip as i64;
    let before = skip;
    let mut look = skip + files::SMALL_LOOK;
    // One call, and one turn.
    if count > 1
        && cx.fs.alone().is_none()
        && let Ok(rhizo_fs::Kind::File) = cx.fs.look(|t| t.kind(fd as u32))
    {
        let spot = |t: &rhizo_fs::Tables| t.spot(fd as u32, true, !read);
        if let Err(e) = cx.fs.turn(thread.tid, spot, |_| ((), true)) {
            thread.done = skip as u32;
            return files::err(e);
        }
    }
    for i in 0..count {
        if total as u64 >= look {
            if let Some(result) = files::stops(cx, cell, fd, total as u64 - before) {
                thread.done = total as u32; // at most `MAX_COUNT`
                return result;
            }
            look = total as u64 + files::SMALL_LOOK;
        }
        let mut entry = [0u8; 16];
        if cx.read(iov.wrapping_add(i * 16), &mut entry).is_err() {
            return if total == 0 { -EFAULT } else { total };
        }
        let base = u64::from_le_bytes(entry[..8].try_into().unwrap_or_default());
        let len = u64::from_le_bytes(entry[8..].try_into().unwrap_or_default());
        let skipped = skip.min(len);
        if skipped != 0 {
            skip -= skipped;
            if skipped == len {
                continue;
            }
        }
        let base = base.wrapping_add(skipped);
        let len = (len - skipped).min(files::MAX_COUNT.saturating_sub(total as u64));
        let n = if read {
            match files::read(cx, thread, cell, fd, base, len, None) {
                // Ends short, never to be gone on with: a copy would share
                // the random bytes given.
                DEVICE if total >= devices::PIECE as i64 && cx.services.wanted(cell) => break,
                DEVICE => devices::read_some(cx, cell, fd, base, len),
                n => n,
            }
        } else {
            files::write_entry(cx, thread, cell, fd, base, len)
        };
        if n < 0 {
            if matches!(n, VOLUME | PIECE | OWN_PIECE) {
                thread.done += total as u32;
                return n;
            }
            return if total == 0 { n } else { total };
        }
        total += n;
        if (n as u64) < len {
            break;
        }
    }
    total
}

/// [`writev`] to a pipe or a stream socket: one write of all the buffers.
#[inline(never)]
fn write_stream<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    thread: &mut Thread,
    fd: u64,
    iov: u64,
    count: u64,
) -> i64 {
    match sockets::read_iov(cx, iov, count) {
        Ok(iov) => streams::go_on(cx, &mut thread.done, fd, &iov, 0, 0),
        Err(_) if thread.done != 0 => core::mem::take(&mut thread.done).into(),
        Err(e) => e,
    }
}

fn put<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    data: &[u8],
) -> i64 {
    match cx.write(addr, data) {
        Ok(()) => 0,
        Err(_) => -EFAULT,
    }
}

/// The parts the call the current thread makes again has done, if it gave
/// up the CPU between two (design D2 of `bound-long-calls`).
fn parts_done(cell: &mut Cell) -> Option<u64> {
    let done = core::mem::take(&mut cell.threads.current_mut().done);
    (done & Thread::CUT != 0).then_some(u64::from(done & !Thread::CUT))
}

/// Gives up the CPU in the middle of the current thread's call, which goes
/// on after `parts` when the thread runs again.
fn cut(cell: &mut Cell, arch: Arch, parts: u64) -> Outcome {
    let t = cell.threads.current_mut();
    t.done = Thread::CUT | parts as u32;
    t.regs.pc -= arch.syscall_len();
    Outcome::Yield
}

/// Ends the current thread's call with `result`. A signal that came between
/// two parts of it, if it `was_cut`, waited for this.
fn end_call(cell: &mut Cell, result: i64, was_cut: bool) -> Outcome {
    cell.regs_mut().gpr[0] = result as u64;
    match cell.signals {
        Some(_) if was_cut => Outcome::Signal,
        _ => Outcome::Resume,
    }
}

/// Makes the current call wait (design D3 of `add-sockets-and-poll`) for at
/// most `timeout` nanoseconds (`None`: no limit), keeping the deadline of a
/// call made again. Returns [`BLOCK`], or `None` once the deadline passed.
fn block<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    timeout: Option<u64>,
) -> Option<i64> {
    let now = cx.services.monotonic_ns();
    let deadline = cx
        .deadline
        .or_else(|| timeout.map(|t| now.saturating_add(t)));
    if deadline.is_some_and(|d| d <= now) {
        return None;
    }
    cx.deadline = deadline;
    Some(BLOCK)
}

#[cfg(test)]
mod chan_tests;
#[cfg(test)]
mod copies_tests;
#[cfg(test)]
mod cut_tests;
#[cfg(test)]
mod hostile;
#[cfg(test)]
mod names_tests;
#[cfg(test)]
mod net_tests;
#[cfg(test)]
mod process_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod volume_tests;
