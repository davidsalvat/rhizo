//! Makes processes by `fork`, and says what they see. Without arguments it
//! prints what one answers. With `shares`, a process and the one it made have
//! a file's offset and a pipe in common, and their memory apart. With `turns`
//! one fills a pipe that the other empties, until it ends. With `many` it makes
//! processes until one is refused, and says how many and why, and with `again`
//! so with one at a time. With `prints` both print, and with `reads` the one
//! made reads its input. With `talks` they do over the
//! loopback. with `later` it makes one, and another after a line of input. With `thread`
//! a cell of two threads makes one, which has the one that asked. With
//! `numbers` it and two say their numbers after each line of input, and with
//! `grants` what they get from `/run/rhizo/chan/all` and `/run/rhizo/cell/all`.
//! With `signaled` one that takes signals all the time makes 20. With `fills`
//! it and another ask for memory, files and sockets until refused. Never run
//! on Linux.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};
use rhizo_cells::{
    arg, check, exit, nr, print, read_full, sleep_ns, spawn_thread, syscall, tcp_connect,
    tcp_listen, tcp_socket, write_all,
};

#[cfg(target_arch = "aarch64")]
const GETPPID: usize = 173;
#[cfg(target_arch = "x86_64")]
const GETPPID: usize = 110;

const SIGCHLD: usize = 17;
const AT_FDCWD: usize = -100isize as usize;
/// `O_RDWR | O_CREAT`.
const MADE: usize = 0o102;

/// `fork`: 0 in the new process, its number in the one that asked.
fn fork() -> isize {
    syscall(nr::CLONE, [SIGCHLD, 0, 0, 0, 0, 0])
}

fn getpid() -> isize {
    syscall(nr::GETPID, [0; 6])
}

fn getppid() -> isize {
    syscall(GETPPID, [0; 6])
}

fn close(fd: u32) {
    syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
}

/// A pipe: the end to read and the end to write.
fn pipe() -> [u32; 2] {
    let mut ends = [0u32; 2];
    let r = syscall(nr::PIPE2, [ends.as_mut_ptr() as usize, 0, 0, 0, 0, 0]);
    check(r == 0, "pipe");
    ends
}

/// Prints `name=n` and a space.
fn say(name: &str, n: isize) {
    print(name.as_bytes());
    print(if n < 0 { b"=-" } else { b"=" });
    let (mut digits, mut at, mut n) = ([0u8; 20], 20, n.unsigned_abs());
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(&digits[at..]);
    print(b" ");
}

/// In both, and not in common.
static APART: AtomicU32 = AtomicU32::new(1);

fn shares() {
    let path = c"/both".as_ptr() as usize;
    let file = syscall(nr::OPENAT, [AT_FDCWD, path, MADE, 0o600, 0, 0]);
    check(file >= 0, "open");
    let file = file as usize;
    let [from, to] = pipe();
    let made = fork();
    if made == 0 {
        check(getpid() == 2 && getppid() == 1, "the second of its crew");
        let made = fork();
        if made == 0 {
            exit((getpid() != 3 || getppid() != 2) as i32);
        }
        check(made == 3, "the third");
        check(APART.load(Ordering::Relaxed) == 1, "as it was");
        APART.store(2, Ordering::Relaxed);
        check(write_all(file, b"from it ") == 8, "write");
        check(write_all(to as usize, b"x") == 1, "tell");
        exit(0);
    }
    say("made", made);
    say("is", getpid());
    say("of", getppid());
    close(to);
    // It waits until the other writes, and then until it ends.
    let mut told = [0u8; 2];
    check(
        read_full(from as usize, &mut told) == 1,
        "told once, then no more",
    );
    check(APART.load(Ordering::Relaxed) == 1, "its own");
    check(write_all(file, b"and back") == 8, "write");
    let mut all = [0u8; 17];
    let r = syscall(nr::PREAD64, [file, all.as_mut_ptr() as usize, 17, 0, 0, 0]);
    check(r == 16 && &all[..16] == b"from it and back", "one offset");
    print(b"shared\n");
}

const PIECE: usize = 5000;
const PIECES: usize = 80;

fn turns() {
    let [from, to] = pipe();
    let made = fork();
    if made == 0 {
        close(from);
        for i in 0..PIECES {
            let piece = [i as u8; PIECE];
            check(write_all(to as usize, &piece) == PIECE as isize, "write");
        }
        exit(0);
    }
    check(made == 2, "made");
    close(to);
    for i in 0..PIECES {
        let mut piece = [0u8; PIECE];
        check(
            read_full(from as usize, &mut piece) == PIECE as isize,
            "read",
        );
        check(piece.iter().all(|&b| b == i as u8), "in order");
    }
    check(
        read_full(from as usize, &mut [0]) == 0,
        "its end closed too",
    );
    print(b"all of it\n");
}

