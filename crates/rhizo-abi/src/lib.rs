//! The Linux system-call interface of Rhizo cells (spec `linux-abi`).
//!
//! [`Abi::handle`] decodes the call from a cell's saved registers with the
//! Linux convention of its architecture, runs it against the cell's address
//! space and the kernel [`Services`], and writes the result (or the negated
//! `errno`) back. Everything goes through traits, so it is tested on the host.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod devices;
mod exec;
mod execve;
mod files;
mod locks;
mod packets;
mod pages;
mod poll;
mod proc;
mod signals;
mod sockets;
mod streams;
mod threads;

pub use exec::{ExecError, exec};
pub use pages::{FilePages, PageCache, own_copy};
pub use signals::frame;

use core::fmt;
use rhizo_cell::memory::{self, Paged, Pager};
use rhizo_cell::quota::Quota;
use rhizo_cell::space::{self, Frames, TooManyRanges, WxRanges};
use rhizo_cell::threads::{Thread, Wait};
use rhizo_cell::{Cell, FpState, MMAP_BASE, STACK_LIMIT, STACK_TOP, USER_END, USER_START};
use rhizo_hal::{Console, PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, MapError, PageFlags, PageSize, PageTable};
use rhizo_mm::{FRAME_SIZE, LARGE_PAGE_SIZE, align_up};
use rhizo_net::Ports;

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

/// Instruction set of the cell, which fixes the call numbers and registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    /// Number in `x8`, arguments in `x0`–`x5`, result in `x0`.
    Aarch64,
    /// Number in `rax`, arguments in `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`,
    /// result in `rax`.
    X86_64,
}

/// The system calls Rhizo implements (design D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sys {
    Write,
    Writev,
    Exit,
    ExitGroup,
    Brk,
    Mmap,
    Munmap,
    Getpid,
    Gettid,
    SetTidAddress,
    Uname,
    ClockGettime,
    Time,
    Getrandom,
    RtSigaction,
    RtSigprocmask,
    RtSigreturn,
    Ioctl,
    ArchPrctl,
    SchedYield,
    Nanosleep,
    ClockNanosleep,
    Mprotect,
    SetRobustList,
    Rseq,
    Prlimit64,
    Getrlimit,
    Readlink,
    Readlinkat,
    Ids,
    Getppid,
    Umask,
    Chmod,
    Fchmod,
    Fchmodat,
    Sigaltstack,
    RtSigpending,
    Getitimer,
    Setitimer,
    Alarm,
    RtSigsuspend,
    RtSigtimedwait,
    Pause,
    Kill,
    Tkill,
    Tgkill,
    PidfdSendSignal,
    Madvise,
    Futex,
    Fstat,
    Newfstatat,
    Stat,
    Lstat,
    Openat,
    Open,
    Close,
    CloseRange,
    Read,
    Pread,
    Pwrite,
    Lseek,
    Getdents64,
    Mkdirat,
    Mkdir,
    Unlinkat,
    Unlink,
    Rmdir,
    Renameat,
    Renameat2,
    Rename,
    Getcwd,
    Chdir,
    Fchdir,
    Utimensat,
    Ftruncate,
    Fsync,
    Dup,
    Dup2,
    Dup3,
    Fcntl,
    Flock,
    Faccessat,
    Faccessat2,
    Access,
    Select,
    Pselect6,
    Readv,
    Pipe2,
    Pipe,
    Eventfd2,
    Eventfd,
    Poll,
    Ppoll,
    EpollCreate1,
    EpollCreate,
    EpollCtl,
    EpollWait,
    EpollPwait,
    Socket,
    Socketpair,
    Bind,
    Listen,
    Accept,
    Accept4,
    Connect,
    Getsockname,
    Getpeername,
    Sendto,
    Recvfrom,
    Setsockopt,
    Getsockopt,
    Shutdown,
    Sendmsg,
    Recvmsg,
    Clone,
    Clone3,
    Sysinfo,
    Statx,
    SchedGetaffinity,
    Fadvise64,
    Gettimeofday,
    ClockGetres,
    Capget,
    Prctl,
    SchedGetparam,
    SchedGetscheduler,
    IoUringSetup,
    Execve,
    Execveat,
}

impl Sys {
    /// Whether the call, one of those that [`Abi::handle`] asks about, may
    /// change the tables of the cell's files with arguments `a`: its files,
    /// its descriptors or their offsets.
    fn changes_files(self, a: [u64; 6]) -> bool {
        match self {
            Sys::Fcntl => a[1] != 3, // F_GETFL
            Sys::Ioctl => matches!(a[1], files::FIONBIO | files::FIOCLEX | files::FIONCLEX),
            _ => true,
        }
    }
}

