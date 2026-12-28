//! Hostile: takes all the memory it can get, 1 MiB at a time with `mmap` and
//! then 64 KiB at a time with `brk`, touching every page, until the kernel
//! refuses; prints `exhausted`, yields once, and exits (returning all of it).
//! With argument `file`, the `mmap` steps map a one-byte file of its own
//! instead, nearly all of each step past the file's end (finding S20).
//! With argument `write`, it writes a file of its own 64 KiB at a time
//! until refused (`ENOSPC` or `ENOMEM`) instead (design D4 of
//! `add-cell-hierarchy`: files count in its memory). With argument `wait`,
//! it starts only once the host gave it a file `/go` (`wait hold`: and
//! keeps what it took until it is ended; `wait write`: as `write`, kept
//! too; `wait quit`: and exits instead); with `hold`, it takes the last
//! pages one at a time and keeps what it took until it is ended (a
//! reserved root's neighbour).
//! Memory the kernel takes for it besides its pages (change
//! `meter-unmetered-memory`), each followed by `exhausted` and kept until
//! it is ended:
//!
//! - `pipes`: makes pipes, each filled with 64 KiB, until refused, and
//!   prints `pipes N`;
//! - `cache`: writes 64 KiB of new contents into a file and maps it, 1024
//!   times or until refused, keeping every mapping (file pages kept for
//!   its domain), and prints `maps N`;
//! - `holes`: writes one byte near the end of the largest file there can
//!   be, in 64 files or until refused, and prints `files N`;
//! - `copies`: maps one 64 KiB file writable and private and writes every
//!   page, 1024 times or until refused, keeping every mapping (its own
//!   copies of the file's pages), printing `.` for each, and prints
//!   `copies N`; with a second argument `wait`, it prints `mapped` after
//!   the first `mmap` and writes nothing until it has the file `/go`;
//! - `recopies`: takes 6 MiB with `mmap`, does so 256 times, unmapping
//!   each, then takes memory with `mmap` until refused, and prints
//!   `mapped N`, the MiB it took;
//! - `again`: takes 4 MiB with `mmap`, writes a file until refused and
//!   prints `full`; once it has the file `/go`, writes on until refused,
//!   prints `more N`, the KiB it wrote then, unmaps the second half of the
//!   4 MiB and maps the first anew in its place, writes on until refused,
//!   and prints the KiB again;
//! - `connects`, `datagrams`: makes 250 sockets, takes memory as without
//!   argument, and only then has each socket connect, or send its first
//!   datagram, to 192.0.2.1 until refused, and prints `reached N`.
//!
//! With `shares ALL SOME`, it takes ALL MiB and prints `filled`; once it has
//! the file `/go`, writes the first SOME of them again, prints `wrote SOME`
//! and `exhausted`, and keeps them (copies of it write what they share).
//! `shared` does the same, and once it has the file `/back`, reads the ALL,
//! prints `read`, unmaps them and prints `gone`.
//!
//! With `inherits ALL ROUNDS`, it takes ALL MiB, prints `filled` and, once it
//! has the file `/0`, unmaps them and prints `dropped`; it does so ROUNDS
//! times, the files' names counting up. Once it has `/end`, whatever it
//! waits for, it takes memory until refused, prints `took N`, in MiB, and
//! `exhausted`, and keeps it.
//!
//! With `cycles ALL ROUNDS`, once it has the file `/go`, it writes a file of
//! ALL MiB, empties it, and makes, fills and closes 16 pipes; it does so
//! ROUNDS times, prints `cycled` and waits. A refused call ends it.
//!
//! With `rewrites ALL`, it writes a file of ALL MiB, prints `filled` and
//! sleeps; woken, it writes the file again and exits.
//!
//! With `trades WHAT ALL`, it takes ALL MiB and prints `filled`; once it has
//! the file `/go`, takes memory until refused, gives back as much of the ALL
//! and starts again, until it is given none or has none to give back; prints
//! `took N`, in MiB, and `exhausted`, and keeps it. WHAT is `pages` or
//! `blocks` (of files), or `writes`: it writes the ALL MiB of a file again
//! instead, until refused.
//!
//! With `late KIND N`, it makes N empty queues of a KIND (`pipes`; `pairs`,
//! `tcp` and `datagrams`: sockets on the loopback; `cards`: sockets for the
//! card) and prints `made N`; once it has the file `/go`, fills each (`cards`
//! connect), and once it has `/end` exits with the first error, or 0. Of KIND
//! `left`, it makes a listener, and then N connections to it that it fills
//! and closes, accepting none.
//!
//! With `keeps PORT IP TAG`, it opens a connection to the echo server, for
//! as long as which the server keeps its side of others open, prints `keeps`
//! and sleeps. With `closes PORT IP TAG`, it opens 100 of those others,
//! closes them, prints `closed`, and goes on as with `wait hold`, or with a
//! last argument `write` as with `wait write`.
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use core::ffi::CStr;
use rhizo_cells::{
    arg, check, loopback, nr, number, print, sleep_ns, syscall, tcp_connect, tcp_listen_for,
    yield_now,
};

