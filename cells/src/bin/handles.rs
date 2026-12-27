//! Cell handles (task 2.5 of `add-cell-hierarchy`, design D9 and D10):
//! the four ways a cell uses a handle the host gave it on another cell,
//! through `/run/rhizo/cell/<label>`.
//!
//! - `serve`: opens its `/run/rhizo/inbox`, accepts one channel and prints
//!   `peer P` (the label `getpeername` names), reads one message and prints
//!   `got M`, answers `pong`, then reads to end of file and prints
//!   `closed`;
//! - `client LABEL`: connects a `SOCK_SEQPACKET` socket to its handle
//!   `LABEL` (the message right), sends `ping` and prints `reply M`;
//! - `observe LABEL`: opens its handle for reading (the observe right),
//!   prints `observing`, then copies every message it reads to its output
//!   as it came (frames of the control protocol) until end of file, and
//!   prints `end`;
//! - `input LABEL TEXT`: opens its handle for writing (the input right),
//!   writes `TEXT` and a newline, and prints `sent`; with a last argument
//!   `late`, it prints `open` and waits before it writes, and waits after;
//! - `echo`: reads one line from its standard input and prints `echo
//!   LINE`;
//! - `echo beside`: the same, beside a thread that spins;
//! - `busy`: prints `busy`, then does what `echo` does without ever waiting
//!   for the line;
//! - `refused LABEL`: tries the three uses of its handle `LABEL` and prints
//!   `connect E observe E input E`, each the error number (0 for none).
//!
//! Across suspend, fork and load (task 2.6), each step after a line of
//! its standard input (`wait`), where the host suspends, forks or saves it:
//!
//! - `pair LABEL`: connects channel `a` to its handle `LABEL` and prints
//!   `a`, waits, connects `b` and prints `b`, waits, then reads one message
//!   on each and prints `a M` and `b M` (`eof` at end of file);
//! - `accept2`: accepts two channels on its inbox, prints `accepted`,
//!   waits, sends `meanwhile` on both (a refused send is no error), prints
//!   `sent`;
//! - `later LABEL`: waits, then does what `client LABEL` does;
//! - `agent`: sends `ping` on a channel to its handle `tool` and prints
//!   `first M` of the reply; opens a channel to its own handle `self`,
//!   accepts it on its inbox and queues `queued` on it; prints `ready`
//!   and waits; sends `again` on the first channel and prints `old M` of
//!   the reply, or `old eof` then `new M` of the reply to `new` on a new
//!   channel to `tool`; then reads its own channel's message and prints
//!   `inner M`;
//! - `sockets N`: opens `N` sockets, prints `open` and waits;
//! - `queued`: queues three messages on a channel to itself, prints `ready`,
//!   waits, then prints `inner M` of each and `inner eof`;
//! - `tool`: accepts a channel, answers one message `M` with `re:M`,
//!   accepts a second, answers one on it, then one more on the first, and
//!   prints `served`;
//! - `send LABEL`: opens a channel to its handle `LABEL`, sends `hi`,
//!   prints `sent`, waits, then prints `got M` of the message it reads;
//! - `fill LABEL`: opens a channel to its handle `LABEL`, sends as many
//!   messages and bytes as it holds, prints `sent` and waits;
//! - `answer`: accepts a channel on its inbox, prints `accepted`, waits,
//!   prints `got M` of the message it reads and answers `back`.
//!
//! Granted by the host while it runs (task 2.7):
//!
//! - `await PATH MODE ARGS...`: waits until `/run/rhizo/PATH` is there
//!   (looking every millisecond, at most a minute, then prints `timeout`
//!   and ends), then does what `MODE ARGS...` does;
//! - `talk LABEL`: sends `ping` on its channel endpoint `chan/LABEL`,
//!   prints `sent`, then `reply M` of the answer, then `then eof` once the
//!   channel ends (`then M` if a message comes instead);
//! - `reply LABEL`: reads a message on its endpoint `chan/LABEL`, prints
//!   `got M`, answers `pong`, then prints `then eof` once the channel ends.
//!
//! Hostile (task 2.8), each result an error number (0 for none) or a
//! count:
//!
//! - `leak`: sends on `chan/leak` the numbers of three descriptors of its
//!   endpoint `chan/link`, one byte each, sends `mine` on `chan/link` and
//!   prints `reply M` of the answer, then waits for a message on
//!   `chan/leak` and prints `forger M`;
//! - `forge G...`: on its endpoint `chan/leak`, prints `open N...` (the
//!   descriptors it has), then reads the numbers `leak` sent and prints
//!   `fd N write R read R pass R` for each (`fd N own` if it is one of its
//!   own), `grant G cell R chan R connect R` for each `G` (grant numbers
//!   it was told), `create R mkdir R rename R` for entries it makes up,
//!   and sends `done`;
//! - `give CARRY LABEL`: sends a descriptor of `chan/LABEL` on
//!   `chan/CARRY`, then tries `LABEL` itself, and prints `give R read R
//!   pass R`; reads the handle sent back and prints `back K read R`;
//!   waits;
//! - `take CARRY`: takes a handle on `chan/CARRY` and prints `took K read
//!   R pass R write R back R`, the last sending it back; waits;
//! - `smuggle CARRY [ADDR]`: tries to send on `chan/CARRY` each kind of
//!   descriptor that is no handle (a connection to `ADDR` through the card
//!   too), then an endpoint with a socket, prints `KIND R` for each, then
//!   sends `end` with no handle and waits;
//! - `count CARRY`: prints `M fds K flags F` for each message on
//!   `chan/CARRY` until `end` (or `eof` at end of file);
//! - `pass CARRY LABEL N`: sends a descriptor of `chan/LABEL` on
//!   `chan/CARRY` `N` times, prints `pass R...`, then does `after LABEL`;
//! - `hold CARRY`: takes a handle on `chan/CARRY` and prints `took K`,
//!   waits, then prints `held read R write R` on it, then `later K read
//!   R` for the next message's handle (`later 0` if it has none);
//! - `full LABEL N`: opens `N` channels to its handle `LABEL`, prints
//!   `made N`, waits, sends 64 KiB messages on each until refused, prints
//!   `full E` (the last refusal but "queue full", 0 for none) and sleeps;
//! - `leaves LABEL CARRY N`: opens `N` channels to its handle `LABEL`, sends
//!   its end of each on `chan/CARRY`, then ends;
//! - `fills CARRY N`: accepts `N` channels on its inbox and takes the other
//!   end of each on `chan/CARRY`, then does as `full` with all it has;
//! - `after LABEL`: waits, then prints `after read R write R` on
//!   `chan/LABEL` (a read that would wait is `-11`).
//!
//! Benchmarks (task 2.9), each sleeping until the host wakes it, then
//! ending with 0 and printing nothing:
//!
//! - `rtt LABEL N`: sends a 64-byte message on `chan/LABEL` and reads its
//!   echo, `N` times (`cell.channel_rtt_us`);
//! - `hand CARRY LABEL N`: sends a 64-byte message carrying a descriptor
//!   of `chan/LABEL` on `chan/CARRY` and reads the answer, `N` times
//!   (`cell.handle_pass_us`).
//!
//! and, at once, until the channel ends:
//!
//! - `echoes LABEL`: answers each message on `chan/LABEL` with its bytes;
//! - `takes CARRY`: takes the handle of each message on `chan/CARRY`,
//!   closes it and answers with the message's bytes;
//! - `passes CARRY LABEL N`: sends a descriptor of `chan/LABEL` on
//!   `chan/CARRY` `N` times, prints `passed` and sleeps;
//! - `keeps CARRY N`: takes the handles of `N` messages on `chan/CARRY`,
//!   keeps them, prints `kept` and sleeps (`cell.revoke_us` revokes what
//!   they derive from).
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use core::sync::atomic::AtomicU32;
use rhizo_cells::{
    arg, check, local_port, loopback, nr, number, print, sleep_ns, spawn_thread, syscall,
    tcp_connect, tcp_listen, tcp_socket,
};