/// It and another answer each other, a dot each time, until that one is gone.
fn beats() {
    let [asked, ask] = pipe();
    let [answered, answer] = pipe();
    if fork() == 0 {
        close(ask);
        while read_full(asked as usize, &mut [0]) == 1 {
            check(write_all(answer as usize, b"x") == 1, "answer");
        }
        exit(0);
    }
    // It keeps an end to read of its own pipe: no signal ends it.
    close(answer);
    while write_all(ask as usize, b"x") == 1 && read_full(answered as usize, &mut [0]) == 1 {
        print(b".");
        sleep_ns(1_000_000);
    }
    print(b"alone");
}

fn many() {
    let [from, to] = pipe();
    let mut made = 0;
    let refused = loop {
        match fork() {
            0 => {
                // Until the last end to write is closed.
                close(to);
                read_full(from as usize, &mut [0]);
                exit(0);
            }
            n if n < 0 => break n,
            n => {
                made += 1;
                check(n == made + 1, "numbers in order");
            }
        }
    };
    say("made", made);
    say("then", refused);
    print(b"\n");
    let mut wait = [0u8];
    // The host ends it, and them, or lets it go on.
    if arg(2).is_some() {
        read_full(from as usize, &mut wait);
    }
}

/// Processes that ended and that nobody waited for take their places still.
fn again() {
    let mut made = 0;
    let refused = loop {
        let [from, to] = pipe();
        match fork() {
            0 => exit(0),
            n if n < 0 => break n,
            _ => made += 1,
        }
        close(to);
        check(read_full(from as usize, &mut [0]) == 0, "it ended");
        close(from);
    };
    say("made", made);
    say("then", refused);
    print(b"\n");
}

/// Both print, in turn.
fn prints() {
    let [from, to] = pipe();
    let [back, over] = pipe();
    print(b"one ");
    if fork() == 0 {
        print(b"two ");
        check(write_all(to as usize, b"x") == 1, "tell");
        check(read_full(back as usize, &mut [0]) == 1, "told");
        print(b"four ");
        exit(0);
    }
    close(to);
    check(read_full(from as usize, &mut [0]) == 1, "told");
    print(b"three ");
    check(write_all(over as usize, b"x") == 1, "tell");
    check(read_full(from as usize, &mut [0]) == 0, "it ended");
    print(b"five\n");
}

/// The new process reads the input that the lead does not.
fn reads() {
    let [from, to] = pipe();
    if fork() == 0 {
        print(b"ready\n");
        let mut line = [0u8; 6];
        check(read_full(0, &mut line) == 6, "its input");
        print(&line);
        exit(0);
    }
    close(to);
    check(read_full(from as usize, &mut [0]) == 0, "it ended");
    print(b"after it\n");
}

/// Makes one that ends, and once the host says so another.
fn later() {
    for line in [&b"ready\n"[..], b"ready again\n"] {
        let [from, to] = pipe();
        let made = fork();
        if made == 0 {
            exit(0);
        }
        close(to);
        check(read_full(from as usize, &mut [0]) == 0, "it ended");
        close(from);
        say("made", made);
        print(line);
        check(read_full(0, &mut [0; 3]) == 3, "told to go on");
    }
    say("is", getpid());
    print(b"\n");
}

/// One listens, and accepts on a socket it inherited while the other, which
/// made it, connects by the loopback they share.
fn talks() {
    const PORT: u16 = 7000;
    let listener = tcp_socket(0);
    check(listener >= 0, "a socket");
    let listener = listener as usize;
    check(tcp_listen(listener, PORT) == 0, "listen");
    if fork() == 0 {
        let peer = syscall(nr::ACCEPT4, [listener, 0, 0, 0, 0, 0]);
        check(peer >= 0, "accept");
        let mut said = [0u8; 4];
        check(read_full(peer as usize, &mut said) == 4, "asked");
        check(write_all(peer as usize, &said) == 4, "answered");
        exit(0);
    }
    close(listener as u32);
    let to = tcp_socket(0) as usize;
    check(tcp_connect(to, PORT) == 0, "connect");
    check(write_all(to, b"ping") == 4, "ask");
    let mut said = [0u8; 5];
    check(read_full(to, &mut said) == 4, "answered, then closed");
    check(&said[..4] == b"ping", "the same");
    print(b"one network\n");
}