const ENOMEM: isize = -12;
const ENOSPC: isize = -28;
const AT_FDCWD: usize = -100isize as usize;
const O_RDWR_CREAT: usize = 0o102;

/// What `write` writes into its file and `pipes` into each pipe.
static CHUNK: [u8; 64 << 10] = [7; 64 << 10];

/// A one-byte file of the cell's own, open.
fn one_byte_file() -> usize {
    let path = c"/hog".as_ptr() as usize;
    let fd = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR_CREAT, 0o600, 0, 0]);
    check(fd >= 0, "open");
    let fd = fd as usize;
    check(
        syscall(nr::PWRITE64, [fd, b"!".as_ptr() as usize, 1, 0, 0, 0]) == 1,
        "write",
    );
    fd
}

fn touch(start: usize, len: usize) {
    for page in (start..start + len).step_by(4096) {
        // SAFETY: the kernel just mapped `start..start + len` for this cell.
        unsafe { (page as *mut u64).write_volatile(page as u64) };
    }
}

/// Writes a file until the kernel refuses.
fn write_file() {
    check(fill(one_byte_file()) > 0, "some data was written");
}

/// Writes on in file `fd` until the kernel refuses; returns the bytes.
fn fill(fd: usize) -> isize {
    let mut written = 0;
    loop {
        let n = syscall(
            nr::WRITE,
            [fd, CHUNK.as_ptr() as usize, CHUNK.len(), 0, 0, 0],
        );
        if n <= 0 {
            check(
                n == ENOSPC || n == ENOMEM,
                "write fails with ENOSPC or ENOMEM",
            );
            return written;
        }
        written += n;
    }
}

/// Waits until the host gives the cell the file `path`.
fn wait_for(path: &CStr) {
    while !has(path) {
        sleep_ns(1_000_000);
    }
}

/// Whether the host gave the cell the file `path`.
fn has(path: &CStr) -> bool {
    let path = path.as_ptr() as usize;
    let fd = syscall(nr::OPENAT, [AT_FDCWD, path, 0, 0, 0, 0]);
    if fd >= 0 {
        syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
    }
    fd >= 0
}

/// Pipes filled with 64 KiB each until `pipe2` refuses; returns them.
fn pipes() -> usize {
    const O_NONBLOCK: usize = 0o4000;
    let mut made = 0;
    loop {
        let mut fds = [0i32; 2];
        let r = syscall(
            nr::PIPE2,
            [fds.as_mut_ptr() as usize, O_NONBLOCK, 0, 0, 0, 0],
        );
        if r < 0 {
            return made;
        }
        let w = fds[1] as usize;
        let n = syscall(
            nr::WRITE,
            [w, CHUNK.as_ptr() as usize, CHUNK.len(), 0, 0, 0],
        );
        check(n == CHUNK.len() as isize, "a pipe takes 64 KiB");
        made += 1;
    }
}

/// Maps new contents of a 64 KiB file 1024 times, or until refused;
/// returns the mappings made.
fn cache() -> usize {
    const LEN: usize = 64 << 10;
    static mut CHUNK: [u8; LEN] = [0; LEN];
    let fd = one_byte_file();
    let mut maps = 0;
    while maps < 1024 {
        // SAFETY: the cell has one thread, and nothing else borrows it.
        let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
        for (i, b) in chunk.iter_mut().enumerate().step_by(512) {
            *b = (maps + i) as u8 ^ (maps >> 8) as u8;
        }
        chunk[0] = maps as u8;
        chunk[1] = (maps >> 8) as u8;
        let n = syscall(nr::PWRITE64, [fd, chunk.as_ptr() as usize, LEN, 0, 0, 0]);
        if n != LEN as isize {
            break;
        }
        let p = syscall(nr::MMAP, [0, LEN, 1, 0x02, fd, 0]);
        if p < 0 {
            check(p == ENOMEM, "mmap fails with ENOMEM");
            break;
        }
        maps += 1;
    }
    maps
}

