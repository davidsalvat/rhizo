//! What a cell's egress policy lets it reach outside (design D6 and D7 of
//! `add-cell-hierarchy`).
//!
//! - `ADDR:PORT...`: connects to each destination with TCP and prints one
//!   letter for it: `C` connected, `D` denied (`EACCES`), `R` any other
//!   failure (refused, unreachable); then a newline;
//! - `hold ADDR:PORT...`: the same, then sleeps until it is ended (a
//!   module child the host looks at once it has answered);
//! - `take N ADDR:PORT`: starts N connections to ADDR:PORT through the
//!   network card and binds N sockets to ephemeral ports, closing each,
//!   prints `holding` and sleeps until the host wakes it (a neighbour that
//!   uses card and loopback ports while another cell watches its own);
//! - `conns N ADDR:PORT`: opens N TCP connections to ADDR:PORT and keeps
//!   them, printing one letter each as above or `N` for `ENOBUFS` (its
//!   network budget's connections are all open, change `add-budgets-v2`);
//!   then, if the last one got `ENOBUFS`, closes the first and connects
//!   again, retrying for up to five seconds while `ENOBUFS` lasts (the
//!   card may take a moment to forget the closed one), prints that
//!   letter; then a newline, and sleeps until it is ended;
//! - `until ADDR:PORT`: connects to ADDR:PORT from its first instruction,
//!   again every millisecond while the connection is denied, for up to
//!   ten seconds; prints `D` if it was ever denied, then the last
//!   attempt's letter and a newline (a cell whose egress opens once its
//!   network budget is set, decision 5 of `add-budgets-v2`).
//! - `asked ADDR:PORT`: connects to ADDR:PORT, prints the letter and
//!   sleeps; again each time the host wakes it, and in each copy of it;
//! - `silent ADDR:PORT`: connects to an address nobody answers at, without
//!   blocking and then blocking, checks that each call says what Linux
//!   says (numbers taken there), prints `timed out`, `blocking` and
//!   `timed out`.
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, loopback, nr, number, print, sleep_ns, syscall, tcp_socket};

const SOCK_NONBLOCK: usize = 0x800;
const EACCES: isize = -13;
const EINPROGRESS: isize = -115;
const ENOBUFS: isize = -105;
const ETIMEDOUT: isize = -110;
const PPOLL: usize = if cfg!(target_arch = "aarch64") {
    73
} else {
    271
};
const GETSOCKOPT: usize = if cfg!(target_arch = "aarch64") {
    209
} else {
    55
};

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