#[cfg(target_arch = "aarch64")]
const GETPEERNAME: usize = 205;
#[cfg(target_arch = "x86_64")]
const GETPEERNAME: usize = 52;

const AT_FDCWD: usize = -100isize as usize;
const AF_UNIX: usize = 1;
const SOCK_SEQPACKET: usize = 5;
const O_WRONLY: usize = 1;
const O_RDWR: usize = 2;
#[cfg(target_arch = "aarch64")]
const FACCESSAT: usize = 48;
#[cfg(target_arch = "x86_64")]
const FACCESSAT: usize = 269;
#[cfg(target_arch = "aarch64")]
mod more {
    pub const RECVFROM: usize = 207;
    pub const SENDMSG: usize = 211;
    pub const RECVMSG: usize = 212;
    pub const MKDIRAT: usize = 34;
    pub const RENAMEAT: usize = 38;
    pub const EVENTFD2: usize = 19;
}
#[cfg(target_arch = "x86_64")]
mod more {
    pub const RECVFROM: usize = 45;
    pub const SENDMSG: usize = 46;
    pub const RECVMSG: usize = 47;
    pub const MKDIRAT: usize = 258;
    pub const RENAMEAT: usize = 264;
    pub const EVENTFD2: usize = 290;
}
use more::*;
const O_CREAT: usize = 0o100;
const F_GETFD: usize = 1;
const MSG_DONTWAIT: usize = 0x40;

/// `/run/rhizo/<rest>` and a NUL, in `buf`.
fn rhizo_path<'a>(buf: &'a mut [u8; 128], rest: &[&[u8]]) -> &'a [u8] {
    let mut at = 0;
    for part in [&b"/run/rhizo/"[..]].iter().chain(rest) {
        buf[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    buf[at] = 0;
    &buf[..=at]
}

fn open(path: &[u8], flags: usize) -> isize {
    syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, flags, 0, 0, 0],
    )
}