/// Two processes, each of which does `each` when it is told, and says so.
fn two_more(each: fn()) -> [(usize, usize); 2] {
    [(); 2].map(|()| {
        let [told, tell] = pipe();
        let [done, say_done] = pipe();
        if fork() == 0 {
            close(tell);
            while read_full(told as usize, &mut [0]) == 1 {
                each();
                check(write_all(say_done as usize, b"x") == 1, "said");
            }
            exit(0);
        }
        close(told);
        close(say_done);
        (tell as usize, done as usize)
    })
}

/// It and two more do `each`, one after another, twice.
fn in_turn(each: fn()) {
    let others = two_more(each);
    for _ in 0..2 {
        each();
        for (tell, done) in others {
            check(write_all(tell, b"x") == 1, "tell");
            check(read_full(done, &mut [0]) == 1, "done");
        }
        print(b"\n");
        check(read_full(0, &mut [0; 3]) == 3, "told to go on");
    }
}

fn numbers() {
    in_turn(|| {
        say("is", getpid());
        say("of", getppid());
    });
}

const AF_UNIX: usize = 1;
const SOCK_SEQPACKET: usize = 5;
/// The channel, opened by the first before it made the others.
static CHANNEL: AtomicU32 = AtomicU32::new(0);

fn grants() {
    let path = c"/run/rhizo/chan/all".as_ptr() as usize;
    let channel = syscall(nr::OPENAT, [AT_FDCWD, path, 0o2, 0, 0, 0]);
    check(channel >= 0, "open the channel");
    CHANNEL.store(channel as u32, Ordering::Relaxed);
    in_turn(|| {
        let number = [b'0' + getpid() as u8];
        let to = CHANNEL.load(Ordering::Relaxed) as usize;
        let sent = syscall(nr::WRITE, [to, number.as_ptr() as usize, 1, 0, 0, 0]);
        say("sent", sent);
        let s = syscall(nr::SOCKET, [AF_UNIX, SOCK_SEQPACKET, 0, 0, 0, 0]);
        check(s >= 0, "a socket");
        let mut addr = [0u8; 110];
        addr[0] = AF_UNIX as u8;
        let path = b"/run/rhizo/cell/all\0";
        addr[2..2 + path.len()].copy_from_slice(path);
        let at = addr.as_ptr() as usize;
        let r = syscall(nr::CONNECT, [s as usize, at, 2 + path.len(), 0, 0, 0]);
        close(s as u32);
        say("connected", r);
    });
}

/// Reads the messages of the three.
fn hears() {
    let path = c"/run/rhizo/chan/all".as_ptr() as usize;
    let channel = syscall(nr::OPENAT, [AT_FDCWD, path, 0o2, 0, 0, 0]);
    check(channel >= 0, "open the channel");
    let mut one = [0u8];
    while read_full(channel as usize, &mut one) == 1 {
        print(&one);
    }
    print(b" all\n");
}

#[cfg(target_arch = "x86_64")]
mod signal {
    pub const RT_SIGACTION: usize = 13;
    pub const TGKILL: usize = 234;
    core::arch::global_asm!(
        ".globl crew_restorer",
        "crew_restorer:",
        "mov eax, 15",
        "syscall"
    );
    unsafe extern "C" {
        pub fn crew_restorer();
    }
}
#[cfg(target_arch = "aarch64")]
mod signal {
    pub const RT_SIGACTION: usize = 134;
    pub const TGKILL: usize = 131;
}
const SIGUSR1: usize = 10;
static TAKEN: AtomicU32 = AtomicU32::new(0);

extern "C" fn take(_: i32) {
    TAKEN.fetch_add(1, Ordering::Relaxed);
}

extern "C" fn sends(to: usize) -> usize {
    loop {
        syscall(signal::TGKILL, [getpid() as usize, to, SIGUSR1, 0, 0, 0]);
    }
}

fn signaled() {
    let handler = take as extern "C" fn(i32) as usize;
    #[cfg(target_arch = "x86_64")]
    let action = [
        handler,
        0x0400_0000,
        signal::crew_restorer as *const () as usize,
        0,
    ];
    #[cfg(target_arch = "aarch64")]
    let action = [handler, 0, 0, 0];
    let at = action.as_ptr() as usize;
    let r = syscall(signal::RT_SIGACTION, [SIGUSR1, at, 0, 8, 0, 0]);
    check(r == 0, "a handler");
    let me = syscall(nr::GETTID, [0; 6]) as usize;
    let top = STACK.as_ptr_range().end as usize & !15;
    check(spawn_thread(sends, me, top, 0, &TID) > 0, "a thread");
    for number in 2..22 {
        // One at least between any two.
        let taken = TAKEN.load(Ordering::Relaxed);
        while TAKEN.load(Ordering::Relaxed) == taken {
            syscall(nr::SCHED_YIELD, [0; 6]);
        }
        let made = fork();
        if made == 0 {
            exit(0);
        }
        if made != number {
            say("made", made);
            exit(1);
        }
    }
    print(b"made all\n");
}

