//! Hostile: makes 20000 system calls with numbers and arguments from a
//! fixed-seed generator (kernel and non-canonical addresses, huge lengths,
//! negative descriptors, wild flags), and checks every answer is a value or
//! a Linux `errno`. Only calls that would end it (signals sent, which may
//! end it by their default action, and signal returns, which load
//! registers from wherever its stack points), put it to sleep, make
//! descriptors it could then wait on for ever (pipes, event counters,
//! `epoll` instances, sockets), take away its own stack or close its
//! standard output (a `close_range` over it, which stops just below) are
//! tamed. Prints `fuzz ok`. Never run on Linux.
//!
//! With the argument `handlers` (task 2.5 of `add-signals`), it first
//! installs a handler for every signal it may catch, and then also makes
//! the calls that send signals, to itself or anyone: only `SIGKILL` and
//! `SIGSTOP` are made `SIGUSR1`, and `rt_sigaction`, which could take a
//! handler away, stays out. Every other such call is aimed at itself (its
//! number as process and thread), as random targets seldom name it. It
//! checks that a handler ran.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicUsize, Ordering};
use rhizo_cells::{arg, check, exit, nr, syscall};

#[cfg(target_arch = "aarch64")]
mod call {
    pub const ENDS_OR_SLEEPS: &[usize] = &[
        93, 94, 101, 115, 72, // exit, exit_group, sleeps, pselect6
        73, 22, // ppoll, epoll_pwait
        59, 19, 20, 198, 199, // pipe2, eventfd2, epoll_create1, socket, socketpair
        // kill, tkill, tgkill, rt_sigqueueinfo, rt_tgsigqueueinfo,
        // pidfd_send_signal, rt_sigsuspend, rt_sigtimedwait, rt_sigreturn
        129, 130, 131, 138, 240, 424, 133, 137, 139,
    ];
    pub const MEMORY: &[usize] = &[215, 226, 233]; // munmap, mprotect, madvise
    pub const DUP3: usize = 24;
    pub const RT_SIGACTION: usize = 134;
    /// kill, tkill, tgkill, rt_sigqueueinfo, rt_tgsigqueueinfo,
    /// pidfd_send_signal, and the argument that is the signal.
    pub const SEND: &[(usize, usize)] =
        &[(129, 1), (130, 1), (131, 2), (138, 1), (240, 2), (424, 1)];
}

#[cfg(target_arch = "x86_64")]
mod call {
    pub const ENDS_OR_SLEEPS: &[usize] = &[
        60, 231, 35, 230, 23, 270, // exit, exit_group, sleeps, select, pselect6
        7, 271, 232, 281, // poll, ppoll, epoll_wait, epoll_pwait
        // pipe, pipe2, eventfd, eventfd2, epoll_create, epoll_create1,
        // socket, socketpair
        22, 293, 284, 290, 213, 291, 41, 53,
        // kill, tkill, tgkill, rt_sigqueueinfo, rt_tgsigqueueinfo,
        // pidfd_send_signal, rt_sigsuspend, rt_sigtimedwait, pause,
        // rt_sigreturn
        62, 200, 234, 129, 297, 424, 130, 128, 34, 15,
    ];
    pub const MEMORY: &[usize] = &[11, 10, 28]; // munmap, mprotect, madvise
    pub const DUP3: usize = 292;
    pub const RT_SIGACTION: usize = 13;
    /// kill, tkill, tgkill, rt_sigqueueinfo, rt_tgsigqueueinfo,
    /// pidfd_send_signal, and the argument that is the signal.
    pub const SEND: &[(usize, usize)] =
        &[(62, 1), (200, 1), (234, 2), (129, 1), (297, 2), (424, 1)];
}

// The handlers' return: x86_64 takes it from `sa_restorer`.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".globl fuzz_restorer",
    "fuzz_restorer:",
    "mov eax, 15",
    "syscall"
);
#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn fuzz_restorer();
}

/// Signals the handlers took.
static HANDLED: AtomicUsize = AtomicUsize::new(0);

extern "C" fn on_signal(_: i32) {
    HANDLED.fetch_add(1, Ordering::Relaxed);
}

/// A handler for every signal a cell may catch.
fn install_handlers() {
    #[cfg(target_arch = "x86_64")]
    const SA_RESTORER: usize = 0x0400_0000;
    for sig in 1..=64 {
        if sig == SIGKILL || sig == SIGSTOP {
            continue;
        }
        // `struct sigaction` as the kernel takes it: handler, flags,
        // restorer and mask.
        #[cfg(target_arch = "x86_64")]
        let action = [
            on_signal as *const () as usize,
            SA_RESTORER,
            fuzz_restorer as *const () as usize,
            0,
        ];
        #[cfg(target_arch = "aarch64")]
        let action = [on_signal as *const () as usize, 0, 0, 0];
        let r = syscall(
            call::RT_SIGACTION,
            [sig, action.as_ptr() as usize, 0, 8, 0, 0],
        );
        check(r == 0, "rt_sigaction");
    }
}

