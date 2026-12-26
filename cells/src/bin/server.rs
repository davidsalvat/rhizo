//! A TCP server on 127.0.0.1:PORT for up to 64 connections at once, each
//! served as far as it goes without waiting for the others.
//!
//! - `server PORT echo [tell|few]`: sends each connection what came on it,
//!   and closes it once its client sends no more; with `tell`, prints
//!   `reset` for one that was reset; with `few`, its listener lets 5 wait
//!   and not 16;
//! - `server PORT take`: reads what comes on each connection and drops it;
//! - `server PORT flood`: reads nothing and sends to every connection
//!   without pause, byte `i` being `i % 251`;
//! - `server PORT shut`: closes each connection at once;
//! - `server PORT send N`: accepts one connection, sends `N` such bytes, as
//!   far as the connection takes them, and exits with it open.
//!
//! Prints `listening` once it does. Only `send` exits.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, number, print, syscall, tcp_listen_for, tcp_socket, write_all};

#[cfg(target_arch = "aarch64")]
const PPOLL: usize = 73;
#[cfg(target_arch = "x86_64")]
const PPOLL: usize = 271;

const SOCK_NONBLOCK: usize = 0x800;
const MSG_NOSIGNAL: usize = 0x4000;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const EAGAIN: isize = -11;
const ECONNRESET: isize = -104;
const CONNS: usize = 64;
const PIECE: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

struct Conn {
    /// -1: free.
    fd: i32,
    /// Bytes to send: `buf[at..len]`.
    buf: [u8; PIECE],
    at: usize,
    len: usize,
    /// Bytes put into `buf` so far.
    made: usize,
}

impl Conn {
    fn close(&mut self) {
        syscall(nr::CLOSE, [self.fd as usize, 0, 0, 0, 0, 0]);
        self.fd = -1;
    }

    /// Fills the empty buffer: with what the client sent (`reads`), or the
    /// next bytes of the pattern. Whether it has some now.
    fn fill(&mut self, reads: bool) -> bool {
        self.at = 0;
        self.len = if reads {
            let buf = self.buf.as_mut_ptr() as usize;
            match syscall(nr::READ, [self.fd as usize, buf, PIECE, 0, 0, 0]) {
                EAGAIN => 0,
                n if n > 0 => n as usize,
                e => {
                    if e == ECONNRESET && arg(3) == Some(b"tell") {
                        print(b"reset\n");
                    }
                    self.close();
                    0
                }
            }
        } else {
            for (i, b) in self.buf.iter_mut().enumerate() {
                *b = ((self.made + i) % 251) as u8;
            }
            PIECE
        };
        self.made += self.len;
        self.len > 0
    }

    /// Sends and receives as far as it goes; with `take`, drops what came.
    fn step(&mut self, reads: bool, take: bool) {
        while self.fd >= 0 && (self.at < self.len || self.fill(reads)) {
            if take {
                self.at = self.len;
                continue;
            }
            let rest = &self.buf[self.at..self.len];
            let to = [self.fd as usize, rest.as_ptr() as usize, rest.len()];
            match syscall(nr::SENDTO, [to[0], to[1], to[2], MSG_NOSIGNAL, 0, 0]) {
                EAGAIN => return,
                n if n > 0 => self.at += n as usize,
                _ => self.close(),
            }
        }
    }
}

fn accept(l: usize, flags: usize) -> i32 {
    syscall(nr::ACCEPT4, [l, 0, 0, flags, 0, 0]) as i32
}

fn main() -> i32 {
    let port = arg(1).map_or(0, number) as u16;
    let take = arg(2) == Some(b"take");
    let reads = take || arg(2) == Some(b"echo");
    let l = tcp_socket(0);
    let backlog = if arg(3) == Some(b"few") { 5 } else { 16 };
    let listens = l >= 0 && tcp_listen_for(l as usize, port, backlog) == 0;
    check(listens, "listen");
    let l = l as usize;
    print(b"listening\n");
    while arg(2) == Some(b"shut") {
        let fd = accept(l, 0);
        check(fd >= 0, "accept");
        syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
    }
    if arg(2) == Some(b"send") {
        let fd = accept(l, 0);
        check(fd >= 0, "accept");
        let mut left = arg(3).map_or(0, number);
        let (mut buf, mut made) = ([0u8; PIECE], 0);
        while left > 0 {
            let n = left.min(PIECE);
            for b in &mut buf[..n] {
                *b = (made % 251) as u8;
                made += 1;
            }
            check(write_all(fd as usize, &buf[..n]) == n as isize, "send");
            left -= n;
        }
        return 0;
    }
    let mut conns = [const {
        Conn {
            fd: -1,
            buf: [0; PIECE],
            at: 0,
            len: 0,
            made: 0,
        }
    }; CONNS];
    loop {
        let mut fds = [PollFd {
            fd: -1,
            events: 0,
            revents: 0,
        }; 1 + CONNS];
        if conns.iter().any(|c| c.fd < 0) {
            (fds[0].fd, fds[0].events) = (l as i32, POLLIN);
        }
        for (c, p) in conns.iter().zip(&mut fds[1..]) {
            p.fd = c.fd;
            p.events = if reads && c.at == c.len {
                POLLIN
            } else {
                POLLOUT
            };
        }
        let r = syscall(PPOLL, [fds.as_mut_ptr() as usize, fds.len(), 0, 0, 8, 0]);
        check(r >= 0, "poll");
        if fds[0].revents != 0
            && let Some(c) = conns.iter_mut().find(|c| c.fd < 0)
        {
            c.fd = accept(l, SOCK_NONBLOCK);
            check(c.fd >= 0, "accept");
            (c.at, c.len, c.made) = (0, 0, 0);
        }
        for c in &mut conns {
            c.step(reads, take);
        }
    }
}

rhizo_cells::entry!(main);