impl Arch {
    // Inlined into the call path, where `nr` is decoded once per call.
    #[inline(always)]
    fn decode(self, nr: u64) -> Option<Sys> {
        use Sys::*;
        Some(match (self, nr) {
            (Arch::Aarch64, 29) | (Arch::X86_64, 16) => Ioctl,
            (Arch::Aarch64, 64) | (Arch::X86_64, 1) => Write,
            (Arch::Aarch64, 66) | (Arch::X86_64, 20) => Writev,
            (Arch::Aarch64, 93) | (Arch::X86_64, 60) => Exit,
            (Arch::Aarch64, 94) | (Arch::X86_64, 231) => ExitGroup,
            (Arch::Aarch64, 96) | (Arch::X86_64, 218) => SetTidAddress,
            (Arch::Aarch64, 113) | (Arch::X86_64, 228) => ClockGettime,
            (Arch::Aarch64, 134) | (Arch::X86_64, 13) => RtSigaction,
            (Arch::Aarch64, 135) | (Arch::X86_64, 14) => RtSigprocmask,
            (Arch::Aarch64, 139) | (Arch::X86_64, 15) => RtSigreturn,
            (Arch::Aarch64, 160) | (Arch::X86_64, 63) => Uname,
            (Arch::Aarch64, 172) | (Arch::X86_64, 39) => Getpid,
            (Arch::Aarch64, 178) | (Arch::X86_64, 186) => Gettid,
            (Arch::Aarch64, 214) | (Arch::X86_64, 12) => Brk,
            (Arch::Aarch64, 215) | (Arch::X86_64, 11) => Munmap,
            (Arch::Aarch64, 222) | (Arch::X86_64, 9) => Mmap,
            (Arch::Aarch64, 278) | (Arch::X86_64, 318) => Getrandom,
            (Arch::Aarch64, 124) | (Arch::X86_64, 24) => SchedYield,
            (Arch::Aarch64, 226) | (Arch::X86_64, 10) => Mprotect,
            (Arch::Aarch64, 99) | (Arch::X86_64, 273) => SetRobustList,
            (Arch::Aarch64, 293) | (Arch::X86_64, 334) => Rseq,
            (Arch::Aarch64, 261) | (Arch::X86_64, 302) => Prlimit64,
            (Arch::Aarch64, 163) | (Arch::X86_64, 97) => Getrlimit,
            (Arch::X86_64, 89) => Readlink,
            (Arch::Aarch64, 78) | (Arch::X86_64, 267) => Readlinkat,
            // getuid, geteuid, getgid, getegid
            (Arch::Aarch64, 174..=177) | (Arch::X86_64, 102 | 104 | 107 | 108) => Ids,
            (Arch::Aarch64, 173) | (Arch::X86_64, 110) => Getppid,
            (Arch::Aarch64, 166) | (Arch::X86_64, 95) => Umask,
            (Arch::X86_64, 90) => Chmod,
            (Arch::Aarch64, 52) | (Arch::X86_64, 91) => Fchmod,
            (Arch::Aarch64, 53) | (Arch::X86_64, 268) => Fchmodat,
            (Arch::Aarch64, 132) | (Arch::X86_64, 131) => Sigaltstack,
            (Arch::Aarch64, 136) | (Arch::X86_64, 127) => RtSigpending,
            (Arch::Aarch64, 102) | (Arch::X86_64, 36) => Getitimer,
            (Arch::Aarch64, 103) | (Arch::X86_64, 38) => Setitimer,
            (Arch::X86_64, 37) => Alarm,
            (Arch::Aarch64, 133) | (Arch::X86_64, 130) => RtSigsuspend,
            (Arch::Aarch64, 137) | (Arch::X86_64, 128) => RtSigtimedwait,
            (Arch::X86_64, 34) => Pause,
            (Arch::Aarch64, 129) | (Arch::X86_64, 62) => Kill,
            (Arch::Aarch64, 130) | (Arch::X86_64, 200) => Tkill,
            (Arch::Aarch64, 131) | (Arch::X86_64, 234) => Tgkill,
            (Arch::Aarch64, 424) | (Arch::X86_64, 424) => PidfdSendSignal,
            (Arch::Aarch64, 233) | (Arch::X86_64, 28) => Madvise,
            (Arch::Aarch64, 98) | (Arch::X86_64, 202) => Futex,
            (Arch::Aarch64, 80) | (Arch::X86_64, 5) => Fstat,
            (Arch::Aarch64, 79) | (Arch::X86_64, 262) => Newfstatat,
            (Arch::Aarch64, 101) | (Arch::X86_64, 35) => Nanosleep,
            (Arch::Aarch64, 115) | (Arch::X86_64, 230) => ClockNanosleep,
            (Arch::X86_64, 158) => ArchPrctl,
            (Arch::X86_64, 201) => Time,
            (Arch::X86_64, 4) => Stat,
            (Arch::X86_64, 6) => Lstat,
            (Arch::Aarch64, 56) | (Arch::X86_64, 257) => Openat,
            (Arch::X86_64, 2) => Open,
            (Arch::Aarch64, 57) | (Arch::X86_64, 3) => Close,
            (Arch::Aarch64, 63) | (Arch::X86_64, 0) => Read,
            (Arch::Aarch64, 67) | (Arch::X86_64, 17) => Pread,
            (Arch::Aarch64, 68) | (Arch::X86_64, 18) => Pwrite,
            (Arch::Aarch64, 62) | (Arch::X86_64, 8) => Lseek,
            (Arch::Aarch64, 61) | (Arch::X86_64, 217) => Getdents64,
            (Arch::Aarch64, 34) | (Arch::X86_64, 258) => Mkdirat,
            (Arch::X86_64, 83) => Mkdir,
            (Arch::Aarch64, 35) | (Arch::X86_64, 263) => Unlinkat,
            (Arch::X86_64, 87) => Unlink,
            (Arch::X86_64, 84) => Rmdir,
            (Arch::Aarch64, 38) | (Arch::X86_64, 264) => Renameat,
            (Arch::Aarch64, 276) | (Arch::X86_64, 316) => Renameat2,
            (Arch::X86_64, 82) => Rename,
            (Arch::Aarch64, 17) | (Arch::X86_64, 79) => Getcwd,
            (Arch::Aarch64, 49) | (Arch::X86_64, 80) => Chdir,
            (Arch::Aarch64, 50) | (Arch::X86_64, 81) => Fchdir,
            (Arch::Aarch64, 88) | (Arch::X86_64, 280) => Utimensat,
            (Arch::Aarch64, 46) | (Arch::X86_64, 77) => Ftruncate,
            // fsync, fdatasync
            (Arch::Aarch64, 82 | 83) | (Arch::X86_64, 74 | 75) => Fsync,
            (Arch::Aarch64, 23) | (Arch::X86_64, 32) => Dup,
            (Arch::X86_64, 33) => Dup2,
            (Arch::Aarch64, 24) | (Arch::X86_64, 292) => Dup3,
            (Arch::Aarch64, 436) | (Arch::X86_64, 436) => CloseRange,
            (Arch::Aarch64, 221) | (Arch::X86_64, 59) => Execve,
            (Arch::Aarch64, 281) | (Arch::X86_64, 322) => Execveat,
            (Arch::Aarch64, 25) | (Arch::X86_64, 72) => Fcntl,
            (Arch::Aarch64, 32) | (Arch::X86_64, 73) => Flock,
            (Arch::Aarch64, 48) | (Arch::X86_64, 269) => Faccessat,
            (Arch::Aarch64, 439) | (Arch::X86_64, 439) => Faccessat2,
            (Arch::X86_64, 21) => Access,
            (Arch::X86_64, 23) => Select,
            (Arch::Aarch64, 72) | (Arch::X86_64, 270) => Pselect6,
            (Arch::Aarch64, 65) | (Arch::X86_64, 19) => Readv,
            (Arch::Aarch64, 59) | (Arch::X86_64, 293) => Pipe2,
            (Arch::X86_64, 22) => Pipe,
            (Arch::Aarch64, 19) | (Arch::X86_64, 290) => Eventfd2,
            (Arch::X86_64, 284) => Eventfd,
            (Arch::X86_64, 7) => Poll,
            (Arch::Aarch64, 73) | (Arch::X86_64, 271) => Ppoll,
            (Arch::Aarch64, 20) | (Arch::X86_64, 291) => EpollCreate1,
            (Arch::X86_64, 213) => EpollCreate,
            (Arch::Aarch64, 21) | (Arch::X86_64, 233) => EpollCtl,
            (Arch::X86_64, 232) => EpollWait,
            (Arch::Aarch64, 22) | (Arch::X86_64, 281) => EpollPwait,
            (Arch::Aarch64, 198) | (Arch::X86_64, 41) => Socket,
            (Arch::Aarch64, 199) | (Arch::X86_64, 53) => Socketpair,
            (Arch::Aarch64, 200) | (Arch::X86_64, 49) => Bind,
            (Arch::Aarch64, 201) | (Arch::X86_64, 50) => Listen,
            (Arch::Aarch64, 202) | (Arch::X86_64, 43) => Accept,
            (Arch::Aarch64, 242) | (Arch::X86_64, 288) => Accept4,
            (Arch::Aarch64, 203) | (Arch::X86_64, 42) => Connect,
            (Arch::Aarch64, 204) | (Arch::X86_64, 51) => Getsockname,
            (Arch::Aarch64, 205) | (Arch::X86_64, 52) => Getpeername,
            (Arch::Aarch64, 206) | (Arch::X86_64, 44) => Sendto,
            (Arch::Aarch64, 207) | (Arch::X86_64, 45) => Recvfrom,
            (Arch::Aarch64, 208) | (Arch::X86_64, 54) => Setsockopt,
            (Arch::Aarch64, 209) | (Arch::X86_64, 55) => Getsockopt,
            (Arch::Aarch64, 210) | (Arch::X86_64, 48) => Shutdown,
            (Arch::Aarch64, 211) | (Arch::X86_64, 46) => Sendmsg,
            (Arch::Aarch64, 212) | (Arch::X86_64, 47) => Recvmsg,
            (Arch::Aarch64, 220) | (Arch::X86_64, 56) => Clone,
            (Arch::Aarch64, 435) | (Arch::X86_64, 435) => Clone3,
            (Arch::Aarch64, 179) | (Arch::X86_64, 99) => Sysinfo,
            (Arch::Aarch64, 291) | (Arch::X86_64, 332) => Statx,
            (Arch::Aarch64, 123) | (Arch::X86_64, 204) => SchedGetaffinity,
            (Arch::Aarch64, 223) | (Arch::X86_64, 221) => Fadvise64,
            (Arch::Aarch64, 169) | (Arch::X86_64, 96) => Gettimeofday,
            (Arch::Aarch64, 114) | (Arch::X86_64, 229) => ClockGetres,
            (Arch::Aarch64, 90) | (Arch::X86_64, 125) => Capget,
            (Arch::Aarch64, 167) | (Arch::X86_64, 157) => Prctl,
            (Arch::Aarch64, 121) | (Arch::X86_64, 143) => SchedGetparam,
            (Arch::Aarch64, 120) | (Arch::X86_64, 145) => SchedGetscheduler,
            (Arch::Aarch64, 425) | (Arch::X86_64, 425) => IoUringSetup,
            _ => return None,
        })
    }

