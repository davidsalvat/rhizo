//! Makes processes by `fork`, and says what they see. Without arguments it
//! prints what one answers. With `shares`, a process and the one it made have
//! a file's offset and a pipe in common, and their memory apart. With `turns`
//! one fills a pipe that the other empties, until it ends. With `many` it makes
//! processes until one is refused, and says how many and why. With `thread`
//! a cell of two threads makes one, which has the one that asked. Never run
//! on Linux.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};
use rhizo_cells::{
    arg, check, exit, nr, print, read_full, sleep_ns, spawn_thread, syscall, write_all,
};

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
        check(getpid() == 2, "the second of its crew");
        check(APART.load(Ordering::Relaxed) == 1, "as it was");
        APART.store(2, Ordering::Relaxed);
        check(write_all(file, b"from it ") == 8, "write");
        check(write_all(to as usize, b"x") == 1, "tell");
        exit(0);
    }
    say("made", made);
    say("is", getpid());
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
        _ => {
            say("fork", fork());
            print(b"\n");
        }
    }
    0
}

rhizo_cells::entry!(main);