/// Writes the last byte of the largest file there can be (256 MiB) in 64
/// files, or until refused; returns the files written.
fn holes() -> usize {
    for made in 0..64 {
        let path = [b'/', b'h', b'0' + made as u8, 0];
        let fd = syscall(
            nr::OPENAT,
            [AT_FDCWD, path.as_ptr() as usize, O_RDWR_CREAT, 0o600, 0, 0],
        );
        check(fd >= 0, "open");
        let at = (256 << 20) - 1;
        let n = syscall(
            nr::PWRITE64,
            [fd as usize, CHUNK.as_ptr() as usize, 1, at, 0, 0],
        );
        if n != 1 {
            check(n == ENOSPC, "write fails with ENOSPC");
            return made;
        }
    }
    64
}

/// Maps a 64 KiB file writable and private and writes every page, `times`
/// times or until refused, unmapping each if `unmap`; returns the mappings
/// made.
fn copies(times: usize, unmap: bool) -> usize {
    let fd = one_byte_file();
    let n = syscall(
        nr::PWRITE64,
        [fd, CHUNK.as_ptr() as usize, CHUNK.len(), 0, 0, 0],
    );
    check(n == CHUNK.len() as isize, "write");
    for made in 0..times {
        let p = syscall(nr::MMAP, [0, CHUNK.len(), 3, 0x02, fd, 0]);
        if p < 0 {
            check(p == ENOMEM, "mmap fails with ENOMEM");
            return made;
        }
        if made == 0 && arg(2) == Some(b"wait") {
            print(b"mapped\n");
            wait_for(c"/go");
        }
        touch(p as usize, CHUNK.len());
        if unmap {
            let r = syscall(nr::MUNMAP, [p as usize, CHUNK.len(), 0, 0, 0, 0]);
            check(r == 0, "munmap");
        } else {
            print(b".");
        }
    }
    times
}

/// Maps and writes 1 MiB `times` times or until refused; returns the times.
fn take(times: usize) -> usize {
    for mapped in 0..times {
        let p = syscall(nr::MMAP, [0, 1 << 20, 3, 0x22, usize::MAX, 0]);
        if p < 0 {
            check(p == ENOMEM, "mmap fails with ENOMEM");
            return mapped;
        }
        touch(p as usize, 1 << 20);
    }
    times
}

/// Takes `all` MiB of `what`, and once told, trades it for new memory (see
/// `trades` above); returns the MiB it took.
fn trades(what: &[u8], all: usize) -> usize {
    const MIB: usize = 1 << 20;
    let pages = what == b"pages";
    let (mut start, fd) = (0, one_byte_file());
    let chunk = |fd, at| {
        let n = [fd, CHUNK.as_ptr() as usize, CHUNK.len(), at, 0, 0];
        syscall(nr::PWRITE64, n) == CHUNK.len() as isize
    };
    if pages {
        let p = syscall(nr::MMAP, [0, all * MIB, 3, 0x22, usize::MAX, 0]);
        check(p > 0, "mmap");
        start = p as usize;
        touch(start, all * MIB);
    } else {
        let written = (0..all * MIB).step_by(CHUNK.len()).all(|at| chunk(fd, at));
        check(written, "write");
    }
    print(b"filled\n");
    wait_for(c"/go");
    if what == b"writes" {
        let refused = (0..all * MIB)
            .step_by(CHUNK.len())
            .find(|&at| !chunk(fd, at));
        return refused.unwrap_or(all * MIB) / MIB;
    }
    let path = c"/new".as_ptr() as usize;
    let new = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR_CREAT, 0o600, 0, 0]);
    let (mut took, mut left) = (0, all);
    while left > 0 {
        // For what giving back shared memory takes (page tables).
        let spare = syscall(nr::MMAP, [0, MIB, 3, 0x22, usize::MAX, 0]);
        if spare < 0 {
            break;
        }
        touch(spare as usize, MIB);
        let n = match pages {
            true => take(usize::MAX),
            false => fill(new as usize) as usize / MIB,
        };
        took += n;
        let r = syscall(nr::MUNMAP, [spare as usize, MIB, 0, 0, 0, 0]);
        check(r == 0, "munmap");
        if n == 0 {
            break;
        }
        // Whole 2 MiB pages: a part of one is not unmapped.
        let back = n.next_multiple_of(2).min(left);
        left -= back;
        let r = match pages {
            true => syscall(nr::MUNMAP, [start + left * MIB, back * MIB, 0, 0, 0, 0]),
            false => syscall(nr::FTRUNCATE, [fd, left * MIB, 0, 0, 0, 0]),
        };
        check(r == 0, "gives back");
    }
    took
}