    /// (number, arguments) from the saved registers.
    fn call(self, cell: &Cell) -> (u64, [u64; 6]) {
        self.call_in(cell.regs())
    }

    /// (number, arguments) from the registers `regs`.
    fn call_in(self, regs: &rhizo_cell::Registers) -> (u64, [u64; 6]) {
        let r = &regs.gpr;
        match self {
            Arch::Aarch64 => (r[8], [r[0], r[1], r[2], r[3], r[4], r[5]]),
            // gpr order: rax rbx rcx rdx rsi rdi rbp r8 r9 r10 ...
            Arch::X86_64 => (r[0], [r[5], r[4], r[3], r[9], r[7], r[8]]),
        }
    }

    /// The number of the system call saved in `cell`'s registers.
    pub fn call_number(self, cell: &Cell) -> u64 {
        self.call(cell).0
    }

    /// Whether call `nr` is a socket call: its time is network time in the
    /// kernel's cost accounting (spec `profiling`).
    pub fn is_socket_call(self, nr: u64) -> bool {
        use Sys::*;
        matches!(
            self.decode(nr),
            Some(
                Socket
                    | Socketpair
                    | Bind
                    | Listen
                    | Accept
                    | Accept4
                    | Connect
                    | Getsockname
                    | Getpeername
                    | Sendto
                    | Recvfrom
                    | Setsockopt
                    | Getsockopt
                    | Shutdown
                    | Sendmsg
                    | Recvmsg
            )
        )
    }

    /// The name of call `nr` (`Read`, `Mmap`…), for reports; `None` for a
    /// call Rhizo does not implement.
    pub fn call_name(self, nr: u64) -> Option<impl core::fmt::Debug> {
        self.decode(nr)
    }

    const fn machine(self) -> &'static [u8] {
        match self {
            Arch::Aarch64 => b"aarch64",
            Arch::X86_64 => b"x86_64",
        }
    }

    /// Length of the system-call instruction (`SVC #0`, `SYSCALL`): a
    /// blocked call runs again from it (design D3 of
    /// `add-sockets-and-poll`).
    const fn syscall_len(self) -> u64 {
        match self {
            Arch::Aarch64 => 4,
            Arch::X86_64 => 2,
        }
    }
}

impl Sys {
    /// Whether this call, which can wait and is made again then, takes
    /// a descriptor that is `gone` among its arguments `a`. `poll` and `select` are not
    /// here: they move no bytes and take no event, and their answer is true
    /// of the file the number names when they give it.
    fn uses(self, a: [u64; 6], gone: impl Fn(u32) -> bool) -> bool {
        use Sys::*;
        let named = |i: usize| gone(a[i] as u32);
        match self {
            Read | Readv | Pread | Write | Writev | Pwrite | Accept | Accept4 | Connect
            | Sendto | Sendmsg | Recvfrom | Recvmsg | EpollWait | EpollPwait | Getdents64
            | Fstat | Lseek | Ftruncate | Fsync | Fcntl | Flock | Fchmod | Fadvise64 | Openat
            | Mkdirat | Unlinkat | Newfstatat | Statx | Faccessat | Faccessat2 | Fchmodat => {
                named(0)
            }
            Renameat | Renameat2 => named(0) || named(2),
            Mmap => named(4) && a[3] & MAP_ANONYMOUS == 0,
            _ => false,
        }
    }
}

/// What the kernel provides to system calls besides memory. Its `Console`
/// is the cell's standard output and error.
pub trait Services: Console {
    /// Prints a kernel message about the cell (not part of its output).
    fn log(&mut self, message: fmt::Arguments<'_>);
    /// Nanoseconds since boot.
    fn monotonic_ns(&mut self) -> u64;
    /// Nanoseconds since the Unix epoch.
    fn realtime_ns(&mut self) -> u64;
    /// Fills `out` with random bytes.
    fn random(&mut self, out: &mut [u8]);
    /// Asked by a long call of cell `cell` between two pieces: whether it is
    /// to give up the CPU, as the host waits for the cell or its time slice
    /// is over (design D1 of `bound-long-calls`).
    fn wanted(&mut self, _cell: u32) -> bool {
        false
    }
    /// Whether the cell may take `bytes` more memory (pages, or kernel-held
    /// data such as file blocks, names and thread records) without eating
    /// into the memory the kernel keeps for itself; a cell without a memory
    /// limit would then hold `holds` frames, and may have to leave more free
    /// (design D2 of `finite-default-limits`). 0 for one with a limit.
    fn can_store(&mut self, bytes: u64, holds: u64) -> bool;
    /// Sets memory aside for a copy the cell is about to make, until
    /// [`release`](Self::release): `bytes`, if the cell may take them
    /// ([`can_store`](Self::can_store)), asked and held at once, so that no
    /// other CPU is told yes for the same memory, and `counted` more, which
    /// its memory limit has set aside for it and the caller counts next.
    /// `holds` as in [`can_store`](Self::can_store).
    fn set_aside(&mut self, bytes: u64, counted: u64, holds: u64) -> bool;
    /// The copy is made, or not: what is still [set
    /// aside](Self::set_aside) for it, if anything, goes back.
    fn release(&mut self);
    /// The cell takes memory its limit has set aside for it: if the kernel
    /// is short, what it holds beyond the limits (connections still
    /// closing) gives way.
    fn make_room(&mut self) {}
    /// The memory cells share in bytes, for `sysinfo` (fixed at boot).
    fn memory(&mut self) -> u64 {
        0
    }
    /// Brings `fp`, the calling thread's FP/SIMD state, up to date when the
    /// CPU's registers hold a newer copy (the kernel switches them lazily).
    fn save_fp(&mut self, fp: &mut FpState) {
        let _ = fp;
    }
    /// The calling thread's FP/SIMD state in memory replaced the CPU's copy
    /// (`rt_sigreturn`): the CPU's registers no longer hold it.
    fn fp_replaced(&mut self) {}
    /// The frame of the AArch64 return page (design D5 of `add-signals`),
    /// with a reference for the mapping that takes it; `None` if there is
    /// none.
    fn return_page(&mut self) -> Option<u64> {
        None
    }
    /// The calling thread waits for the disk of a volume: what the volumes
    /// mounted in `fs` ask for is to be sent.
    fn disk_wanted(&mut self, _fs: &rhizo_fs::Fs) {}
    /// Cell `cell`'s call was refused `proto` to `ip`:`port` by its egress
    /// policy or the host's deny floor (`EACCES`): the kernel audits it
    /// (design D7 and D18 of `add-cell-hierarchy`).
    fn egress_denied(&mut self, cell: u32, proto: rhizo_net::Proto, ip: [u8; 4], port: u16) {
        let _ = (cell, proto, ip, port);
    }
    /// The calling cell received a message or a handle from another cell
    /// over a channel: it may now hold a secret, and the kernel sets its
    /// sticky bit (`Cell::exposed`, design D22 of `add-cell-hierarchy`).
    fn received(&mut self) {}
}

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

/// The kernel's sockets as a system call reaches them: the kernel locks
/// them the first time a call uses them, so calls that use no socket never
/// wait for the calls of other cells that do (design D1 of
/// `split-sockets-lock`).
pub trait Sockets {
    /// The sockets, locked until the end of the call.
    fn net(&mut self) -> &mut rhizo_net::Net;
    /// The cell tree and the grant table with the sockets, for a call that
    /// moves handles over a channel endpoint (`SCM_RIGHTS`, design D9 of
    /// `add-cell-hierarchy`); locked until the end of the call. A call
    /// asks for them before it reaches the sockets any other way, so the
    /// kernel can take its locks in order. `None` where the kernel keeps
    /// no grants: no handle moves.
    ///
    /// Grants whose last socket closed during the call
    /// (`rhizo_net::Net::take_dropped`) are the kernel's to drop from its
    /// table after the call ([`drop_handed_back`]); those of `/run/rhizo`
    /// entries the cell unlinked are dropped by the call itself.
    fn handles(&mut self) -> Option<Handles<'_>> {
        None
    }
    /// Cell `cell` wrote `bytes` to the console: the kernel sends them to
    /// its observers, if it has any (task 2.5 of `add-cell-hierarchy`).
    fn output(&mut self, cell: u32, bytes: &[u8]) {
        let _ = (cell, bytes);
    }
    /// The call made an endpoint the kernel holds for a cell's observer
    /// (`rhizo_net::Net::hold`): [`output`](Self::output) has somewhere to
    /// go from now on.
    fn observing(&mut self) {}
    /// A signal for another cell (change `add-signals`, design D8), filed
    /// for the kernel to post: whether it was (`false` past the bounds of
    /// `rhizo_cell::signals::Notices`, or where the kernel keeps none).
    fn notify(&mut self, notice: rhizo_cell::signals::Notice) -> bool {
        let _ = notice;
        false
    }
}

