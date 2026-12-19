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
//!   writes `TEXT` and a newline, and prints `sent`;
//! - `echo`: reads one line from its standard input and prints `echo
//!   LINE`;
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
//! - `tool`: accepts a channel, answers one message `M` with `re:M`,
//!   accepts a second, answers one on it, then one more on the first, and
//!   prints `served`;
//! - `send LABEL`: opens a channel to its handle `LABEL`, sends `hi`,
//!   prints `sent`, waits, then prints `got M` of the message it reads;
//! - `answer`: accepts a channel on its inbox, prints `accepted`, waits,
//!   prints `got M` of the message it reads and answers `back`.
//!
//! Granted by the host while it runs (task 2.7):
//!
//! - `await PATH MODE ARGS...`: waits until `/run/rhizo/PATH` is there
//!   (looking every millisecond, at most a minute, then prints `timeout`
//!   and ends), then does what `MODE ARGS...` does;
//! - `talk LABEL`: sends `ping` on its channel endpoint `chan/LABEL`,
//!   prints `reply M` of the answer, then `then eof` once the channel ends
//!   (`then M` if a message comes instead);
//! - `reply LABEL`: reads a message on its endpoint `chan/LABEL`, prints
//!   `got M`, answers `pong`, then prints `then eof` once the channel ends.
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, syscall};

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

fn input(label: &[u8], text: &[u8]) {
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
    check(
        write(fd as usize, &line[..n + 1]) == n as isize + 1,
        "write",
    );
    print(b"sent\n");
}

fn echo() {
    let mut buf = [0u8; 256];
    let n = read(0, &mut buf);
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
        Some(b"input") => input(label, arg(at + 2).unwrap_or(b"")),
        Some(b"echo") => echo(),
        Some(b"refused") => refused(label),
        Some(b"pair") => pair(label),
        Some(b"accept2") => accept2(),
        Some(b"later") => {
            wait();
            client(label)
        }
        Some(b"agent") => agent(),
        Some(b"tool") => tool(),
        Some(b"send") => send(label),
        Some(b"answer") => answer(),
        Some(b"talk") => talk(label),
        Some(b"reply") => reply(label),
        _ => return 2,
    }
    0
}

rhizo_cells::entry!(main);