fn read(fd: usize, buf: &mut [u8]) -> isize {
    syscall(
        nr::READ,
        [fd, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    )
}

fn write(fd: usize, bytes: &[u8]) -> isize {
    syscall(
        nr::WRITE,
        [fd, bytes.as_ptr() as usize, bytes.len(), 0, 0, 0],
    )
}

/// Prints `what`, then `n` in decimal (with its sign) and a separator.
fn print_number(what: &[u8], n: isize, end: &[u8]) {
    print(what);
    let mut digits = [0u8; 21];
    let mut at = digits.len();
    let mut v = n.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if n < 0 {
        at -= 1;
        digits[at] = b'-';
    }
    print(&digits[at..]);
    print(end);
}

/// A sequenced-packet socket connected to handle `label`, or the error.
fn connect(label: &[u8]) -> isize {
    let s = syscall(nr::SOCKET, [AF_UNIX, SOCK_SEQPACKET, 0, 0, 0, 0]);
    check(s >= 0, "socket");
    let mut addr = [0u8; 110];
    addr[0] = AF_UNIX as u8;
    let mut path = [0u8; 128];
    let p = rhizo_path(&mut path, &[b"cell/", label]);
    addr[2..2 + p.len()].copy_from_slice(p);
    let r = syscall(
        nr::CONNECT,
        [s as usize, addr.as_ptr() as usize, 2 + p.len(), 0, 0, 0],
    );
    if r < 0 { r } else { s }
}

/// Handle `label` opened with `flags`.
fn open_handle(label: &[u8], flags: usize) -> isize {
    let mut path = [0u8; 128];
    open(rhizo_path(&mut path, &[b"cell/", label]), flags)
}

fn serve() {
    let mut path = [0u8; 128];
    let inbox = open(rhizo_path(&mut path, &[b"inbox"]), O_RDWR);
    check(inbox >= 0, "open the inbox");
    let ch = syscall(nr::ACCEPT4, [inbox as usize, 0, 0, 0, 0, 0]);
    check(ch >= 0, "accept a channel");
    let mut addr = [0u8; 112];
    let mut len: u32 = 110;
    let r = syscall(
        GETPEERNAME,
        [
            ch as usize,
            addr.as_mut_ptr() as usize,
            &mut len as *mut u32 as usize,
            0,
            0,
            0,
        ],
    );
    check(r == 0 && len > 2, "getpeername");
    print(b"peer ");
    print(&addr[2..len as usize - 1]);
    print(b"\n");
    let mut buf = [0u8; 64];
    let n = read(ch as usize, &mut buf);
    check(n > 0, "a message");
    print(b"got ");
    print(&buf[..n as usize]);
    print(b"\n");
    check(write(ch as usize, b"pong") == 4, "answer");
    check(read(ch as usize, &mut buf) == 0, "end of file");
    print(b"closed\n");
}

fn client(label: &[u8]) {
    let s = connect(label);
    if s < 0 {
        print_number(b"connect ", s, b"\n");
        return;
    }
    check(write(s as usize, b"ping") == 4, "send");
    let mut buf = [0u8; 64];
    let n = read(s as usize, &mut buf);
    check(n > 0, "a reply");
    print(b"reply ");
    print(&buf[..n as usize]);
    print(b"\n");
}

fn observe(label: &[u8]) {
    let fd = open_handle(label, 0);
    if fd < 0 {
        print_number(b"observe ", fd, b"\n");
        return;
    }
    print(b"observing\n");
    let mut buf = [0u8; 1024];
    loop {
        let n = read(fd as usize, &mut buf);
        check(n >= 0, "read the stream");
        if n == 0 {
            break;
        }
        print(&buf[..n as usize]);
    }
    print(b"end\n");
}

fn input(label: &[u8], text: &[u8], late: bool) {
    let fd = open_handle(label, O_WRONLY);
    if fd < 0 {
        print_number(b"input ", fd, b"\n");
        return;
    }
    // One line, one message: the cell may read before a second one comes.
    let mut line = [0u8; 64];
    let n = text.len().min(line.len() - 1);
    line[..n].copy_from_slice(&text[..n]);
    line[n] = b'\n';
    if late {
        print(b"open\n");
        wait();
    }
    check(
        write(fd as usize, &line[..n + 1]) == n as isize + 1,
        "write",
    );
    print(b"sent\n");
    if late {
        wait();
    }
}

fn echo() {
    let mut buf = [0u8; 256];
    let n = read(0, &mut buf);
    check(n > 0, "a line");
    print(b"echo ");
    print(&buf[..n as usize]);
}

/// Starts a thread that spins for ever.
fn spin_beside() {
    const STACK: usize = 16 << 10;
    static TID: AtomicU32 = AtomicU32::new(0);
    extern "C" fn spin(_: usize) -> usize {
        loop {
            core::hint::spin_loop();
        }
    }
    let stack = syscall(nr::MMAP, [0, STACK, 3, 0x22, usize::MAX, 0]);
    check(stack > 0, "mmap");
    let tid = spawn_thread(spin, 0, stack as usize + STACK, 0, &TID);
    check(tid > 0, "clone");
}

fn busy() {
    const F_SETFL: usize = 4;
    const O_NONBLOCK: usize = 0x800;
    let set = syscall(nr::FCNTL, [0, F_SETFL, O_NONBLOCK, 0, 0, 0]);
    check(set == 0, "standard input that never blocks");
    print(b"busy\n");
    let mut buf = [0u8; 256];
    let n = loop {
        let n = read(0, &mut buf);
        if n != -11 {
            break n;
        }
    };
    check(n > 0, "a line");
    print(b"echo ");
    print(&buf[..n as usize]);
}

fn refused(label: &[u8]) {
    let c = connect(label);
    let o = open_handle(label, 0);
    let i = open_handle(label, O_WRONLY);
    let err = |r: isize| if r < 0 { r } else { 0 };
    print_number(b"connect ", err(c), b" ");
    print_number(b"observe ", err(o), b" ");
    print_number(b"input ", err(i), b"\n");
}

/// Reads one line of standard input: the host's go-ahead.
fn wait() {
    let mut buf = [0u8; 16];
    check(read(0, &mut buf) > 0, "a line");
}

/// Accepts a channel on the inbox.
fn accept() -> usize {
    let mut path = [0u8; 128];
    let inbox = open(rhizo_path(&mut path, &[b"inbox"]), O_RDWR);
    check(inbox >= 0, "open the inbox");
    let ch = syscall(nr::ACCEPT4, [inbox as usize, 0, 0, 0, 0, 0]);
    check(ch >= 0, "accept a channel");
    syscall(nr::CLOSE, [inbox as usize, 0, 0, 0, 0, 0]);
    ch as usize
}

/// Reads one message on `fd` and prints `what M` (`what eof` at end of
/// file); returns its length.
fn show(fd: usize, what: &[u8], buf: &mut [u8; 64]) -> usize {
    let n = read(fd, buf);
    check(n >= 0, "read a message");
    print(what);
    print(if n == 0 {
        &b"eof"[..]
    } else {
        &buf[..n as usize]
    });
    print(b"\n");
    n as usize
}

/// Answers one message `M` on `fd` with `re:M`.
fn answer_once(fd: usize) {
    let mut buf = [0u8; 64];
    let n = read(fd, &mut buf[3..]);
    check(n > 0, "a message to answer");
    buf[..3].copy_from_slice(b"re:");
    check(write(fd, &buf[..3 + n as usize]) == 3 + n, "answer");
}

fn pair(label: &[u8]) {
    let a = connect(label);
    check(a >= 0, "connect a");
    print(b"a\n");
    wait();
    let b = connect(label);
    check(b >= 0, "connect b");
    print(b"b\n");
    wait();
    let mut buf = [0u8; 64];
    show(a as usize, b"a ", &mut buf);
    show(b as usize, b"b ", &mut buf);
}

fn accept2() {
    let (a, b) = (accept(), accept());
    print(b"accepted\n");
    wait();
    for ch in [a, b] {
        write(ch, b"meanwhile");
    }
    print(b"sent\n");
}

fn full(label: &[u8], n: usize) {
    let mut fds = [0usize; 64];
    for fd in &mut fds[..n] {
        let s = connect(label);
        check(s >= 0, "a channel");
        *fd = s as usize;
    }
    print_number(b"made ", n as isize, b"\n");
    fill_all(&fds[..n]);
}

fn leaves(label: &[u8], carry: &[u8], n: usize) {
    let ch = endpoint(carry);
    for _ in 0..n {
        let s = connect(label);
        check(s >= 0, "a channel");
        check(send_fds(ch, b"end", &[s as u32]) == 3, "send its end");
        syscall(nr::CLOSE, [s as usize, 0, 0, 0, 0, 0]);
    }
}

fn fills(carry: &[u8], n: usize) {
    let ch = endpoint(carry);
    let mut fds = [0usize; 128];
    let mut buf = [0u8; 8];
    for pair in fds[..2 * n].chunks_exact_mut(2) {
        pair[0] = accept();
        let (r, got, k, _) = recv_fds(ch, &mut buf, 0);
        check(r > 0 && k == 1, "the other end");
        pair[1] = got[0] as usize;
    }
    print_number(b"made ", n as isize, b"\n");
    fill_all(&fds[..2 * n]);
}

/// Waits, then sends 64 KiB messages on each of `fds` until refused, says
/// how the last refusal but "queue full" reads, and sleeps.
fn fill_all(fds: &[usize]) {
    static MESSAGE: [u8; 64 << 10] = [0; 64 << 10];
    const EAGAIN: isize = -11;
    wait();
    let mut last = 0;
    for &fd in fds {
        let (at, len) = (MESSAGE.as_ptr() as usize, MESSAGE.len());
        let mut r = 0;
        while r >= 0 {
            r = syscall(nr::SENDTO, [fd, at, len, MSG_DONTWAIT, 0, 0]);
        }
        if r != EAGAIN {
            last = r;
        }
    }
    print_number(b"full ", last, b"\n");
    sleep_ns(3_600_000_000_000);
}

fn agent() {
    let tool = connect(b"tool");
    check(tool >= 0, "connect the tool");
    let mut buf = [0u8; 64];
    check(write(tool as usize, b"ping") == 4, "send");
    show(tool as usize, b"first ", &mut buf);
    let me = connect(b"self");
    check(me >= 0, "connect itself");
    let inner = accept();
    check(write(me as usize, b"queued") == 6, "queue");
    print(b"ready\n");
    wait();
    write(tool as usize, b"again");
    if show(tool as usize, b"old ", &mut buf) == 0 {
        let new = connect(b"tool");
        check(new >= 0, "connect the tool again");
        check(write(new as usize, b"new") == 3, "send");
        show(new as usize, b"new ", &mut buf);
    }
    show(inner, b"inner ", &mut buf);
}

/// Its own channel, three messages on it, read after a line.
fn queued() {
    let me = connect(b"self");
    check(me >= 0, "connect itself");
    let inner = accept();
    for m in [&b"one"[..], b"two", b"three"] {
        check(write(me as usize, m) == m.len() as isize, "queue");
    }
    print(b"ready\n");
    wait();
    syscall(nr::CLOSE, [me as usize, 0, 0, 0, 0, 0]);
    while show(inner, b"inner ", &mut [0u8; 64]) != 0 {}
}

fn tool() {
    let first = accept();
    answer_once(first);
    let second = accept();
    answer_once(second);
    answer_once(first);
    print(b"served\n");
}

fn send(label: &[u8]) {
    let ch = connect(label);
    check(ch >= 0, "connect");
    check(write(ch as usize, b"hi") == 2, "send");
    print(b"sent\n");
    wait();
    let mut buf = [0u8; 64];
    show(ch as usize, b"got ", &mut buf);
}

fn fill(label: &[u8]) {
    let ch = connect(label);
    check(ch >= 0, "connect");
    for _ in 0..64 {
        check(write(ch as usize, &[7; 4096]) == 4096, "send");
    }
    print(b"sent\n");
    wait();
}

fn answer() {
    let ch = accept();
    print(b"accepted\n");
    wait();
    let mut buf = [0u8; 64];
    show(ch, b"got ", &mut buf);
    check(write(ch, b"back") == 4, "answer");
}

/// Waits until `/run/rhizo/<rest>` is there: whether it came within a
/// minute.
fn wait_for(rest: &[u8]) -> bool {
    let mut path = [0u8; 128];
    let p = rhizo_path(&mut path, &[rest]);
    let ms: [usize; 2] = [0, 1_000_000];
    for _ in 0..60_000 {
        if syscall(FACCESSAT, [AT_FDCWD, p.as_ptr() as usize, 0, 0, 0, 0]) == 0 {
            return true;
        }
        syscall(nr::NANOSLEEP, [ms.as_ptr() as usize, 0, 0, 0, 0, 0]);
    }
    false
}

/// Its channel endpoint `chan/<label>`, opened.
fn endpoint(label: &[u8]) -> usize {
    let mut path = [0u8; 128];
    let fd = open(rhizo_path(&mut path, &[b"chan/", label]), O_RDWR);
    check(fd >= 0, "open the endpoint");
    fd as usize
}

fn talk(label: &[u8]) {
    let ch = endpoint(label);
    check(write(ch, b"ping") == 4, "send");
    print(b"sent\n");
    let mut buf = [0u8; 64];
    check(show(ch, b"reply ", &mut buf) > 0, "a reply");
    show(ch, b"then ", &mut buf);
}

fn reply(label: &[u8]) {
    let ch = endpoint(label);
    let mut buf = [0u8; 64];
    check(show(ch, b"got ", &mut buf) > 0, "a message");
    check(write(ch, b"pong") == 4, "answer");
    show(ch, b"then ", &mut buf);
}

/// Sends `bytes` on `fd`, one message carrying the descriptors `fds` as
/// `SCM_RIGHTS`.
fn send_fds(fd: usize, bytes: &[u8], fds: &[u32]) -> isize {
    let iov = [bytes.as_ptr() as usize, bytes.len()];
    let mut control = [0u8; 16 + 4 * 16];
    let len = 16 + 4 * fds.len();
    control[..8].copy_from_slice(&(len as u64).to_le_bytes());
    control[8..12].copy_from_slice(&1u32.to_le_bytes()); // SOL_SOCKET
    control[12..16].copy_from_slice(&1u32.to_le_bytes()); // SCM_RIGHTS
    for (i, f) in fds.iter().enumerate() {
        control[16 + 4 * i..20 + 4 * i].copy_from_slice(&f.to_le_bytes());
    }
    let msg: [usize; 7] = [
        0,
        0,
        iov.as_ptr() as usize,
        1,
        control.as_ptr() as usize,
        if fds.is_empty() { 0 } else { len },
        0,
    ];
    syscall(SENDMSG, [fd, msg.as_ptr() as usize, 0, 0, 0, 0])
}

/// One message on `fd` (with `flags`) into `buf`, with room for four
/// handles: its length or the error, the descriptors it brought, how
/// many, and its `msg_flags`.
fn recv_fds(fd: usize, buf: &mut [u8], flags: usize) -> (isize, [u32; 4], usize, u32) {
    let iov = [buf.as_mut_ptr() as usize, buf.len()];
    let mut control = [0u8; 16 + 4 * 4];
    let mut msg: [usize; 7] = [
        0,
        0,
        iov.as_ptr() as usize,
        1,
        control.as_mut_ptr() as usize,
        control.len(),
        0,
    ];
    let n = syscall(RECVMSG, [fd, msg.as_mut_ptr() as usize, flags, 0, 0, 0]);
    let mut fds = [0u32; 4];
    let mut k = 0;
    // `msg_controllen` counts the padding; `cmsg_len` the descriptors.
    let len = u64::from_le_bytes(control[..8].try_into().unwrap_or_default()) as usize;
    if n >= 0 && msg[5] >= 16 && len >= 16 {
        k = ((len - 16) / 4).min(4);
        for (i, f) in fds.iter_mut().enumerate().take(k) {
            *f = u32::from_le_bytes(
                control[16 + 4 * i..20 + 4 * i]
                    .try_into()
                    .unwrap_or_default(),
            );
        }
    }
    (n, fds, k, msg[6] as u32)
}

/// A read of `fd` that does not wait: its length, 0 at end of file, or
/// the error (`-11` if it would wait).
fn read_now(fd: usize) -> isize {
    let mut buf = [0u8; 64];
    syscall(
        RECVFROM,
        [fd, buf.as_mut_ptr() as usize, buf.len(), MSG_DONTWAIT, 0, 0],
    )
}

/// What a call returned, as printed: the error, or 0.
fn err(r: isize) -> isize {
    r.min(0)
}

fn is_open(fd: usize) -> bool {
    syscall(nr::FCNTL, [fd, F_GETFD, 0, 0, 0, 0]) >= 0
}

fn leak() {
    let ch = endpoint(b"leak");
    let links = [endpoint(b"link"), endpoint(b"link"), endpoint(b"link")];
    let numbers = links.map(|f| f as u8);
    check(write(ch, &numbers) == 3, "send the numbers");
    check(write(links[0], b"mine") == 4, "send");
    let mut buf = [0u8; 64];
    show(links[0], b"reply ", &mut buf);
    show(ch, b"forger ", &mut buf);
}

fn forge(mut at: usize) {
    let ch = endpoint(b"leak");
    print(b"open");
    for fd in 0..1024 {
        if is_open(fd) {
            print_number(b" ", fd as isize, b"");
        }
    }
    print(b"\n");
    let mut numbers = [0u8; 16];
    let n = read(ch, &mut numbers);
    check(n > 0, "the numbers");
    for &fd in &numbers[..n as usize] {
        let fd = fd as usize;
        print_number(b"fd ", fd as isize, b"");
        if is_open(fd) {
            print(b" own\n");
            continue;
        }
        let mut buf = [0u8; 8];
        print_number(b" write ", err(write(fd, b"forged")), b"");
        print_number(b" read ", err(read(fd, &mut buf)), b"");
        print_number(b" pass ", err(send_fds(ch, b"x", &[fd as u32])), b"\n");
    }
    while let Some(g) = arg(at) {
        at += 1;
        let mut path = [0u8; 128];
        print(b"grant ");
        print(g);
        print_number(b" cell ", err(open_handle(g, 0)), b"");
        print_number(
            b" chan ",
            err(open(rhizo_path(&mut path, &[b"chan/", g]), O_RDWR)),
            b"",
        );
        print_number(b" connect ", err(connect(g)), b"\n");
    }
    let mut path = [0u8; 128];
    let create = open(rhizo_path(&mut path, &[b"chan/forged"]), O_RDWR | O_CREAT);
    let mut path = [0u8; 128];
    let p = rhizo_path(&mut path, &[b"cell"]);
    let mkdir = syscall(MKDIRAT, [AT_FDCWD, p.as_ptr() as usize, 0o755, 0, 0, 0]);
    let (mut from, mut to) = ([0u8; 128], [0u8; 128]);
    let from = rhizo_path(&mut from, &[b"chan/leak"]);
    let to = rhizo_path(&mut to, &[b"chan/link"]);
    let rename = syscall(
        RENAMEAT,
        [
            AT_FDCWD,
            from.as_ptr() as usize,
            AT_FDCWD,
            to.as_ptr() as usize,
            0,
            0,
        ],
    );
    print_number(b"create ", err(create), b"");
    print_number(b" mkdir ", err(mkdir), b"");
    print_number(b" rename ", err(rename), b"\n");
    check(write(ch, b"done") == 4, "done");
}

fn give(carry: &[u8], label: &[u8]) {
    let ch = endpoint(carry);
    let fd = endpoint(label);
    print_number(b"give ", send_fds(ch, b"take", &[fd as u32]), b"");
    print_number(b" read ", err(read_now(fd)), b"");
    print_number(b" pass ", err(send_fds(fd, b"x", &[ch as u32])), b"\n");
    let mut buf = [0u8; 64];
    let (n, fds, k, _) = recv_fds(ch, &mut buf, 0);
    check(n > 0, "a message back");
    print_number(b"back ", k as isize, b"");
    if k > 0 {
        print_number(b" read ", err(read_now(fds[0] as usize)), b"");
    }
    print(b"\n");
    wait();
}

fn take(carry: &[u8]) {
    let ch = endpoint(carry);
    let mut buf = [0u8; 64];
    let (n, fds, k, _) = recv_fds(ch, &mut buf, 0);
    check(n > 0 && k == 1, "a handle");
    let fd = fds[0] as usize;
    print_number(b"took ", k as isize, b"");
    print_number(b" read ", err(read_now(fd)), b"");
    print_number(b" pass ", err(send_fds(fd, b"x", &[ch as u32])), b"");
    print_number(b" write ", write(fd, b"x"), b"");
    print_number(b" back ", send_fds(ch, b"back", &[fd as u32]), b"\n");
    wait();
}

/// Tries to send `fd`, which is no handle, on `ch`, and prints `what R`.
fn try_send(ch: usize, what: &[u8], fd: isize) {
    check(fd >= 0, "a descriptor to send");
    print(what);
    print_number(b" ", err(send_fds(ch, b"x", &[fd as u32])), b"\n");
}

fn smuggle(carry: &[u8], outside: Option<&[u8]>) {
    let ch = endpoint(carry);
    let listener = tcp_socket(0);
    check(tcp_listen(listener as usize, 0) == 0, "listen");
    let port = local_port(listener as usize);
    let client = tcp_socket(0);
    check(tcp_connect(client as usize, port) == 0, "connect");
    let accepted = syscall(nr::ACCEPT4, [listener as usize, 0, 0, 0, 0, 0]);
    let udp = syscall(nr::SOCKET, [2, 2, 0, 0, 0, 0]);
    let mut pipe = [0i32; 2];
    syscall(nr::PIPE2, [pipe.as_mut_ptr() as usize, 0, 0, 0, 0, 0]);
    let file = open(b"/smuggled\0", O_RDWR | O_CREAT);
    let epoll = syscall(nr::EPOLL_CREATE1, [0; 6]);
    let event = syscall(EVENTFD2, [0; 6]);
    let mut path = [0u8; 128];
    let inbox = open(rhizo_path(&mut path, &[b"inbox"]), O_RDWR);
    let mut path = [0u8; 128];
    let generation = open(rhizo_path(&mut path, &[b"generation"]), 0);
    let unix = syscall(nr::SOCKET, [AF_UNIX, SOCK_SEQPACKET, 0, 0, 0, 0]);
    for (what, fd) in [
        (&b"tcp"[..], client),
        (b"listener", listener),
        (b"accepted", accepted),
        (b"udp", udp),
        (b"pipe", pipe[0] as isize),
        (b"file", file),
        (b"epoll", epoll),
        (b"eventfd", event),
        (b"inbox", inbox),
        (b"generation", generation),
        (b"unconnected", unix),
    ] {
        try_send(ch, what, fd);
    }
    if let Some(to) = outside {
        let s = tcp_socket(0);
        let addr = address(to);
        let r = syscall(
            nr::CONNECT,
            [s as usize, addr.as_ptr() as usize, 16, 0, 0, 0],
        );
        check(r == 0, "connect outside");
        try_send(ch, b"outside", s);
    }
    // A handle with a socket: neither goes.
    let other = endpoint(carry);
    print_number(
        b"mixed ",
        err(send_fds(ch, b"x", &[other as u32, client as u32])),
        b"\n",
    );
    check(write(ch, b"end") == 3, "end");
    wait();
}

/// A `sockaddr_in` for `ADDR:PORT`, as written in `text`.
fn address(text: &[u8]) -> [u8; 16] {
    let mut parts = text.splitn(2, |&b| b == b':');
    let (ip, port) = (parts.next().unwrap_or_default(), parts.next());
    let mut addr = loopback(port.map_or(0, number) as u16);
    for (o, part) in addr[4..8].iter_mut().zip(ip.split(|&b| b == b'.')) {
        *o = number(part) as u8;
    }
    addr
}

fn count(carry: &[u8]) {
    let ch = endpoint(carry);
    let mut buf = [0u8; 64];
    loop {
        let (n, _, k, flags) = recv_fds(ch, &mut buf, 0);
        check(n >= 0, "a message");
        if n == 0 {
            print(b"eof\n");
            return;
        }
        print(&buf[..n as usize]);
        print_number(b" fds ", k as isize, b"");
        print_number(b" flags ", flags as isize, b"\n");
        if &buf[..n as usize] == b"end" {
            return;
        }
    }
}

fn pass(carry: &[u8], label: &[u8], times: usize) {
    let ch = endpoint(carry);
    let fd = endpoint(label);
    print(b"pass");
    for _ in 0..times {
        print_number(b" ", err(send_fds(ch, b"pass", &[fd as u32])), b"");
    }
    print(b"\n");
    after(fd);
}

fn hold(carry: &[u8]) {
    let ch = endpoint(carry);
    let mut buf = [0u8; 64];
    let (n, fds, k, _) = recv_fds(ch, &mut buf, 0);
    check(n > 0 && k == 1, "a handle");
    print_number(b"took ", k as isize, b"\n");
    wait();
    let fd = fds[0] as usize;
    print_number(b"held read ", err(read_now(fd)), b"");
    print_number(b" write ", write(fd, b"x"), b"\n");
    let (n, fds, k, _) = recv_fds(ch, &mut buf, MSG_DONTWAIT);
    print_number(b"later ", if n < 0 { n } else { k as isize }, b"");
    if k > 0 {
        print_number(b" read ", err(read_now(fds[0] as usize)), b"");
    }
    print(b"\n");
}

/// Waits, then reads `fd` without waiting and writes it.
fn after(fd: usize) {
    wait();
    print_number(b"after read ", err(read_now(fd)), b"");
    print_number(b" write ", write(fd, b"x"), b"\n");
}

/// A 64-byte message (`cell.channel_rtt_us`).
const MESSAGE: [u8; 64] = [b'm'; 64];

/// Sleeps until the host wakes it (an hour at most).
fn until_woken() {
    sleep_ns(3_600_000_000_000);
}

fn rtt(label: &[u8], n: usize) {
    let ch = endpoint(label);
    until_woken();
    let mut buf = [0u8; 64];
    for _ in 0..n {
        check(write(ch, &MESSAGE) == 64, "send");
        check(read(ch, &mut buf) == 64 && buf == MESSAGE, "its echo");
    }
}

fn echoes(label: &[u8]) {
    let ch = endpoint(label);
    let mut buf = [0u8; 64];
    loop {
        let n = read(ch, &mut buf);
        check(n >= 0, "a message");
        if n == 0 {
            return;
        }
        check(write(ch, &buf[..n as usize]) == n, "its echo");
    }
}

fn hand(carry: &[u8], label: &[u8], n: usize) {
    let (ch, fd) = (endpoint(carry), endpoint(label));
    until_woken();
    let mut buf = [0u8; 64];
    for _ in 0..n {
        check(send_fds(ch, &MESSAGE, &[fd as u32]) == 64, "send a handle");
        check(read(ch, &mut buf) == 64, "the answer");
    }
}

fn takes(carry: &[u8]) {
    let ch = endpoint(carry);
    let mut buf = [0u8; 64];
    loop {
        let (n, fds, k, _) = recv_fds(ch, &mut buf, 0);
        check(n >= 0, "a message");
        if n == 0 {
            return;
        }
        check(k == 1, "a handle");
        syscall(nr::CLOSE, [fds[0] as usize, 0, 0, 0, 0, 0]);
        check(write(ch, &buf[..n as usize]) == n, "answer");
    }
}

fn passes(carry: &[u8], label: &[u8], n: usize) {
    let (ch, fd) = (endpoint(carry), endpoint(label));
    for _ in 0..n {
        check(send_fds(ch, b"pass", &[fd as u32]) == 4, "send a handle");
    }
    print(b"passed\n");
    until_woken();
}

fn keeps(carry: &[u8], n: usize) {
    let ch = endpoint(carry);
    let mut buf = [0u8; 64];
    for _ in 0..n {
        let (r, _, k, _) = recv_fds(ch, &mut buf, 0);
        check(r > 0 && k == 1, "a handle");
    }
    print(b"kept\n");
    until_woken();
}

fn main() -> i32 {
    match arg(1) {
        Some(b"await") => match arg(2) {
            Some(path) if wait_for(path) => run(3),
            Some(_) => {
                print(b"timeout\n");
                0
            }
            None => 2,
        },
        _ => run(1),
    }
}

/// Does what the mode in argument `at` and those after it say.
fn run(at: usize) -> i32 {
    let label = arg(at + 1).unwrap_or(b"");
    match arg(at) {
        Some(b"serve") => serve(),
        Some(b"client") => client(label),
        Some(b"observe") => observe(label),
        Some(b"input") => input(label, arg(at + 2).unwrap_or(b""), arg(at + 3).is_some()),
        Some(b"echo") => {
            if label == b"beside" {
                spin_beside();
            }
            echo()
        }
        Some(b"busy") => busy(),
        Some(b"refused") => refused(label),
        Some(b"pair") => pair(label),
        Some(b"accept2") => accept2(),
        Some(b"later") => {
            wait();
            client(label)
        }
        Some(b"full") => full(label, number(arg(at + 2).unwrap_or(b"")) as usize),
        Some(b"leaves") => leaves(
            label,
            arg(at + 2).unwrap_or(b""),
            number(arg(at + 3).unwrap_or(b"")) as usize,
        ),
        Some(b"fills") => fills(label, number(arg(at + 2).unwrap_or(b"")) as usize),
        Some(b"agent") => agent(),
        Some(b"queued") => queued(),
        Some(b"tool") => tool(),
        Some(b"sockets") => {
            for _ in 0..number(label) {
                let s = syscall(nr::SOCKET, [AF_UNIX, SOCK_SEQPACKET, 0, 0, 0, 0]);
                check(s >= 0, "socket");
            }
            print(b"open\n");
            wait();
        }
        Some(b"send") => send(label),
        Some(b"fill") => fill(label),
        Some(b"answer") => answer(),
        Some(b"talk") => talk(label),
        Some(b"reply") => reply(label),
        Some(b"leak") => leak(),
        Some(b"forge") => forge(at + 1),
        Some(b"give") => give(label, arg(at + 2).unwrap_or(b"")),
        Some(b"take") => take(label),
        Some(b"smuggle") => smuggle(label, arg(at + 2)),
        Some(b"count") => count(label),
        Some(b"pass") => pass(
            label,
            arg(at + 2).unwrap_or(b""),
            number(arg(at + 3).unwrap_or(b"")),
        ),
        Some(b"hold") => hold(label),
        Some(b"after") => after(endpoint(label)),
        Some(b"rtt") => rtt(label, number(arg(at + 2).unwrap_or(b""))),
        Some(b"echoes") => echoes(label),
        Some(b"hand") => hand(
            label,
            arg(at + 2).unwrap_or(b""),
            number(arg(at + 3).unwrap_or(b"")),
        ),
        Some(b"takes") => takes(label),
        Some(b"passes") => passes(
            label,
            arg(at + 2).unwrap_or(b""),
            number(arg(at + 3).unwrap_or(b"")),
        ),
        Some(b"keeps") => keeps(label, number(arg(at + 2).unwrap_or(b""))),
        _ => return 2,
    }
    0
}

rhizo_cells::entry!(main);
