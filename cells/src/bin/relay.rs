//! A relay between a local TCP port and channels (design D5 of
//! `add-cell-hierarchy`, task 2.8a): an unmodified TCP server in one cell
//! serves an unmodified TCP client in another, though cells share no
//! loopback network.
//!
//! - `relay listen PORT LABEL APP...`, in the client's cell: listens on
//!   127.0.0.1:`PORT` and, for each connection it accepts, opens a channel
//!   to the server's cell through its handle `/run/rhizo/cell/LABEL` (the
//!   message right), or prints `relay refused E` and closes the connection;
//! - `relay connect PORT APP...`, in the server's cell: accepts each
//!   channel on its `/run/rhizo/inbox` and connects it to 127.0.0.1:`PORT`
//!   (waiting, at most a minute, for the server to listen).
//!
//! Each connection has a channel of its own, and the bytes of each
//! direction go through in order, in messages of at most 4 KiB. A
//! channel has no half-close: either side ending its stream ends the
//! connection both ways once what it sent has gone through.
//!
//! A cell runs one program and its threads (it has no processes), so the
//! relay is a thread beside the program `APP...`, which runs on the main
//! thread and knows nothing of channels:
//!
//! - `tool PORT`: a TCP server on 127.0.0.1:`PORT` that answers each line
//!   `L` with `re:L`, one connection after the other, and prints `conn N
//!   lines L` when connection `N` ends;
//! - `client PORT`: connects to 127.0.0.1:`PORT`, sends `ping` and prints
//!   `reply R` (`reply eof` if the connection ends first, and then exits),
//!   sends a line of 100,000 bytes and prints `big ok` once its answer came
//!   whole, then on a second connection sends `again` and prints `reply R`;
//! - `late-client PORT`: `client`, but it sends `ping` only once its
//!   connection has ended or has something to read: on a relay that
//!   refuses it, after the relay closed the connection.
//!
//! The cell ignores `SIGPIPE`, as network programs do: a write to a
//! connection its peer closed returns `EPIPE` and ends nothing.
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use rhizo_cells::{
    arg, check, nr, number, print, sleep_ns, spawn_thread, syscall, tcp_connect, tcp_listen,
    tcp_socket, write_all,
};

#[cfg(target_arch = "aarch64")]
mod more {
    pub const RECVFROM: usize = 207;
    pub const PPOLL: usize = 73;
    pub const RT_SIGACTION: usize = 134;
}
#[cfg(target_arch = "x86_64")]
mod more {
    pub const RECVFROM: usize = 45;
    pub const PPOLL: usize = 271;
    pub const RT_SIGACTION: usize = 13;
}
use more::*;

const AT_FDCWD: usize = -100isize as usize;
const O_RDWR: usize = 2;
const AF_UNIX: usize = 1;
const SOCK_SEQPACKET: usize = 5;
const MSG_DONTWAIT: usize = 0x40;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const EAGAIN: isize = -11;
const EINTR: isize = -4;
const ECONNREFUSED: isize = -111;
const SIGPIPE: usize = 13;
const SIG_IGN: usize = 1;

/// Connections relayed at once; more wait to be accepted.
const CONNS: usize = 4;
/// Largest message the relay sends: a channel's queue holds 64 messages
/// and 256 KiB, so while it has room for one more message it has room
/// for one of this size, and a send after `POLLOUT` never fails for room.
const UP: usize = 4096;
/// Largest message a channel carries: one is never cut short.
const DOWN: usize = 64 << 10;

/// A `pollfd`.
#[derive(Clone, Copy)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

/// One connection and its channel.
struct Conn {
    tcp: i32,
    chan: i32,
    /// Read from the connection, to send on the channel.
    up: [u8; UP],
    up_len: usize,
    /// One message of the channel, to write on the connection.
    down: [u8; DOWN],
    down_at: usize,
    down_len: usize,
    tcp_end: bool,
    chan_end: bool,
}

fn recv(fd: i32, buf: &mut [u8]) -> isize {
    syscall(
        RECVFROM,
        [
            fd as usize,
            buf.as_mut_ptr() as usize,
            buf.len(),
            MSG_DONTWAIT,
            0,
            0,
        ],
    )
}

