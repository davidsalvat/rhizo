//! The system calls Rhizo knows, by the number each architecture gives them.

use super::*;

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
pub(super) enum Sys {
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
    Symlink,
    Symlinkat,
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
    Fork,
    Vfork,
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
    pub(super) fn changes_files(self, a: [u64; 6]) -> bool {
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
    pub(super) fn decode(self, nr: u64) -> Option<Sys> {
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
            (Arch::X86_64, 88) => Symlink,
            (Arch::Aarch64, 36) | (Arch::X86_64, 266) => Symlinkat,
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
            (Arch::X86_64, 57) => Fork,
            (Arch::X86_64, 58) => Vfork,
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
    pub(super) fn call(self, cell: &Cell) -> (u64, [u64; 6]) {
        self.call_in(cell.regs())
    }

    /// (number, arguments) from the registers `regs`.
    pub(super) fn call_in(self, regs: &rhizo_cell::Registers) -> (u64, [u64; 6]) {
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

    pub(super) const fn machine(self) -> &'static [u8] {
        match self {
            Arch::Aarch64 => b"aarch64",
            Arch::X86_64 => b"x86_64",
        }
    }

    /// Length of the system-call instruction (`SVC #0`, `SYSCALL`): a
    /// blocked call runs again from it (design D3 of
    /// `add-sockets-and-poll`).
    pub(super) const fn syscall_len(self) -> u64 {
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
    pub(super) fn uses(self, a: [u64; 6], mut gone: impl FnMut(u32) -> bool) -> bool {
        use Sys::*;
        let mut named = |i: usize| gone(a[i] as u32);
        match self {
            Read | Readv | Pread | Write | Writev | Pwrite | Accept | Accept4 | Connect
            | Sendto | Sendmsg | Recvfrom | Recvmsg | EpollWait | EpollPwait | Getdents64
            | Fstat | Lseek | Ftruncate | Fsync | Fcntl | Flock | Fchmod | Fadvise64 | Openat
            | Mkdirat | Unlinkat | Newfstatat | Statx | Faccessat | Faccessat2 | Fchmodat
            | Readlinkat => named(0),
            Symlinkat => named(1),
            Renameat | Renameat2 => named(0) || named(2),
            Mmap => named(4) && a[3] & MAP_ANONYMOUS == 0,
            _ => false,
        }
    }
}