/// Drops from the grant table the grants whose last socket closed
/// (`rhizo_net::Net::take_dropped`): what was derived from each stays,
/// derived from its source (design D9 of `add-cell-hierarchy`). The
/// kernel calls it after a call that reached the sockets, and before any
/// revocation, so a grant number waiting here never names a grant made
/// since.
pub fn drop_handed_back(grants: &mut rhizo_cap::Grants, net: &mut rhizo_net::Net) {
    for g in net.take_dropped() {
        if let Some(holder) = grants.get(g).map(rhizo_cap::Grant::holder) {
            let _ = grants.unlink(holder, g);
        }
    }
}

/// What [`Sockets::handles`] gives: the cell tree, to check new flows
/// against (design D8 of `add-cell-hierarchy`), the grant table and the
/// sockets.
#[derive(Debug)]
pub struct Handles<'a> {
    pub tree: &'a rhizo_cap::Tree,
    pub grants: &'a mut rhizo_cap::Grants,
    pub net: &'a mut rhizo_net::Net,
}

impl Sockets for rhizo_net::Net {
    fn net(&mut self) -> &mut rhizo_net::Net {
        self
    }
}

/// The kernel's side of a [`Context`] as types, so that calls to it are
/// direct: an indirect branch is one a cell may train where the CPU offers
/// no protection (design D8 of `contain-speculation`).
pub trait Kernel<F: EntryFormat, M: PhysicalMemory, A> {
    type Services: Services;
    type Sockets: Sockets;
    type Pager: Pager<F, M>;
    type Pages: FilePages<M, A>;
}

impl<F: EntryFormat, M: PhysicalMemory, A, S, N, P, G> Kernel<F, M, A> for (S, N, P, G)
where
    S: Services,
    N: Sockets,
    P: Pager<F, M>,
    G: FilePages<M, A>,
{
    type Services = S;
    type Sockets = N;
    type Pager = P;
    type Pages = G;
}

/// Everything a call needs to reach the cell's memory and the kernel.
pub struct Context<'a, F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>> {
    pub pt: PageTable<F>,
    pub mem: &'a mut M,
    pub tlb: &'a mut T,
    pub frames: &'a mut A,
    pub services: &'a mut S::Services,
    /// The cell's files and descriptors.
    pub fs: &'a mut rhizo_fs::Fs,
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
}