fn send(fd: i32, buf: &[u8]) -> isize {
    syscall(
        nr::SENDTO,
        [
            fd as usize,
            buf.as_ptr() as usize,
            buf.len(),
            MSG_DONTWAIT,
            0,
            0,
        ],
    )
}

fn close(fd: i32) {
    syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
}

impl Conn {
    fn free(&self) -> bool {
        self.tcp < 0
    }

    /// The events to wait for on the connection and on the channel: each
    /// side is looked at only while it can take or give something, so an
    /// ended side that cannot be acted on yet wakes nobody.
    fn events(&self) -> [i16; 2] {
        let down = self.down_at < self.down_len;
        let tcp = (if self.up_len == 0 && !self.tcp_end {
            POLLIN
        } else {
            0
        }) | (if down { POLLOUT } else { 0 });
        let chan = (if !down && !self.chan_end { POLLIN } else { 0 })
            | (if self.up_len > 0 { POLLOUT } else { 0 });
        [tcp, chan]
    }

    /// Moves what can move without waiting, then ends the connection if
    /// one side ended and what it sent went through, or one side failed.
    fn step(&mut self) {
        if self.up_len == 0 && !self.tcp_end {
            match recv(self.tcp, &mut self.up) {
                EAGAIN => {}
                n if n > 0 => self.up_len = n as usize,
                _ => self.tcp_end = true,
            }
        }
        if self.up_len > 0 {
            match send(self.chan, &self.up[..self.up_len]) {
                EAGAIN => {}
                n if n == self.up_len as isize => self.up_len = 0,
                _ => return self.end(),
            }
        }
        if self.down_at == self.down_len && !self.chan_end {
            match recv(self.chan, &mut self.down) {
                EAGAIN => {}
                n if n > 0 => (self.down_at, self.down_len) = (0, n as usize),
                _ => self.chan_end = true,
            }
        }
        if self.down_at < self.down_len {
            match send(self.tcp, &self.down[self.down_at..self.down_len]) {
                EAGAIN => {}
                n if n > 0 => self.down_at += n as usize,
                _ => return self.end(),
            }
        }
        if (self.tcp_end && self.up_len == 0) || (self.chan_end && self.down_at == self.down_len) {
            self.end();
        }
    }

    fn end(&mut self) {
        close(self.tcp);
        close(self.chan);
        self.tcp = -1;
    }
}