fn close(fd: usize) {
    syscall(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
}

/// Connects to `addr` and says how it went.
fn try_connect(addr: &[u8; 16]) -> u8 {
    let s = tcp_socket(0);
    check(s >= 0, "socket");
    let r = syscall(
        nr::CONNECT,
        [s as usize, addr.as_ptr() as usize, 16, 0, 0, 0],
    );
    close(s as usize);
    match r {
        0 => b'C',
        EACCES => b'D',
        _ => b'R',
    }
}

/// Connects a new socket to `addr`: the socket if connected, and its
/// letter as [`try_connect`] says it, `N` for `ENOBUFS`.
fn open(addr: &[u8; 16]) -> (Option<usize>, u8) {
    let s = tcp_socket(0);
    check(s >= 0, "socket");
    let r = syscall(
        nr::CONNECT,
        [s as usize, addr.as_ptr() as usize, 16, 0, 0, 0],
    );
    if r == 0 {
        return (Some(s as usize), b'C');
    }
    close(s as usize);
    let said = match r {
        EACCES => b'D',
        ENOBUFS => b'N',
        _ => b'R',
    };
    (None, said)
}

fn conns(n: usize, addr: &[u8; 16]) {
    let mut held = [0usize; 15];
    let mut said = [0u8; 17];
    check(n < held.len(), "at most 14 connections");
    let mut kept = 0;
    for letter in &mut said[..n] {
        let (s, l) = open(addr);
        *letter = l;
        if let Some(s) = s {
            held[kept] = s;
            kept += 1;
        }
    }
    let mut end = n;
    if n > 0 && said[n - 1] == b'N' && kept > 0 {
        close(held[0]);
        let mut l = b'N';
        for _ in 0..500 {
            l = open(addr).1;
            if l != b'N' {
                break;
            }
            sleep_ns(10_000_000);
        }
        said[end] = l;
        end += 1;
    }
    said[end] = b'\n';
    print(&said[..=end]);
    sleep_ns(3_600_000_000_000);
}

fn until(addr: &[u8; 16]) {
    let mut denied = false;
    let mut l = try_connect(addr);
    for _ in 0..10_000 {
        if l != b'D' {
            break;
        }
        denied = true;
        sleep_ns(1_000_000);
        l = try_connect(addr);
    }
    if denied {
        print(b"D");
    }
    print(&[l, b'\n']);
}

fn take(n: usize, addr: &[u8; 16]) {
    for _ in 0..n {
        let s = tcp_socket(SOCK_NONBLOCK);
        check(s >= 0, "socket");
        let r = syscall(
            nr::CONNECT,
            [s as usize, addr.as_ptr() as usize, 16, 0, 0, 0],
        );
        check(r == EINPROGRESS || r == 0, "connect through the card");
        close(s as usize);
        let b = tcp_socket(0);
        check(b >= 0, "socket");
        let any = loopback(0);
        let r = syscall(nr::BIND, [b as usize, any.as_ptr() as usize, 16, 0, 0, 0]);
        check(r == 0, "bind");
        close(b as usize);
    }
    print(b"holding\n");
    sleep_ns(3_600_000_000_000);
}

fn silent(addr: &[u8; 16]) {
    let connect = |s: usize| syscall(nr::CONNECT, [s, addr.as_ptr() as usize, 16, 0, 0, 0]);
    let s = tcp_socket(SOCK_NONBLOCK) as usize;
    check(connect(s) == EINPROGRESS, "started");
    // `struct pollfd` for POLLOUT, no timeout: what it finds.
    let poll = || {
        let mut fd = [s as u64 | 4 << 32];
        let r = syscall(PPOLL, [fd.as_mut_ptr() as usize, 1, 0, 0, 8, 0]);
        check(r == 1, "poll");
        core::hint::black_box(&fd)[0] >> 48
    };
    let error = || {
        let (mut e, mut len) = ([0u32], [4u32]);
        let at = [e.as_mut_ptr() as usize, len.as_mut_ptr() as usize];
        let r = syscall(GETSOCKOPT, [s, 1, 4, at[0], at[1], 0]);
        check(r == 0, "SO_ERROR");
        core::hint::black_box(&e)[0]
    };
    check(poll() == 28, "POLLOUT, POLLERR and POLLHUP");
    check(error() == 110, "SO_ERROR says ETIMEDOUT");
    check(error() == 0, "once");
    check(poll() == 20, "POLLOUT and POLLHUP");
    print(b"timed out\n");
    let s = tcp_socket(0) as usize;
    print(b"blocking\n");
    check(connect(s) == ETIMEDOUT, "a blocking connect");
    print(b"timed out\n");
}

fn main() -> i32 {
    if arg(1) == Some(b"silent") {
        silent(&address(arg(2).unwrap_or_default()));
        return 0;
    }
    if arg(1) == Some(b"take") {
        take(
            arg(2).map_or(0, number),
            &address(arg(3).unwrap_or_default()),
        );
        return 0;
    }
    if arg(1) == Some(b"asked") {
        let addr = address(arg(2).unwrap_or_default());
        loop {
            print(&[try_connect(&addr)]);
            sleep_ns(3_600_000_000_000);
        }
    }
    if arg(1) == Some(b"until") {
        until(&address(arg(2).unwrap_or_default()));
        return 0;
    }
    if arg(1) == Some(b"conns") {
        conns(
            arg(2).map_or(0, number),
            &address(arg(3).unwrap_or_default()),
        );
        return 0;
    }
    let hold = arg(1) == Some(b"hold");
    let first = 1 + hold as usize;
    let mut said = [0u8; 16];
    let mut n = 0;
    while let Some(target) = arg(n + first) {
        check(n < said.len() - 1, "at most 15 destinations");
        said[n] = try_connect(&address(target));
        n += 1;
    }
    said[n] = b'\n';
    print(&said[..=n]);
    if hold {
        sleep_ns(3_600_000_000_000);
    }
    0
}

rhizo_cells::entry!(main);