/// Kernel memory the cell's actions take besides its pages is counted
/// against its memory quota (design D4 of `add-cell-hierarchy`): what its
/// files hold, and its thread records.
impl<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>
    Context<'_, F, M, T, A, S>
{
    /// Counts `bytes` more against the cell's memory, then asks the kernel
    /// whether it has them: `false`, counting nothing, if either refuses.
    /// Counted first, a cell with a memory limit takes them out of what is
    /// set aside for it.
    fn store(&mut self, bytes: u64) -> bool {
        if !self.frames.charge(bytes) && !(self.lent_back(bytes) && self.frames.charge(bytes)) {
            return false;
        }
        if self.has_counted(bytes) {
            return true;
        }
        self.frames.credit(bytes);
        false
    }

    /// Whether the kernel has `bytes` for what the cell's memory counts
    /// already: a cell with a memory limit has them, set aside within its
    /// limit (design D4 of `add-cell-hierarchy`), whatever other domains
    /// took; only a cell without one asks the kernel. Asking for a reserved
    /// cell too let cells of other domains, by exhausting the memory no
    /// reservation holds, make its file names, file data, sockets and
    /// threads fail (finding S30 in `docs/security.md`).
    fn has_counted(&mut self, bytes: u64) -> bool {
        match self.frames.metered() {
            Some((_, limit)) if limit < Quota::NONE.frames() => {
                self.services.make_room();
                true
            }
            open => self
                .services
                .can_store(bytes, open.map_or(0, |(used, _)| used)),
        }
    }

    /// [`store`](Self::store) of `bytes` for a queue, taken only as it
    /// fills: they stay set aside for a cell with a memory limit.
    fn store_queue(&mut self, bytes: u64) -> bool {
        if !self.frames.recount(bytes as i64, bytes as i64) {
            return false;
        }
        let stored = self.has_counted(bytes);
        if !stored {
            self.credit_queue(bytes);
        }
        stored
    }

    /// [`settle`](Self::settle) for a queue made, or not, after
    /// [`store_queue`](Self::store_queue) counted `most`.
    fn settle_queue(&mut self, most: u64, was: Held) {
        self.recount(most, most, was, self.held());
    }

    /// Counts what the cell's files `is` instead of what they `was`, and of
    /// `most` bytes, `queues` of them for queues, that were counted before.
    #[cold]
    #[inline(never)]
    fn recount(&mut self, most: u64, queues: u64, was: Held, is: Held) {
        let heap = is.all as i64 - was.all as i64 - most as i64;
        let queues = is.queues as i64 - was.queues as i64 - queues as i64;
        if !self.frames.recount(heap, queues) {
            // More than asked, and past the limit.
            self.frames.recount(-(most as i64), queues);
        }
    }

    /// Gives back what [`store_queue`](Self::store_queue) counted.
    fn credit_queue(&mut self, bytes: u64) {
        self.frames.recount(-(bytes as i64), -(bytes as i64));
    }

    /// Holds `bytes` a queue is about to take, until `release`: set aside
    /// already if the queue is `counted` and the cell has a memory limit,
    /// else asked of the kernel, and `false` if it has them not.
    #[cold]
    #[inline(never)]
    fn hold_queue(&mut self, bytes: u64, counted: bool) -> bool {
        let holds = match self.reserved() {
            true => 0, // has no part in what the others leave free
            false => self.holds(),
        };
        if self.reserved() && counted {
            self.services.make_room();
            return self.services.set_aside(0, bytes, 0);
        }
        self.services.set_aside(bytes, 0, holds)
    }

    /// Frames counted for the cell.
    fn holds(&self) -> u64 {
        self.frames.metered().map_or(0, |(used, _)| used)
    }

    /// Whether the cell has a memory limit, so is in a reserved domain.
    fn reserved(&self) -> bool {
        self.frames
            .metered()
            .is_some_and(|(_, limit)| limit < Quota::NONE.frames())
    }

    /// Whether the kernel has `bytes` more memory for the cell's pages:
    /// what its memory limit leaves is set aside for it (design D4 of
    /// `add-cell-hierarchy`), so only the rest is asked of the kernel.
    fn can_map(&mut self, bytes: u64) -> bool {
        self.lent_back(bytes);
        let (room, holds) = match self.limit_left() {
            Some(room) => (room, 0),
            None => (0, self.holds() + bytes.div_ceil(FRAME_SIZE)),
        };
        bytes <= room || self.services.can_store(bytes - room, holds)
    }

    /// Bytes the cell's memory limit leaves it, set aside for it; `None`
    /// without one.
    fn limit_left(&self) -> Option<u64> {
        match self.frames.metered() {
            Some((used, limit)) if limit < Quota::NONE.frames() => {
                Some(limit.saturating_sub(used).saturating_mul(FRAME_SIZE))
            }
            _ => None,
        }
    }

    /// Credits what the cell counts for others that hold what it copied, if
    /// they no longer do; looks only if its limit leaves less than `bytes`,
    /// or there is much of it. Returns whether it looked.
    #[inline]
    fn lent_back(&mut self, bytes: u64) -> bool {
        let short = self.limit_left().is_none_or(|left| left < bytes);
        let looks = self.fs.may_have_back(short);
        if looks {
            let back = self.fs.lent_back();
            self.frames.credit(back);
        }
        looks
    }

    /// Holds the memory of the copies `c` until `release`, and counts what a
    /// cell counts of them against its memory. What a cell with a memory
    /// limit counts is set aside for it already, a pipe's longer buffer with
    /// the pipe, and so is the room its limit leaves: only the rest is asked
    /// of the kernel (design D2 of `bound-file-copies`). Returns the bytes counted that others hold, or
    /// `None` without the memory.
    fn take_copy(&mut self, c: rhizo_fs::Copies) -> Option<u64> {
        let bytes = c.bytes;
        self.lent_back(c.names + c.lent + c.list);
        if self.limit_left().is_some() && !self.fs.may_lend(&c) {
            return None;
        }
        let (counted, own, holds) = match self.limit_left() {
            Some(left) => {
                let (counted, list) = c.paid(left);
                (counted, (counted + c.queue + list).min(bytes), 0)
            }
            None => (c.names, 0, self.copied_with(bytes)),
        };
        if own > 0 {
            self.services.make_room();
        }
        if bytes > 0 && !self.services.set_aside(bytes - own, own, holds) {
            return None;
        }
        let charged = self.frames.charge(counted);
        if !charged {
            self.services.release();
        } else if !self.reserved() {
            self.frames.copied(bytes / FRAME_SIZE);
        }
        charged.then_some(counted - c.names)
    }

    /// [`files_hold`] of the cell's files, how much of it is for queues, and
    /// without a memory limit what they gave back that others hold: it freed
    /// nothing, so it is not credited (design D3 of
    /// `finite-default-limits`). The volumes the cell owns count too, and no
    /// call takes one from it: only the host does, between calls.
    fn held(&self) -> Held {
        // Most cells have none: looked at before the limit.
        let kept = match self.fs.kept() {
            0 => 0,
            _ if self.reserved() => 0,
            kept => kept,
        };
        Held {
            all: files_hold(self.fs) + kept,
            queues: queues_hold(self.fs),
        }
    }

    /// What a cell without a memory limit is asked by for `bytes` it copies
    /// of what its files share: what it copied and those (a source that
    /// holds much goes on), half as much again. So it is refused at twice
    /// what is left free and not at three times, as a page: a refusal here
    /// is an error the cell sees, and it still can write its pages, where a
    /// refusal ends it (design D3 of `finite-default-limits`).
    fn copied_with(&mut self, bytes: u64) -> u64 {
        let copied = self.frames.copied(0) + bytes.div_ceil(FRAME_SIZE);
        copied + copied / 2
    }

    /// Before a cell without a memory limit copies a file block that others
    /// hold: whether it may, by all it copied, and counts it (design D3 of
    /// `finite-default-limits`).
    #[cold]
    #[inline(never)]
    fn copy_block(&mut self) -> bool {
        let copied = self.copied_with(files::FILE_BLOCK);
        let given = self.services.can_store(files::FILE_BLOCK, copied);
        if given {
            self.frames.copied(files::FILE_BLOCK / FRAME_SIZE);
        }
        given
    }

    /// Makes the tables of the cell's files its own, which a copy of the cell
    /// may share, and counts them against its memory, if there is enough
    /// (change `bound-file-copies`).
    #[cold]
    #[inline(never)]
    fn own_tables(&mut self) -> bool {
        let Some(lent) = self.take_copy(self.fs.own_copies()) else {
            return false;
        };
        self.fs.own_lent(lent);
        self.services.release();
        true
    }

    /// The error of call `sys`, with arguments `a`, on a cell that shares its
    /// tables, if it may change them and there is no memory to copy them.
    #[cold]
    #[inline(never)]
    fn without_tables(&mut self, sys: Sys, a: [u64; 6]) -> Option<i64> {
        if !sys.changes_files(a) || self.own_tables() {
            return None;
        }
        // As a write without memory for a block.
        let file = self.fs.kind(a[0] as u32) == Ok(rhizo_fs::Kind::File);
        Some(match sys {
            Sys::Ftruncate if file => -files::ENOSPC,
            _ => -ENOMEM,
        })
    }

    /// Runs `op` on the cell's files. If it would copy what other cells
    /// share, the memory is asked for and held, and `op` runs once more,
    /// or twice: a volume's tables come first, then what is in them. Without
    /// it, `NoMemory`, and nothing changed.
    #[inline(always)]
    fn copying<R>(
        &mut self,
        mut op: impl FnMut(&mut Self) -> rhizo_fs::Result<R>,
    ) -> rhizo_fs::Result<R> {
        let mut given = false;
        // One call of `op` in the code, so that it is inlined, and its
        // success looked at first: most calls copy nothing.
        loop {
            match op(self) {
                Ok(done) if !given => return Ok(done),
                Err(rhizo_fs::Error::NoMemory) if self.next_copies(&mut given) => {}
                done => {
                    if given {
                        self.end_copies();
                    }
                    return done;
                }
            }
        }
    }

    /// Ends what is `given`, which was not enough, and gives what the last
    /// operation would copy. Returns whether it is given.
    #[cold]
    #[inline(never)]
    fn next_copies(&mut self, given: &mut bool) -> bool {
        if *given {
            self.end_copies();
        }
        *given = self.give_copies();
        *given
    }

    /// What [`give_copies`](Self::give_copies) held and gave is over.
    #[cold]
    #[inline(never)]
    fn end_copies(&mut self) {
        self.fs.end_grant();
        let back = self.fs.end_lend();
        self.frames.credit(back);
        self.services.release();
    }

    /// Holds and counts what the last operation would copy, for its next
    /// run.
    #[cold]
    #[inline(never)]
    fn give_copies(&mut self) -> bool {
        let Some(lent) = self.take_copy(self.fs.copies()) else {
            return false;
        };
        self.fs.grant();
        self.fs.lend(lent);
        true
    }

    /// After a change to the cell's files for which [`store`](Self::store)
    /// counted `most` (0 for none) when they held `before`: only what they
    /// hold more, or less, stays counted.
    fn settle(&mut self, most: u64, was: Held) {
        let is = self.held();
        let (before, after) = (was.all, is.all);
        if after == before && most == 0 {
            return; // most calls: nothing to count
        }
        if is.queues != was.queues {
            return self.recount(most, 0, was, is);
        }
        if after < before {
            self.frames.credit(most + (before - after));
        } else if after - before <= most {
            self.frames.credit(most - (after - before));
        } else {
            self.frames.credit(most);
            let _ = self.frames.charge(after - before); // more than asked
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

/// Kernel memory a pipe counts against the cell's memory, from `pipe2` to
/// the close of its last end (design D2 of `meter-unmetered-memory`): the
/// most it buffers.
pub const PIPE_BYTES: u64 = rhizo_fs::PIPE_CAP as u64;

/// Kernel memory the files `fs` hold for their cell: file blocks and names,
/// each socket it holds at its full size (`rhizo_net::SOCKET_BYTES`) and
/// each pipe at its capacity ([`PIPE_BYTES`]).
pub fn files_hold(fs: &rhizo_fs::Fs) -> u64 {
    fs.charged() + queues_hold(fs)
}

/// The part of [`files_hold`] that is for queues, which take it only as they
/// fill.
#[inline(always)]
pub fn queues_hold(fs: &rhizo_fs::Fs) -> u64 {
    u64::from(fs.socket_count()) * rhizo_net::SOCKET_BYTES + u64::from(fs.pipe_count()) * PIPE_BYTES
}

/// What a cell's files hold ([`files_hold`]).
#[derive(Clone, Copy)]
struct Held {
    all: u64,
    queues: u64,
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
/// Bytes copied per step when moving data between a cell and the kernel.
const CHUNK: usize = 256;
const MAP_PRIVATE: u64 = 0x02;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;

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
        signals::deliver(cell, cx, self.arch)
    }

    /// Whether [`notice`](Self::notice) of `n` would wake a thread of
    /// `cell`, which may write its memory: decided from its records alone,
    /// for a cell whose tables are not there (a parked one).
    pub fn notice_wakes(&self, cell: &Cell, n: &rhizo_cell::signals::Notice) -> bool {
        signals::notice_wakes(cell, n)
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
        signals::fault(cell, cx, self.arch, sig, info, esr)
    }

    /// Runs the system call saved in `cell`'s registers and stores its result
    /// there.
    // Called from one place, on every system call: too large to be inlined
    // there unasked, which costs a call 17 instructions.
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
            Some((cx.fs.changes(), wait == Wait::Cut))
        } else {
            None
        };
        #[cfg(debug_assertions)]
        let tables = cx.fs.tables();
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
            Some(Sys::EpollWait) => poll::epoll_wait(cx, self.arch, a[0], a[1], a[2], a[3]),
            Some(Sys::EpollPwait) => {
                let arch = self.arch;
                match signals::masked(cell, cx, a[4], a[5], |cx| {
                    poll::epoll_wait(cx, arch, a[0], a[1], a[2], a[3])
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
                let id = cell.id;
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
                let id = cell.id;
                match self.with_ports(cell, cx, |cx, done| {
                    sockets::sendmsg(cx, id, a[0], a[1], a[2], done)
                }) {
                    EPIPE_RESULT => return signals::broken_pipe(cell, cx, a[0], a[2]),
                    r => r,
                }
            }
            Some(Sys::Recvmsg) => sockets::recvmsg(cx, cell.id, a[0], a[1], a[2]),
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
            Some(Sys::Sysinfo) => sysinfo(cell, cx, a[0]),
            Some(Sys::Statx) => files::statx(cx, a),
            // One CPU: what a cell's threads may count on running at once.
            Some(Sys::SchedGetaffinity) if a[1] < 8 => -EINVAL,
            Some(Sys::SchedGetaffinity) => match put(cx, a[2], &1u64.to_le_bytes()) {
                0 => 8,
                e => e,
            },
            // Advice changes nothing for files in memory.
            Some(Sys::Fadvise64) => match cx.fs.kind(a[0] as u32) {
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
            // No symbolic links exist.
            Some(Sys::Readlink | Sys::Readlinkat) => -ENOENT,
            // Cells run as root of their own world: uid, gid 0; no parent.
            Some(Sys::Ids | Sys::Getppid) => 0,
            // Files keep fixed modes (0644, directories 0755): the mask
            // they show, which a cell reads and cannot change.
            Some(Sys::Umask) => 0o022,
            // The same modes: a change of mode of a file that exists
            // succeeds and changes nothing.
            Some(Sys::Chmod) => files::fchmodat(cx, AT_FDCWD, a[0]),
            Some(Sys::Fchmodat) => files::fchmodat(cx, a[0], a[1]),
            Some(Sys::Fchmod) => match cx.fs.kind(a[0] as u32) {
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
            Some(Sys::Stat | Sys::Lstat) => {
                files::newfstatat(cx, self.arch, AT_FDCWD, a[0], a[1], 0)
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
            Some(Sys::Fchdir) => (cx.fs.fchdir(a[0] as u32)).map_or_else(files::err, |()| 0),
            Some(Sys::Utimensat) => files::utimensat(cx, a),
            Some(Sys::Ftruncate) => files::ftruncate(cx, a[0], a[1]),
            Some(Sys::Fsync) => files::fsync(cx, cell.threads.current_mut(), a[0]),
            Some(Sys::Dup) => files::dup(cx, a[0], 0, false, false),
            Some(Sys::CloseRange) => {
                let (first, last) = (a[0] as u32, a[1] as u32);
                let alone = cell.threads.len() == 1;
                match files::close_range_flags(first, last, a[2] as u32, alone) {
                    None => -EINVAL,
                    Some(true) => {
                        cx.fs.mark_cloexec(first, last);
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
            Some(Sys::Dup2) => match cx.fs.kind(a[0] as u32) {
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
            Some(Sys::Faccessat) => files::faccessat(cx, a[0], a[1], a[2]),
            Some(Sys::Faccessat2) => files::faccessat(cx, a[0], a[1], a[2]),
            Some(Sys::Access) => files::faccessat(cx, AT_FDCWD, a[0], a[1]),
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
            !cx.fs.is_shared() || cx.fs.tables() == tables,
            "call {nr} copied shared tables without asking"
        );
        // Sockets whose last descriptor the call closed.
        if cx.fs.has_released() {
            for h in cx.fs.take_released() {
                cx.net.net().release(h);
            }
        }
        // Another thread of the cell may wait for what changed in its pipes,
        // event counters or `epoll` instances (design D3 of
        // `add-socket-wait-queues`).
        let mut was_cut = false;
        if let Some((seen, cut)) = fs_seen {
            wake_on_fs_change(cell, cx.fs.changes() != seen);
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
                cx.services.disk_wanted(cx.fs);
                return outcome;
            }
            cell.regs_mut().pc -= self.arch.syscall_len();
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
    /// or [`COMMIT`]), or can run and stopped between two pieces ([`PIECE`]
    /// or [`OWN_PIECE`]).
    #[cold]
    #[inline(never)]
    fn wait_for_disk(&self, cell: &mut Cell, result: i64) -> Outcome {
        if matches!(result, PIECE | OWN_PIECE) {
            cell.threads.cut(result == OWN_PIECE);
            cell.regs_mut().pc -= self.arch.syscall_len();
            return Outcome::Yield;
        }
        debug_assert!(matches!(result, VOLUME | COMMIT), "no such wait: {result}");
        let thread = cell.threads.current_mut();
        if result == VOLUME {
            thread.wait = Wait::Volume;
        }
        if result == VOLUME || thread.done != 0 {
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
        let gone = |fd| (first..=last).contains(&fd) && cx.fs.kind(fd).is_ok();
        let me = cell.threads.current().tid;
        for t in cell.threads.iter_mut().filter(|t| t.tid != me) {
            let (nr, a) = self.arch.call_in(&t.regs);
            let Some(sys) = self.arch.decode(nr).filter(|sys| sys.uses(a, gone)) else {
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
    pub fn disk_answered(&self, cell: &mut Cell, fs: &rhizo_fs::Fs) -> bool {
        let mut woken = false;
        for t in cell.threads.iter_mut() {
            match t.wait {
                Wait::Volume => t.wait = Wait::Answered,
                Wait::Commit {
                    result,
                    mount,
                    number,
                } => match fs.is_durable(mount, number) {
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
        woken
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
            ..Ports::new(cell.id)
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
    let mut skip = u64::from(core::mem::take(&mut thread.done));
    let mut total = skip as i64;
    let before = skip;
    let mut look = skip + files::SMALL_LOOK;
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

fn user_rw() -> PageFlags {
    PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE
}

fn brk<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
        let room = before.is_some() || cx.can_map(new_end - old_end);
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
fn is_wx(prot: u64) -> bool {
    prot & (PROT_WRITE | PROT_EXEC) == PROT_WRITE | PROT_EXEC
}

/// The page permissions of `prot` (`PROT_READ` is implied): writable and
/// executable make a write-or-execute page, writing (change `node-jit`).
fn page_flags(prot: u64) -> PageFlags {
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
fn wx_after(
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
fn keep_split<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn set_wx<F: EntryFormat, M: PhysicalMemory>(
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
fn mmap<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
        if prot != 0 && !wx && anonymous && !cx.can_map(len) {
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
fn next_free(cell: &Cell, len: u64, anonymous: bool) -> u64 {
    let large = len >= LARGE_PAGE_SIZE && anonymous;
    align_up(
        cell.mmap_next,
        if large { LARGE_PAGE_SIZE } else { FRAME_SIZE },
    )
}

/// How a turn of a memory call ends (design D3 of `bound-long-calls`).
enum Turn {
    /// The call is over, with this result.
    Done(i64),
    /// It gave up the CPU, and goes on from this progress: the 2 MiB parts
    /// done, by [`parts_from`], and [`SECOND`] or [`BACK`].
    Cut(u64),
}

/// In the progress of a memory call that goes over its range twice: the
/// parts are of the second time (`mprotect` changes after it checked).
const SECOND: u64 = 1 << 30;
/// Memory ran out, and the call takes its range away again: the parts are
/// those already gone.
const BACK: u64 = 1 << 29;

/// Where a call on the range from `addr` on goes on after `progress`.
fn part_start(addr: u64, progress: u64) -> u64 {
    match progress & !(SECOND | BACK) {
        0 => addr,
        parts => (addr / LARGE_PAGE_SIZE + parts) * LARGE_PAGE_SIZE,
    }
}

/// The parts of a range from `addr` on that are done at `at`, a 2 MiB
/// boundary.
fn parts_from(addr: u64, at: u64) -> u64 {
    at / LARGE_PAGE_SIZE - addr / LARGE_PAGE_SIZE
}

/// Where the part of `at..end` that starts at `at` ends.
fn part_end(at: u64, end: u64) -> u64 {
    end.min((at | (LARGE_PAGE_SIZE - 1)) + 1)
}

/// Makes the memory call `call` with arguments `a`, or goes on with it. While
/// it is cut, the other threads of the cell wait for its end (design D4 of
/// `bound-long-calls`). Only then has it progress: what a thread cut in a
/// `getrandom` has, whose code another changed, is none of this call's. A
/// `getrandom` never meets that of a memory call, which the kernel itself
/// goes on with ([`Abi::go_on`]).
fn memory_call<'c, F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn take_part<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn map_part<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn map_parts<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn cut_ends<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    len: u64,
) -> Result<(), space::UnmapError> {
    if cx.pager.has_pending() {
        let end = addr + len;
        for at in [addr, end] {
            let inside = if at == addr { at } else { at - 1 };
            if !at.is_multiple_of(LARGE_PAGE_SIZE)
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
fn unmap_parts<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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

fn munmap<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn take_away<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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

/// `madvise`: advice is taken and ignored, except `MADV_WIPEONFORK` and
/// `MADV_KEEPONFORK` (design D22 of `add-cell-hierarchy`), which add the
/// cell's memory in `addr..addr + len` to its wipe ranges, which read as
/// zero in every copy of the cell, or take it out. Below a cell's first
/// address nothing is ever mapped: `ENOMEM`, by which Bun knows (design D2 of
/// `add-bun-workload`). For those two, as on Linux, the range
/// must be mapped (`ENOMEM`); here no 2 MiB page may lie partly outside it
/// (`EINVAL`).
fn madvise<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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

/// `sysinfo`, as the cell sees itself (design D1 of
/// `close-cross-cell-leaks`): uptime; its memory limit as the total and
/// what it leaves as free; its threads as the processes; no swap, no load.
/// Nothing in it depends on other cells.
fn sysinfo<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> i64 {
    let (used, limit) = cx.frames.metered().unwrap_or((0, u64::MAX));
    let total = cx.services.memory().min(limit.saturating_mul(FRAME_SIZE));
    let free = total.saturating_sub(used * FRAME_SIZE);
    let procs = cell.threads.len().min(u16::MAX as usize) as u16;
    let mut info = [0u8; 112];
    let uptime = cx.services.monotonic_ns() / 1_000_000_000;
    info[..8].copy_from_slice(&uptime.to_le_bytes());
    info[32..40].copy_from_slice(&total.to_le_bytes());
    info[40..48].copy_from_slice(&free.to_le_bytes());
    info[80..82].copy_from_slice(&procs.to_le_bytes());
    info[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
    put(cx, addr, &info)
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

fn uname<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    addr: u64,
) -> i64 {
    // struct utsname: six 65-byte NUL-terminated fields.
    let fields: [&[u8]; 6] = [
        b"Linux",
        b"rhizo",
        b"6.1.0-rhizo",
        b"rhizo",
        arch.machine(),
        b"(none)",
    ];
    let mut buf = [0u8; 6 * 65];
    for (i, f) in fields.iter().enumerate() {
        buf[i * 65..i * 65 + f.len()].copy_from_slice(f);
    }
    put(cx, addr, &buf)
}

fn clock_gettime<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    clock: u64,
    addr: u64,
) -> i64 {
    let ns = match clock {
        0 | 5 => cx.services.realtime_ns(), // REALTIME, REALTIME_COARSE
        1 | 4 | 6 | 7 => cx.services.monotonic_ns(), // MONOTONIC, _RAW, _COARSE, BOOTTIME
        _ => return -EINVAL,
    };
    let mut ts = [0u8; 16];
    ts[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    ts[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    put(cx, addr, &ts)
}

/// `time` (x86_64): whole seconds since the epoch, also stored at `addr`
/// unless it is null.
fn time<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> i64 {
    let now = (cx.services.realtime_ns() / 1_000_000_000) as i64;
    if addr != 0 && cx.write(addr, &now.to_le_bytes()).is_err() {
        return -EFAULT;
    }
    now
}

/// `gettimeofday`: the time since the epoch as a `timeval` at `tv`, and an
/// empty `timezone` at `tz` (each unless null).
fn gettimeofday<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    tv: u64,
    tz: u64,
) -> i64 {
    let ns = cx.services.realtime_ns();
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    out[8..].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
    match (tv, tz) {
        (0, _) => {}
        _ if put(cx, tv, &out) != 0 => return -EFAULT,
        _ => {}
    }
    if tz != 0 { put(cx, tz, &[0; 8]) } else { 0 }
}

/// `clock_getres`: every clock `clock_gettime` reads counts nanoseconds.
fn clock_getres<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    clock: u64,
    addr: u64,
) -> i64 {
    match clock {
        0 | 1 | 4..=7 if addr == 0 => 0,
        0 | 1 | 4..=7 => put(cx, addr, &[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
        _ => -EINVAL,
    }
}

/// `capget`: a cell holds no capabilities (nothing outside it to be
/// privileged over). Versions 1 to 3 of the header are understood; another
/// is answered with version 3, as Linux does.
fn capget<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    header: u64,
    data: u64,
) -> i64 {
    const V1: u32 = 0x1998_0330;
    const V3: u32 = 0x2008_0522;
    let mut head = [0u8; 8];
    if cx.read(header, &mut head).is_err() {
        return -EFAULT;
    }
    let sets = match u32::from_le_bytes([head[0], head[1], head[2], head[3]]) {
        V1 => 1,
        0x2007_1026 | V3 => 2,
        _ => {
            return match put(cx, header, &V3.to_le_bytes()) {
                0 if data == 0 => 0,
                0 => -EINVAL,
                e => e,
            };
        }
    };
    // Each set: effective, permitted, inheritable (32 bits each).
    if data == 0 {
        0
    } else {
        put(cx, data, &[0; 24][..12 * sets])
    }
}

/// `prctl`: a thread may name itself (the name is not kept: nothing reads
/// it back but `PR_GET_NAME`, which finds it empty); any other option is
/// unknown (`EINVAL`).
fn prctl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    option: u64,
    arg: u64,
) -> i64 {
    const PR_SET_NAME: u64 = 15;
    const PR_GET_NAME: u64 = 16;
    match option {
        PR_SET_NAME => 0,
        PR_GET_NAME => put(cx, arg, &[0; 16]),
        _ => -EINVAL,
    }
}

/// `sched_getparam` (with `param`) and `sched_getscheduler` of thread
/// `pid` (0: the caller): every thread has the normal policy
/// (`SCHED_OTHER`, 0) and priority 0.
fn sched_policy<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    pid: u64,
    param: Option<u64>,
) -> i64 {
    let known =
        |id: u64| id == u64::from(cell.pid) || cell.threads.iter().any(|t| u64::from(t.tid) == id);
    match param {
        _ if (pid as i64) < 0 => -EINVAL,
        _ if pid != 0 && !known(pid) => -ESRCH,
        Some(addr) => put(cx, addr, &[0; 4]),
        None => 0,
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

/// Monotonic deadline of a sleep on `clock` for the `timespec` at `addr`
/// (relative, or absolute with `TIMER_ABSTIME` in `flags`).
fn sleep_until<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    clock: u64,
    flags: u64,
    addr: u64,
) -> Result<u64, i64> {
    const TIMER_ABSTIME: u64 = 1;
    let value = timespec_ns(cx, addr)?;
    let now = cx.services.monotonic_ns();
    let realtime = match clock {
        0 => true,      // CLOCK_REALTIME
        1 | 7 => false, // CLOCK_MONOTONIC, CLOCK_BOOTTIME
        _ => return Err(-EINVAL),
    };
    Ok(if flags & TIMER_ABSTIME == 0 {
        now.saturating_add(value)
    } else if realtime {
        now.saturating_add(value.saturating_sub(cx.services.realtime_ns()))
    } else {
        value
    })
}

/// The `timespec` at `addr` in nanoseconds: `-EFAULT` if unmapped,
/// `-EINVAL` if negative or with nanoseconds out of range.
fn timespec_ns<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<u64, i64> {
    let mut ts = [0u8; 16];
    cx.read(addr, &mut ts).map_err(|_| -EFAULT)?;
    let sec = i64::from_le_bytes(ts[..8].try_into().unwrap_or_default());
    let nsec = i64::from_le_bytes(ts[8..].try_into().unwrap_or_default());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(-EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(nsec as u64))
}

/// Deadline of a `select`/`pselect6` with no descriptors: its timeout is a
/// `timeval` (microseconds, `select`) or a `timespec` (`pselect6`). A null
/// timeout would wait forever for nothing, which no caller means.
fn select_sleep<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    micros: bool,
) -> Result<u64, i64> {
    if addr == 0 {
        return Err(-EINVAL);
    }
    let mut t = [0u8; 16];
    cx.read(addr, &mut t).map_err(|_| -EFAULT)?;
    let sec = i64::from_le_bytes(t[..8].try_into().unwrap_or_default());
    let frac = i64::from_le_bytes(t[8..].try_into().unwrap_or_default());
    let limit = if micros { 1_000_000 } else { 1_000_000_000 };
    if sec < 0 || !(0..limit).contains(&frac) {
        return Err(-EINVAL);
    }
    let ns = (sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(frac as u64 * (1_000_000_000 / limit as u64));
    Ok(cx.services.monotonic_ns().saturating_add(ns))
}

fn mprotect<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn protect_part<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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
fn protect_wx<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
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

/// `getrlimit`/`prlimit64` (no new limit is taken): an 8 MiB stack, and the
/// cell's quotas (spec `isolation`) as CPU seconds, address space and
/// files; everything else unlimited.
fn rlimit<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    quota: &Quota,
    resource: u64,
    old: u64,
) -> i64 {
    const INFINITY: u64 = u64::MAX;
    let cpu_s = match quota.cpu_ns {
        INFINITY => INFINITY,
        ns => ns.div_ceil(1_000_000_000),
    };
    let (cur, max) = match resource {
        0 => (cpu_s, cpu_s),                               // RLIMIT_CPU
        3 => (STACK_LIMIT, INFINITY),                      // RLIMIT_STACK
        7 => (quota.files() as u64, quota.files() as u64), // RLIMIT_NOFILE
        9 => (quota.memory, quota.memory),                 // RLIMIT_AS
        _ if resource <= 15 => (INFINITY, INFINITY),
        _ => return -EINVAL,
    };
    if old == 0 {
        return 0;
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&cur.to_le_bytes());
    out[8..].copy_from_slice(&max.to_le_bytes());
    put(cx, old, &out)
}

fn arch_prctl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    code: u64,
    addr: u64,
) -> i64 {
    const ARCH_SET_FS: u64 = 0x1002;
    const ARCH_GET_FS: u64 = 0x1003;
    match code {
        // A kernel or non-canonical base would fault when loaded into the
        // FS base, in the kernel (as on Linux: `EPERM`).
        ARCH_SET_FS if addr >= USER_END => -EPERM,
        ARCH_SET_FS => {
            cell.regs_mut().tls = addr;
            0
        }
        ARCH_GET_FS => put(cx, addr, &cell.regs().tls.to_le_bytes()),
        _ => -EINVAL,
    }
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
mod net_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod volume_tests;