/// `/run/rhizo/<a><b>` with a NUL, in `buf`; its length with the NUL.
fn rhizo_path(buf: &mut [u8], a: &[u8], b: &[u8]) -> usize {
    let mut at = 0;
    for part in [&b"/run/rhizo/"[..], a, b] {
        buf[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    buf[at] = 0;
    at + 1
}

/// A new channel to the cell of handle `label`, or the error.
fn open_channel(label: &[u8]) -> isize {
    let s = syscall(nr::SOCKET, [AF_UNIX, SOCK_SEQPACKET, 0, 0, 0, 0]);
    if s < 0 {
        return s;
    }
    let mut addr = [0u8; 110];
    addr[0] = AF_UNIX as u8;
    let len = rhizo_path(&mut addr[2..], b"cell/", label);
    let r = syscall(
        nr::CONNECT,
        [s as usize, addr.as_ptr() as usize, 2 + len, 0, 0, 0],
    );
    if r < 0 {
        close(s as i32);
        return r;
    }
    s
}

/// A connection to 127.0.0.1:`port`, once something listens there (at
/// most a minute), or the error.
fn connect_tcp(port: u16) -> isize {
    for _ in 0..60_000 {
        let c = tcp_socket(0);
        if c < 0 {
            return c;
        }
        match tcp_connect(c as usize, port) {
            0 => return c,
            ECONNREFUSED => {
                close(c as i32);
                sleep_ns(1_000_000);
            }
            e => {
                close(c as i32);
                return e;
            }
        }
    }
    ECONNREFUSED
}

/// Prints `what`, then `n` in decimal (with its sign) and `end`.
fn print_number(what: &[u8], n: isize, end: &[u8]) {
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
    print(what);
    print(&digits[at..]);
    print(end);
}

/// The listener or inbox the relay accepts on.
static ACCEPTOR: AtomicUsize = AtomicUsize::new(0);

const STACK: usize = 512 * 1024;

#[repr(C, align(16))]
struct Stack([u8; STACK]);

static mut RELAY_STACK: Stack = Stack([0; STACK]);
static RELAY_TID: AtomicU32 = AtomicU32::new(0);

/// The relay thread: never returns.
extern "C" fn relay(_: usize) -> usize {
    let listen = arg(1) == Some(b"listen");
    let port = arg(2).map_or(0, number) as u16;
    let label = arg(3).unwrap_or(b"");
    let acceptor = ACCEPTOR.load(Ordering::Acquire) as i32;
    let mut conns = [const {
        Conn {
            tcp: -1,
            chan: -1,
            up: [0; UP],
            up_len: 0,
            down: [0; DOWN],
            down_at: 0,
            down_len: 0,
            tcp_end: false,
            chan_end: false,
        }
    }; CONNS];
    loop {
        let none = PollFd {
            fd: -1,
            events: 0,
            revents: 0,
        };
        let mut fds = [none; 1 + 2 * CONNS];
        if conns.iter().any(Conn::free) {
            fds[0] = PollFd {
                fd: acceptor,
                events: POLLIN,
                revents: 0,
            };
        }
        for (c, pair) in conns.iter().zip(fds[1..].chunks_mut(2)) {
            if c.free() {
                continue;
            }
            for ((fd, events), p) in [c.tcp, c.chan].into_iter().zip(c.events()).zip(pair) {
                if events != 0 {
                    *p = PollFd {
                        fd,
                        events,
                        revents: 0,
                    };
                }
            }
        }
        let r = syscall(PPOLL, [fds.as_mut_ptr() as usize, fds.len(), 0, 0, 8, 0]);
        check(r >= 0 || r == EINTR, "poll");
        if fds[0].revents != 0 {
            let a = syscall(nr::ACCEPT4, [acceptor as usize, 0, 0, 0, 0, 0]);
            check(a >= 0, "accept");
            let other = if listen {
                open_channel(label)
            } else {
                connect_tcp(port)
            };
            if other < 0 {
                print_number(b"relay refused ", other, b"\n");
                close(a as i32);
            } else if let Some(c) = conns.iter_mut().find(|c| c.free()) {
                let (tcp, chan) = if listen { (a, other) } else { (other, a) };
                c.tcp = tcp as i32;
                c.chan = chan as i32;
                c.up_len = 0;
                (c.down_at, c.down_len) = (0, 0);
                (c.tcp_end, c.chan_end) = (false, false);
            }
        }
        for c in conns.iter_mut().filter(|c| !c.free()) {
            c.step();
        }
    }
}

/// Reads one byte from `fd`: `None` at the end of the stream or on error.
fn read_byte(fd: usize) -> Option<u8> {
    let mut b = 0u8;
    (syscall(nr::READ, [fd, &mut b as *mut u8 as usize, 1, 0, 0, 0]) == 1).then_some(b)
}

/// Sends `line` and a newline on `fd`, and prints `reply R` of the line
/// that comes back; whether one came.
fn request(fd: usize, line: &[u8]) -> bool {
    write_all(fd, line);
    write_all(fd, b"\n");
    let mut reply = [0u8; 64];
    let mut n = 0;
    loop {
        match read_byte(fd) {
            None => {
                print(b"reply eof\n");
                return false;
            }
            Some(b'\n') => break,
            Some(b) if n < reply.len() => {
                reply[n] = b;
                n += 1;
            }
            Some(_) => check(false, "a short reply"),
        }
    }
    print(b"reply ");
    print(&reply[..n]);
    print(b"\n");
    true
}

/// Byte `i` of the big line.
fn big(i: usize) -> u8 {
    b'a' + (i % 26) as u8
}

const BIG: usize = 100_000;

fn client(port: u16, late: bool) -> i32 {
    let connect = || {
        let c = tcp_socket(0);
        check(c >= 0 && tcp_connect(c as usize, port) == 0, "connect");
        c as usize
    };
    let c = connect();
    if late {
        let mut fd = [PollFd {
            fd: c as i32,
            events: POLLIN,
            revents: 0,
        }];
        while fd[0].revents == 0 {
            let r = syscall(PPOLL, [fd.as_mut_ptr() as usize, 1, 0, 0, 8, 0]);
            check(r >= 0 || r == EINTR, "poll");
        }
    }
    if !request(c, b"ping") {
        return 0;
    }
    let mut chunk = [0u8; 4096];
    let mut sent = 0;
    while sent < BIG {
        let n = chunk.len().min(BIG - sent);
        for (k, b) in chunk[..n].iter_mut().enumerate() {
            *b = big(sent + k);
        }
        check(write_all(c, &chunk[..n]) == n as isize, "send the big line");
        sent += n;
    }
    write_all(c, b"\n");
    let want = |i: usize| match i {
        0..3 => b"re:"[i],
        i if i == BIG + 3 => b'\n',
        i => big(i - 3),
    };
    let mut got = 0;
    while got < BIG + 4 {
        let n = syscall(
            nr::READ,
            [c, chunk.as_mut_ptr() as usize, chunk.len(), 0, 0, 0],
        );
        check(n > 0, "the big answer");
        for (k, &b) in chunk[..n as usize].iter().enumerate() {
            check(b == want(got + k), "the big answer's bytes");
        }
        got += n as usize;
    }
    print(b"big ok\n");
    close(c as i32);
    let c = connect();
    request(c, b"again");
    close(c as i32);
    0
}

fn tool(port: u16) -> i32 {
    let l = tcp_socket(0);
    check(l >= 0 && tcp_listen(l as usize, port) == 0, "listen");
    let mut conn = 0;
    loop {
        let c = syscall(nr::ACCEPT4, [l as usize, 0, 0, 0, 0, 0]);
        check(c >= 0, "accept");
        conn += 1;
        let (mut lines, mut at_start) = (0, true);
        let mut input = [0u8; 1024];
        let mut out = [0u8; 4096];
        loop {
            let n = syscall(
                nr::READ,
                [
                    c as usize,
                    input.as_mut_ptr() as usize,
                    input.len(),
                    0,
                    0,
                    0,
                ],
            );
            if n <= 0 {
                break;
            }
            let mut o = 0;
            for &b in &input[..n as usize] {
                if at_start {
                    out[o..o + 3].copy_from_slice(b"re:");
                    o += 3;
                }
                out[o] = b;
                o += 1;
                at_start = b == b'\n';
                lines += isize::from(at_start);
            }
            check(write_all(c as usize, &out[..o]) == o as isize, "answer");
        }
        close(c as i32);
        print_number(b"conn ", conn, b" ");
        print_number(b"lines ", lines, b"\n");
    }
}

fn main() -> i32 {
    // `struct sigaction` as the kernel takes it: handler, flags, restorer
    // and mask.
    let ignore = [SIG_IGN, 0, 0, 0];
    let r = syscall(
        RT_SIGACTION,
        [SIGPIPE, ignore.as_ptr() as usize, 0, 8, 0, 0],
    );
    check(r == 0, "ignore SIGPIPE");
    let (acceptor, app) = match arg(1) {
        Some(b"listen") => {
            let l = tcp_socket(0);
            let port = arg(2).map_or(0, number) as u16;
            check(l >= 0 && tcp_listen(l as usize, port) == 0, "listen");
            (l, 4)
        }
        Some(b"connect") => {
            let mut path = [0u8; 32];
            rhizo_path(&mut path, b"inbox", b"");
            let inbox = syscall(
                nr::OPENAT,
                [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
            );
            check(inbox >= 0, "open the inbox");
            (inbox, 3)
        }
        _ => return 2,
    };
    ACCEPTOR.store(acceptor as usize, Ordering::Release);
    // Only the address is taken: the stack is the relay thread's alone.
    let top = core::ptr::addr_of_mut!(RELAY_STACK) as usize + STACK;
    check(spawn_thread(relay, 0, top, 0, &RELAY_TID) > 0, "clone");
    let port = arg(app + 1).map_or(0, number) as u16;
    match arg(app) {
        Some(b"tool") => tool(port),
        Some(b"client") => client(port, false),
        Some(b"late-client") => client(port, true),
        _ => 2,
    }
}

rhizo_cells::entry!(main);