const SIGKILL: usize = 9;
const SIGSTOP: usize = 19;
const SIGUSR1: usize = 10;

/// Where the program keeps standard output for its last line.
const OUT: usize = 1023;
/// `close_range` on both architectures, and its flag that still closes.
const CLOSE_RANGE: usize = 436;
const UNSHARE: u32 = 2;
const SCRATCH_LEN: usize = 64 << 10;
const CALLS: usize = 20_000;

/// xorshift64*: the same sequence on every run and architecture.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// An argument a hostile program would pass.
    fn arg(&mut self, scratch: usize) -> usize {
        (match self.below(12) {
            0 => self.next(),
            1 => self.below(4097),
            2 => self.below(8),
            3 => (-(self.below(4097) as i64)) as u64,
            4 => 0xffff_8000_0000_0000 | self.next(),
            5 => 0x0000_8000_0000_0000 + self.below(0xffff_0000_0000_0000),
            6 => self.below(0x0000_8000_0000_0000),
            7 => scratch as u64 + self.below(SCRATCH_LEN as u64 + 64),
            8 => 1 << self.below(64),
            9 => [0, u64::MAX, 0x0000_7fff_ffff_f000, 0x4000_0000_0000][self.below(4) as usize],
            10 => scratch as u64,
            _ => (-100i64) as u64, // AT_FDCWD
        }) as usize
    }
}

fn main() -> i32 {
    // Standard output moves out of reach of the calls below.
    check(
        syscall(call::DUP3, [1, OUT, 0, 0, 0, 0]) == OUT as isize,
        "dup3",
    );
    for fd in 0..3 {
        syscall(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
    }
    // Memory the kernel may write into; the program never reads it.
    let scratch = syscall(nr::MMAP, [0, SCRATCH_LEN, 3, 0x22, usize::MAX, 0]);
    check(scratch > 0, "mmap");
    let scratch = scratch as usize;
    let handlers = arg(1) == Some(b"handlers");
    if handlers {
        install_handlers();
    }
    let me = syscall(nr::GETPID, [0; 6]) as usize;
    let mut rng = Rng(0x0005_eed0_fa11_ce11);
    for _ in 0..CALLS {
        let number = match rng.below(10) {
            0 => rng.next() as usize,
            1 => 1024 + rng.below(100_000) as usize,
            _ => rng.below(460) as usize,
        };
        let send = call::SEND.iter().find(|(n, _)| *n == number);
        let sends = handlers && send.is_some();
        if (call::ENDS_OR_SLEEPS.contains(&number) && !sends)
            || (handlers && number == call::RT_SIGACTION)
        {
            continue;
        }
        let mut a = [0usize; 6];
        for v in &mut a {
            *v = rng.arg(scratch);
            if *v as u32 == OUT as u32 {
                *v = OUT - 1;
            }
        }
        // Memory calls on the lower half stay within the scratch region.
        if call::MEMORY.contains(&number) && a[0] < 0x0000_8000_0000_0000 {
            a[0] = scratch;
            a[1] = a[1].min(SCRATCH_LEN);
        }
        // A range that would close standard output stops just below it.
        let [first, last, flags] = [a[0] as u32, a[1] as u32, a[2] as u32];
        let closes = flags & !UNSHARE == 0; // others mark, or are refused
        if number == CLOSE_RANGE && closes && (first..=last).contains(&(OUT as u32)) {
            a[1] = OUT - 1;
        }
        // A signal that no handler takes becomes one that a handler does.
        if let Some(&(_, at)) = send.filter(|_| handlers) {
            if [SIGKILL, SIGSTOP].contains(&(a[at] as u32 as usize)) {
                a[at] = SIGUSR1;
            }
            if rng.below(2) == 0 {
                a[0] = me;
                if at == 2 {
                    a[1] = me; // tgkill, rt_tgsigqueueinfo: process, thread
                }
            }
        }
        let r = syscall(number, a);
        if r < -4095 {
            say(b"FAIL result is neither a value nor an errno\n");
            exit(1);
        }
    }
    if handlers {
        check(HANDLED.load(Ordering::Relaxed) > 0, "a handler ran");
    }
    say(b"fuzz ok\n");
    0
}

fn say(text: &[u8]) {
    syscall(
        nr::WRITE,
        [OUT, text.as_ptr() as usize, text.len(), 0, 0, 0],
    );
}

rhizo_cells::entry!(main);