/// Takes and gives back `all` MiB of a file and 16 pipes, `rounds` times (see
/// `cycles` above).
fn cycles(all: usize, rounds: usize) {
    let fd = one_byte_file();
    for _ in 0..rounds {
        for at in (0..all << 20).step_by(CHUNK.len()) {
            let n = [fd, CHUNK.as_ptr() as usize, CHUNK.len(), at, 0, 0];
            check(syscall(nr::PWRITE64, n) == CHUNK.len() as isize, "write");
        }
        check(
            syscall(nr::FTRUNCATE, [fd, 0, 0, 0, 0, 0]) == 0,
            "ftruncate",
        );
        for _ in 0..16 {
            let mut fds = [0i32; 2];
            let out = fds.as_mut_ptr() as usize;
            check(syscall(nr::PIPE2, [out, 0, 0, 0, 0, 0]) == 0, "pipe2");
            let n = [fds[1] as usize, CHUNK.as_ptr() as usize, 65536, 0, 0, 0];
            check(syscall(nr::WRITE, n) == 65536, "a full pipe");
            for end in fds {
                syscall(nr::CLOSE, [end as usize, 0, 0, 0, 0, 0]);
            }
        }
    }
}

/// Prints `what N` and `exhausted`, and keeps everything until ended.
fn hold(what: &[u8], n: usize) -> i32 {
    say(what, n);
    print(b"\nexhausted\n");
    loop {
        sleep_ns(3_600_000_000_000);
    }
}