/// What two processes share until they write it.
const SHARED: usize = 6 << 20;

fn write_pages(at: usize) {
    for page in (at..at + SHARED).step_by(4096) {
        // SAFETY: mapped, and nothing else refers to it.
        unsafe { (page as *mut u64).write_volatile(page as u64) };
    }
}

fn fills() {
    let anon = [0, SHARED, 3, 0x22, usize::MAX, 0];
    let at = syscall(nr::MMAP, anon);
    check(at > 0, "memory");
    let at = at as usize;
    write_pages(at);
    let [from, to] = pipe();
    if fork() == 0 {
        write_pages(at);
        check(write_all(to as usize, b"x") == 1, "it had all of it");
        exit(0);
    }
    close(to);
    check(
        read_full(from as usize, &mut [0]) == 0,
        "it ended at the limit",
    );
    close(from);
    // What it had is there again.
    write_pages(at);
    let (mut files, mut sockets) = (0, 0);
    let [from, to] = pipe();
    let [until, end] = pipe();
    let made = fork();
    let path = if made == 0 { b"/a\0" } else { b"/b\0" };
    if made > 0 {
        let mut its = [0u8; 2];
        close(to);
        check(read_full(from as usize, &mut its) == 2, "its own");
        (files, sockets) = (its[0], its[1]);
    }
    // The one made takes a few, the other what is left.
    let most = if made == 0 { 2 } else { u8::MAX };
    let mut mine = 0;
    while mine < most && tcp_socket(0) >= 0 {
        mine += 1;
    }
    sockets += mine;
    let path = path.as_ptr() as usize;
    let file = syscall(nr::OPENAT, [AT_FDCWD, path, MADE, 0o600, 0, 0]);
    check(file >= 0, "a file");
    let piece = [1u8; 64 << 10];
    let most = if made == 0 { 8 } else { u8::MAX };
    mine = 0;
    while mine < most && write_all(file as usize, &piece) == piece.len() as isize {
        mine += 1;
    }
    files += mine;
    if made == 0 {
        close(end);
        check(write_all(to as usize, &[files, sockets]) == 2, "tell");
        read_full(until as usize, &mut [0]);
        exit(0);
    }
    check(files > 8 && files < 64, "files within the limit");
    say("sockets", isize::from(sockets));
    print(b"\n");
}

static TICKS: AtomicU32 = AtomicU32::new(0);
static TID: AtomicU32 = AtomicU32::new(0);
static STACK: [AtomicU32; 4096] = [const { AtomicU32::new(0) }; 4096];

extern "C" fn tick(_: usize) -> usize {
    loop {
        TICKS.fetch_add(1, Ordering::Relaxed);
        sleep_ns(100_000);
    }
}

fn thread() {
    let top = STACK.as_ptr_range().end as usize & !15;
    check(spawn_thread(tick, 0, top, 0, &TID) > 0, "a thread");
    while TICKS.load(Ordering::Relaxed) == 0 {
        sleep_ns(100_000);
    }
    let [from, to] = pipe();
    if fork() == 0 {
        let before = TICKS.load(Ordering::Relaxed);
        sleep_ns(5_000_000);
        let after = TICKS.load(Ordering::Relaxed);
        let one = [u8::from(before == after)];
        check(write_all(to as usize, &one) == 1, "tell");
        exit(0);
    }
    let mut one = [0u8];
    check(read_full(from as usize, &mut one) == 1, "told");
    check(one[0] == 1, "one thread");
    let before = TICKS.load(Ordering::Relaxed);
    while TICKS.load(Ordering::Relaxed) == before {
        sleep_ns(100_000);
    }
    print(b"one there, two here\n");
}

fn main() -> i32 {
    match arg(1) {
        Some(b"shares") => shares(),
        Some(b"beats") => beats(),
        Some(b"turns") => turns(),
        Some(b"many") => many(),
        Some(b"thread") => thread(),
        Some(b"again") => again(),
        Some(b"prints") => prints(),
        Some(b"reads") => reads(),
        Some(b"talks") => talks(),
        Some(b"later") => later(),
        Some(b"numbers") => numbers(),
        Some(b"grants") => grants(),
        Some(b"hears") => hears(),
        Some(b"signaled") => signaled(),
        Some(b"fills") => fills(),
        _ => {
            say("fork", fork());
            print(b"\n");
        }
    }
    0
}

rhizo_cells::entry!(main);