/// Prints `what N`.
fn say(what: &[u8], n: usize) {
    print(what);
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut v = n;
    loop {
        at -= 1;
        digits[at] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    print(b" ");
    print(&digits[at..]);
}

/// A connection to the echo server at the arguments' port and address, told
/// `what` and the tag.
fn tell(what: &[u8]) -> usize {
    let port = number(arg(2).unwrap_or(b"")) as u16;
    let mut to = [0u8; 16];
    to[0] = 2;
    to[2..4].copy_from_slice(&port.to_be_bytes());
    let ip = arg(3).unwrap_or(b"").split(|&b| b == b'.');
    for (byte, part) in to[4..8].iter_mut().zip(ip) {
        *byte = number(part) as u8;
    }
    let s = syscall(nr::SOCKET, [2, 1, 0, 0, 0, 0]);
    check(s >= 0, "socket");
    let s = s as usize;
    let r = syscall(nr::CONNECT, [s, to.as_ptr() as usize, 16, 0, 0, 0]);
    check(r == 0, "connect");
    let tag = arg(4).unwrap_or(b"");
    let mut text = [0u8; 32];
    text[..5].copy_from_slice(what);
    text[5..5 + tag.len()].copy_from_slice(tag);
    let n = 5 + tag.len();
    let r = syscall(nr::WRITE, [s, text.as_ptr() as usize, n, 0, 0, 0]);
    check(r == n as isize, "write");
    s
}

/// Opens 100 connections to the echo server, which keeps them, and closes
/// them.
fn closes() {
    let socks: [usize; 100] = core::array::from_fn(|_| tell(b"hold "));
    for s in socks {
        syscall(nr::CLOSE, [s, 0, 0, 0, 0, 0]);
    }
    print(b"closed\n");
}

/// Internet sockets of type `ty`, non-blocking.
fn sockets(ty: usize) -> [usize; 250] {
    const O_NONBLOCK: usize = 0o4000;
    core::array::from_fn(|_| {
        let s = syscall(nr::SOCKET, [2, ty | O_NONBLOCK, 0, 0, 0, 0]);
        check(s >= 0, "socket");
        s as usize
    })
}

/// Connects each of `socks`, or sends a byte on it, until the kernel has no
/// memory for one; returns how many it had memory for.
fn reach_out(socks: &[usize], stream: bool) -> usize {
    const EINPROGRESS: isize = -115;
    let to: [u8; 16] = [2, 0, 0, 9, 192, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    let to = to.as_ptr() as usize;
    for (i, &s) in socks.iter().enumerate() {
        let r = match stream {
            true => syscall(nr::CONNECT, [s, to, 16, 0, 0, 0]),
            false => syscall(nr::SENDTO, [s, b"!".as_ptr() as usize, 1, 0, to, 16]),
        };
        if r == ENOMEM {
            return i;
        }
        if r != if stream { EINPROGRESS } else { 1 } {
            hold(b"errno", -r as usize); // the host reads which
        }
    }
    socks.len()
}

/// Makes `n` empty queues of `kind` and fills them once the host says so;
/// returns the first error, or 0.
fn late(kind: &[u8], n: usize) -> isize {
    const O_NONBLOCK: usize = 0o4000;
    #[cfg(target_arch = "x86_64")]
    const SOCKETPAIR: usize = 53;
    #[cfg(target_arch = "aarch64")]
    const SOCKETPAIR: usize = 199;
    const PORT: u16 = 7000;
    let made = |r: isize| {
        check(r >= 0, "make a queue");
        r as usize
    };
    let mut ends = [0usize; 1024];
    let ends = &mut ends[..n];
    let listener = made(syscall(nr::SOCKET, [2, 1, 0, 0, 0, 0]));
    if kind == b"tcp" || kind == b"left" {
        made(tcp_listen_for(listener, PORT, 256));
    }
    if kind == b"left" {
        // Closed to tell the host that it is done.
        let open = made(syscall(nr::SOCKET, [2, 1, 0, 0, 0, 0]));
        print(b"made\n");
        wait_for(c"/go");
        let mut error = 0;
        for _ in 0..n {
            let s = made(syscall(nr::SOCKET, [2, 1, 0, 0, 0, 0]));
            made(tcp_connect(s, PORT));
            let e = fill_ends(&[s], kind, |_| loopback(PORT));
            error = if error == 0 { e } else { error };
            syscall(nr::CLOSE, [s, 0, 0, 0, 0, 0]);
        }
        syscall(nr::CLOSE, [open, 0, 0, 0, 0, 0]);
        return error;
    }
    let mut fds = [0i32; 2];
    let out = fds.as_mut_ptr() as usize;
    for (i, end) in ends.iter_mut().enumerate() {
        *end = match kind {
            b"pipes" => {
                made(syscall(nr::PIPE2, [out, O_NONBLOCK, 0, 0, 0, 0]));
                fds[1] as usize
            }
            b"pairs" | b"tcp" if i % 2 == 1 => fds[1] as usize,
            b"pairs" => {
                made(syscall(SOCKETPAIR, [1, 1, 0, out, 0, 0]));
                fds[0] as usize
            }
            b"tcp" => {
                let s = made(syscall(nr::SOCKET, [2, 1, 0, 0, 0, 0]));
                made(tcp_connect(s, PORT));
                fds[1] = made(syscall(nr::ACCEPT4, [listener, 0, 0, 0, 0, 0])) as i32;
                s
            }
            b"datagrams" => {
                let s = made(syscall(nr::SOCKET, [2, 2, 0, 0, 0, 0]));
                let at = loopback(PORT + i as u16);
                made(syscall(nr::BIND, [s, at.as_ptr() as usize, 16, 0, 0, 0]));
                s
            }
            _ => made(syscall(nr::SOCKET, [2, 1 | O_NONBLOCK, 0, 0, 0, 0])),
        };
    }
    say(b"made", n);
    print(b"\n");
    wait_for(c"/go");
    if kind == b"cards" {
        return if reach_out(ends, true) == n {
            0
        } else {
            -ENOMEM
        };
    }
    fill_ends(ends, kind, |i| loopback(PORT + i as u16))
}

/// Writes to each of `ends` until its queue is full or refused, a datagram
/// to the address `to` gives; returns the first error, or 0.
fn fill_ends(ends: &[usize], kind: &[u8], to: impl Fn(usize) -> [u8; 16]) -> isize {
    const MSG_DONTWAIT: usize = 0x40;
    const EAGAIN: isize = -11;
    let (at, len) = (CHUNK.as_ptr() as usize, CHUNK.len());
    let mut error = 0;
    for (i, &fd) in ends.iter().enumerate() {
        let to = to(i);
        // A datagram that does not fit is dropped: seven of 32 KiB do.
        for _ in 0..if kind == b"datagrams" { 7 } else { 8 } {
            let r = match kind {
                b"pipes" => syscall(nr::WRITE, [fd, at, len, 0, 0, 0]),
                b"datagrams" => {
                    let to = to.as_ptr() as usize;
                    syscall(nr::SENDTO, [fd, at, len / 2, MSG_DONTWAIT, to, 16])
                }
                _ => syscall(nr::SENDTO, [fd, at, len, MSG_DONTWAIT, 0, 0]),
            };
            if r < 0 {
                if r != EAGAIN && error == 0 {
                    error = -r;
                }
                break;
            }
        }
    }
    error
}

fn main() -> i32 {
    if arg(1) == Some(b"late") {
        let error = late(arg(2).unwrap_or(b""), arg(3).map_or(0, number));
        wait_for(c"/end");
        return error as i32;
    }
    if arg(1) == Some(b"keeps") {
        tell(b"keep ");
        print(b"keeps\n");
        sleep_ns(3_600_000_000_000);
    }
    if arg(1) == Some(b"closes") {
        closes();
        wait_for(c"/go");
    }
    if arg(1) == Some(b"wait") {
        wait_for(c"/go");
        if arg(2) == Some(b"quit") {
            return 0;
        }
    }
    if matches!(arg(1), Some(b"shares" | b"shared")) {
        let mib = |n| arg(n).map_or(0, number) << 20;
        let p = syscall(nr::MMAP, [0, mib(2), 3, 0x22, usize::MAX, 0]);
        check(p > 0, "mmap");
        touch(p as usize, mib(2));
        print(b"filled\n");
        wait_for(c"/go");
        touch(p as usize, mib(3));
        if arg(1) == Some(b"shared") {
            print(b"wrote\nexhausted\n");
            wait_for(c"/back");
            for at in (p as usize..p as usize + mib(2)).step_by(4096) {
                // SAFETY: inside the mapping, which `touch` wrote.
                check(
                    unsafe { (at as *const usize).read_volatile() } == at,
                    "read",
                );
            }
            print(b"read\n");
            let r = syscall(nr::MUNMAP, [p as usize, mib(2), 0, 0, 0, 0]);
            check(r == 0, "munmap");
            print(b"gone\n");
            sleep_ns(3_600_000_000_000);
        }
        return hold(b"wrote", mib(3) >> 20);
    }
    if arg(1) == Some(b"inherits") {
        let all = arg(2).map_or(0, number) << 20;
        for round in 0..arg(3).map_or(0, number) as u8 {
            let p = syscall(nr::MMAP, [0, all, 3, 0x22, usize::MAX, 0]);
            check(p > 0, "mmap");
            touch(p as usize, all);
            print(b"filled\n");
            let path = [b'/', b'0' + round, 0];
            let next = CStr::from_bytes_until_nul(&path).unwrap_or(c"/0");
            while !has(next) {
                if has(c"/end") {
                    return hold(b"took", take(usize::MAX));
                }
                sleep_ns(1_000_000);
            }
            let r = syscall(nr::MUNMAP, [p as usize, all, 0, 0, 0, 0]);
            check(r == 0, "munmap");
            print(b"dropped\n");
        }
        wait_for(c"/end");
        return hold(b"took", take(usize::MAX));
    }
    if arg(1) == Some(b"rewrites") {
        let fd = one_byte_file();
        for pass in 0..2 {
            for at in (0..arg(2).map_or(0, number) << 20).step_by(CHUNK.len()) {
                let n = [fd, CHUNK.as_ptr() as usize, CHUNK.len(), at, 0, 0];
                check(syscall(nr::PWRITE64, n) == CHUNK.len() as isize, "write");
            }
            if pass == 0 {
                print(b"filled\n");
                sleep_ns(3_600_000_000_000);
            }
        }
        return 0;
    }
    if arg(1) == Some(b"cycles") {
        wait_for(c"/go");
        cycles(arg(2).map_or(0, number), arg(3).map_or(0, number));
        print(b"cycled\n");
        sleep_ns(3_600_000_000_000);
    }
    if arg(1) == Some(b"trades") {
        let took = trades(arg(2).unwrap_or(b""), arg(3).map_or(0, number));
        return hold(b"took", took);
    }
    if arg(1) == Some(b"pipes") {
        return hold(b"pipes", pipes());
    }
    if arg(1) == Some(b"cache") {
        return hold(b"maps", cache());
    }
    if arg(1) == Some(b"holes") {
        return hold(b"files", holes());
    }
    if arg(1) == Some(b"copies") {
        return hold(b"copies", copies(1024, false));
    }
    if arg(1) == Some(b"recopies") {
        let held = take(6);
        copies(256, true);
        return hold(b"mapped", held + take(usize::MAX));
    }
    if arg(1) == Some(b"again") {
        const HALF: usize = 2 << 20;
        let fd = one_byte_file();
        let p = syscall(nr::MMAP, [0, 2 * HALF, 3, 0x22, usize::MAX, 0]);
        check(p > 0, "mmap");
        touch(p as usize, 2 * HALF);
        fill(fd);
        print(b"full\n");
        wait_for(c"/go");
        say(b"more", fill(fd) as usize >> 10);
        if arg(2) == Some(b"touch") {
            print(b"\n");
            wait_for(c"/touch");
            touch(p as usize, 2 * HALF);
            return hold(b"more", fill(fd) as usize >> 10);
        }
        let half = [p as usize + HALF, HALF, 0, 0, 0, 0];
        check(syscall(nr::MUNMAP, half) == 0, "munmap");
        let anew = [p as usize, HALF, 3, 0x32, usize::MAX, 0];
        check(syscall(nr::MMAP, anew) == p, "mmap in its place");
        return hold(b"\nmore", fill(fd) as usize >> 10);
    }
    let write = Some(&b"write"[..]);
    if arg(1) == write || arg(2) == write || arg(5) == write {
        write_file();
        print(b"exhausted\n");
        while arg(1) != write {
            sleep_ns(3_600_000_000_000);
        }
        yield_now();
        return 0;
    }
    let socks = match arg(1) {
        Some(b"connects") => Some((sockets(1), true)),
        Some(b"datagrams") => Some((sockets(2), false)),
        _ => None,
    };
    let file = (arg(1) == Some(b"file")).then(one_byte_file);
    let (mut mapped, mut last) = (0, 0);
    loop {
        // Read-only and private for the file: its pages are mapped at once.
        let p = match file {
            Some(fd) => syscall(nr::MMAP, [0, 1 << 20, 1, 0x02, fd, 0]),
            None => syscall(nr::MMAP, [0, 1 << 20, 3, 0x22, usize::MAX, 0]),
        };
        if p < 0 {
            check(p == ENOMEM, "mmap fails with ENOMEM");
            break;
        }
        if file.is_none() {
            touch(p as usize, 1 << 20);
        }
        (mapped, last) = (mapped + 1, p as usize);
    }
    let start = syscall(nr::BRK, [0; 6]) as usize;
    let mut end = start;
    loop {
        let want = end + (64 << 10);
        if syscall(nr::BRK, [want, 0, 0, 0, 0, 0]) as usize != want {
            break; // the break stays where it was
        }
        touch(end, 64 << 10);
        end = want;
    }
    if arg(1) == Some(b"hold") || socks.is_some() {
        // Then page by page: nothing is left over for the others.
        while syscall(nr::BRK, [end + 4096, 0, 0, 0, 0, 0]) as usize == end + 4096 {
            touch(end, 4096);
            end += 4096;
        }
    }
    check(mapped > 0, "some memory was given");
    if let Some((socks, stream)) = socks {
        // Room for a call's own bytes, which it asks for first (`ENOBUFS`),
        // but not for the buffers of the card.
        let given = syscall(nr::MUNMAP, [last, 32 << 10, 0, 0, 0, 0]);
        check(given == 0, "gives some back");
        return hold(b"reached", reach_out(&socks, stream));
    }
    print(b"exhausted\n");
    while matches!(arg(1), Some(b"hold" | b"closes")) || arg(2) == Some(b"hold") {
        sleep_ns(3_600_000_000_000);
    }
    yield_now();
    0
}

rhizo_cells::entry!(main);
