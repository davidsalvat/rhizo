//! Host tests of pipes, event counters, waiting on descriptors and socket
//! calls, through the system-call entry point (AArch64 numbering unless the
//! world is x86_64).

use super::tests::{DATA, World};
use super::*;

const CLONE: u64 = 220;
const DUP: u64 = 23;
const EXIT: u64 = 93;
const DUP3: u64 = 24;
const PIPE2: u64 = 59;
const READ: u64 = 63;
const WRITE: u64 = 64;
const READV: u64 = 65;
const CLOSE: u64 = 57;
const CLOSE_RANGE: u64 = 436;
const FCNTL: u64 = 25;
const NEWFSTATAT: u64 = 79;
const PSELECT6: u64 = 72;
const PPOLL: u64 = 73;
const EVENTFD2: u64 = 19;
const EPOLL_CREATE1: u64 = 20;
const EPOLL_CTL: u64 = 21;
const EPOLL_PWAIT: u64 = 22;
const SOCKET: u64 = 198;
const SOCKETPAIR: u64 = 199;
const BIND: u64 = 200;
const LISTEN: u64 = 201;
const ACCEPT4: u64 = 242;
const CONNECT: u64 = 203;
const GETSOCKNAME: u64 = 204;
const GETPEERNAME: u64 = 205;
const SENDTO: u64 = 206;
const RECVFROM: u64 = 207;
const SETSOCKOPT: u64 = 208;
const GETSOCKOPT: u64 = 209;
const SHUTDOWN: u64 = 210;
const SENDMSG: u64 = 211;
const RECVMSG: u64 = 212;

const O_NONBLOCK: u64 = 0x800;
const POLLIN: u16 = 1;
const POLLOUT: u16 = 4;
const POLLHUP: u16 = 0x10;
const POLLNVAL: u16 = 0x20;
const EPOLLIN: u32 = 1;
const EPOLLOUT: u32 = 4;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;
const AT_FDCWD: u64 = -100i64 as u64;
const MS: u64 = 1_000_000;

/// Scratch addresses inside the writable page.
const BUF: u64 = DATA + 0x100;
const ADDR: u64 = DATA + 0x400;
const LEN: u64 = DATA + 0x480;
const OUT: u64 = DATA + 0x500;
const SEND: u64 = DATA + 0x800;

fn sin(ip: [u8; 4], port: u16) -> Vec<u8> {
    let mut a = vec![2, 0];
    a.extend_from_slice(&port.to_be_bytes());
    a.extend_from_slice(&ip);
    a.extend_from_slice(&[0; 8]);
    a
}

fn sun(path: &[u8]) -> Vec<u8> {
    let mut a = vec![1, 0];
    a.extend_from_slice(path);
    a.push(0);
    a
}

fn int(v: i32) -> [u8; 4] {
    v.to_le_bytes()
}

impl World {
    /// Makes a call that must wait on descriptors; returns its deadline
    /// (`Some(None)`: none), or `None` if it did not wait.
    fn waits(&mut self, nr: u64, args: &[u64]) -> Option<Option<u64>> {
        let (_, out) = self.call(nr, args);
        assert_eq!(out, Outcome::Block, "the call waits");
        self.io
    }

    fn fds_at(&self, addr: u64) -> (u64, u64) {
        let b = self.peek(addr, 8);
        (
            u64::from(u32::from_le_bytes(b[..4].try_into().unwrap())),
            u64::from(u32::from_le_bytes(b[4..].try_into().unwrap())),
        )
    }

    fn send(&mut self, fd: u64, data: &[u8]) -> i64 {
        self.poke(SEND, data);
        self.call(WRITE, &[fd, SEND, data.len() as u64]).0
    }

    fn recv(&mut self, fd: u64, len: u64) -> Result<Vec<u8>, i64> {
        match self.call(READ, &[fd, BUF, len]) {
            (n, Outcome::Resume) if n >= 0 => Ok(self.peek(BUF, n as usize)),
            (n, Outcome::Resume) => Err(n),
            (_, other) => panic!("read did not complete: {other:?}"),
        }
    }

    fn tcp_listener(&mut self, port: u16) -> u64 {
        let l = self.call(SOCKET, &[2, 1, 0]).0 as u64;
        self.poke(ADDR, &sin([127, 0, 0, 1], port));
        assert_eq!(self.call(BIND, &[l, ADDR, 16]).0, 0);
        assert_eq!(self.call(LISTEN, &[l, 8]).0, 0);
        l
    }

    fn tcp_connect(&mut self, port: u16) -> u64 {
        let c = self.call(SOCKET, &[2, 1, 0]).0 as u64;
        self.poke(ADDR, &sin([127, 0, 0, 1], port));
        assert_eq!(self.call(CONNECT, &[c, ADDR, 16]).0, 0);
        c
    }
}

/// 10.0.0.0/24, private: opened as the host opens a range, for the tests
/// whose cell goes there.
fn lan() -> rhizo_net::Rule {
    rhizo_net::Rule::new(rhizo_net::Proto::Any, [10, 0, 0, 0], 24, 0, u16::MAX).unwrap()
}

#[test]
fn pipes_carry_bytes_and_block_when_empty() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(PIPE2, &[OUT, 0]).0, 0);
    let (r, wr) = w.fds_at(OUT);
    assert_eq!((r, wr), (3, 4));
    assert_eq!(w.send(wr, b"abc"), 3);
    assert_eq!(w.recv(r, 10), Ok(b"abc".to_vec()));
    let pc = w.cell.regs().pc;
    assert_eq!(w.waits(READ, &[r, BUF, 10]), Some(None));
    assert_eq!(w.cell.regs().pc, pc - 4, "back on the SVC instruction");
    assert_eq!(w.cell.regs().gpr[0], r, "the arguments are kept");
    assert_eq!(w.call(FCNTL, &[r, 4, O_NONBLOCK]).0, 0);
    assert_eq!(w.call(FCNTL, &[r, 3, 0]).0, O_NONBLOCK as i64);
    assert_eq!(w.recv(r, 10), Err(-EAGAIN));
    assert_eq!(w.call(CLOSE, &[wr]).0, 0);
    assert_eq!(w.recv(r, 10), Ok(vec![]), "end of the pipe");
    assert_eq!(w.call(PIPE2, &[OUT, 0x4000]).0, -EINVAL, "unknown flag");
    assert_eq!(w.call(PIPE2, &[DATA + 0x11_0000, 0]).0, -EFAULT);
    assert_eq!(
        w.call(READ, &[5, BUF, 1]).0,
        -EBADF,
        "a failed pipe2 leaves nothing open"
    );
}

#[test]
fn pipes_are_not_seekable_and_report_epipe() {
    let mut w = World::new(Arch::Aarch64);
    w.call(PIPE2, &[OUT, O_NONBLOCK]);
    let (r, wr) = w.fds_at(OUT);
    assert_eq!(w.call(62, &[r, 0, 0]).0, -ESPIPE, "lseek");
    assert_eq!(w.call(67, &[r, BUF, 1, 0]).0, -ESPIPE, "pread64");
    w.call(CLOSE, &[r]);
    assert_eq!(w.send(wr, b"x"), -EPIPE);
    w.poke(OUT, b"\0");
    assert_eq!(w.call(NEWFSTATAT, &[wr, OUT, BUF, 0x1000]).0, 0);
    let mode = u32::from_le_bytes(w.peek(BUF + 16, 4).try_into().unwrap());
    assert_eq!(mode & 0o170_000, 0o010_000, "a FIFO");
}

#[test]
fn readv_gathers_from_a_pipe() {
    let mut w = World::new(Arch::Aarch64);
    w.call(PIPE2, &[OUT, 0]);
    let (r, wr) = w.fds_at(OUT);
    w.send(wr, b"abcdef");
    let iov = [BUF + 0x40, 2, BUF + 0x80, 10]
        .map(u64::to_le_bytes)
        .concat();
    w.poke(BUF, &iov);
    assert_eq!(w.call(READV, &[r, BUF, 2]).0, 6);
    assert_eq!(w.peek(BUF + 0x40, 2), b"ab");
    assert_eq!(w.peek(BUF + 0x80, 4), b"cdef");
}

#[test]
fn event_counters_count() {
    let mut w = World::new(Arch::Aarch64);
    let e = w.call(EVENTFD2, &[5, O_NONBLOCK]).0 as u64;
    w.poke(BUF, &3u64.to_le_bytes());
    assert_eq!(w.call(WRITE, &[e, BUF, 8]).0, 8);
    assert_eq!(w.call(READ, &[e, OUT, 8]).0, 8);
    assert_eq!(w.peek(OUT, 8), 8u64.to_le_bytes());
    assert_eq!(w.call(READ, &[e, OUT, 8]).0, -EAGAIN);
    assert_eq!(w.call(READ, &[e, OUT, 4]).0, -EINVAL, "less than 8 bytes");
    let s = w.call(EVENTFD2, &[2, 1]).0 as u64; // EFD_SEMAPHORE
    assert_eq!(w.call(READ, &[s, OUT, 8]).0, 8);
    assert_eq!(w.peek(OUT, 8), 1u64.to_le_bytes());
}

#[test]
fn poll_waits_until_ready_or_its_deadline() {
    let mut w = World::new(Arch::Aarch64);
    w.call(PIPE2, &[OUT, 0]);
    let (r, wr) = w.fds_at(OUT);
    let pollfds = |fds: &[(i32, u16)]| -> Vec<u8> {
        fds.iter()
            .flat_map(|&(fd, ev)| [&fd.to_le_bytes()[..], &ev.to_le_bytes(), &[0, 0]].concat())
            .collect()
    };
    w.poke(
        BUF,
        &pollfds(&[
            (r as i32, POLLIN),
            (wr as i32, POLLOUT),
            (-1, POLLIN),
            (9, POLLIN),
        ]),
    );
    assert_eq!(
        w.call(PPOLL, &[BUF, 4, 0]).0,
        2,
        "write end and the bad descriptor"
    );
    assert_eq!(w.peek(BUF + 6, 2), [0, 0]);
    assert_eq!(w.peek(BUF + 14, 2), POLLOUT.to_le_bytes());
    assert_eq!(
        w.peek(BUF + 22, 2),
        [0, 0],
        "negative descriptors are skipped"
    );
    assert_eq!(w.peek(BUF + 30, 2), POLLNVAL.to_le_bytes());

    w.poke(BUF, &pollfds(&[(r as i32, POLLIN)]));
    w.poke(
        OUT,
        &[0i64.to_le_bytes(), (10 * MS as i64).to_le_bytes()].concat(),
    );
    w.services.clock = 1000;
    assert_eq!(w.waits(PPOLL, &[BUF, 1, OUT]), Some(Some(1000 + 10 * MS)));
    w.services.clock = 5 * MS;
    assert_eq!(
        w.waits(PPOLL, &[BUF, 1, OUT]),
        Some(Some(1000 + 10 * MS)),
        "the deadline is kept when the call is made again"
    );
    w.services.clock = 1000 + 10 * MS;
    assert_eq!(
        w.call(PPOLL, &[BUF, 1, OUT]),
        (0, Outcome::Resume),
        "timed out"
    );

    w.send(wr, b"x");
    w.call(CLOSE, &[wr]);
    assert_eq!(w.call(PPOLL, &[BUF, 1, 0]).0, 1);
    assert_eq!(
        w.peek(BUF + 6, 2),
        (POLLIN | POLLHUP).to_le_bytes(),
        "only what was asked, and hang-ups"
    );
}

#[test]
fn select_reports_ready_descriptors() {
    let mut w = World::new(Arch::Aarch64);
    w.call(PIPE2, &[OUT, 0]);
    let (r, wr) = w.fds_at(OUT);
    let set = |fds: &[u64]| fds.iter().fold(0u64, |s, &fd| s | 1 << fd).to_le_bytes();
    w.poke(BUF, &set(&[r]));
    w.poke(BUF + 8, &set(&[wr]));
    w.poke(OUT + 16, &[0u8; 16]); // zero timeout
    assert_eq!(w.call(PSELECT6, &[8, BUF, BUF + 8, 0, OUT + 16, 0]).0, 1);
    assert_eq!(w.peek(BUF, 8), set(&[]), "the empty pipe is not readable");
    assert_eq!(w.peek(BUF + 8, 8), set(&[wr]));
    w.poke(BUF, &set(&[r, 9]));
    assert_eq!(w.call(PSELECT6, &[10, BUF, 0, 0, OUT + 16, 0]).0, -EBADF);
}

#[test]
fn epoll_reports_ready_entries_with_their_data() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        let mut w = World::new(arch);
        let nr = |a64: u64, x86: u64| if arch == Arch::Aarch64 { a64 } else { x86 };
        let (size, at) = if arch == Arch::Aarch64 {
            (16, 8)
        } else {
            (12, 4)
        };
        w.call(nr(PIPE2, 293), &[OUT, 0]);
        let (r, wr) = w.fds_at(OUT);
        let ep = w.call(nr(EPOLL_CREATE1, 291), &[0]).0 as u64;
        let mut event = vec![0u8; size];
        event[..4].copy_from_slice(&(EPOLLIN | EPOLLONESHOT).to_le_bytes());
        event[at..at + 8].copy_from_slice(&0x1234_5678_9abc_u64.to_le_bytes());
        w.poke(BUF, &event);
        assert_eq!(w.call(nr(EPOLL_CTL, 233), &[ep, 1, r, BUF]).0, 0);
        assert_eq!(
            w.call(nr(EPOLL_CTL, 233), &[ep, 1, r, BUF]).0,
            -17,
            "EEXIST"
        );
        assert_eq!(w.call(nr(EPOLL_PWAIT, 281), &[ep, OUT, 4, 0, 0]).0, 0);
        assert_eq!(
            w.waits(nr(EPOLL_PWAIT, 281), &[ep, OUT, 4, 20, 0]),
            Some(Some(20 * MS))
        );
        w.deadline = None;
        w.poke(BUF + 0x40, b"x");
        w.call(nr(WRITE, 1), &[wr, BUF + 0x40, 1]);
        assert_eq!(
            w.call(nr(EPOLL_PWAIT, 281), &[ep, OUT, 4, u64::MAX, 0]).0,
            1
        );
        assert_eq!(w.peek(OUT, 4), EPOLLIN.to_le_bytes());
        assert_eq!(
            w.peek(OUT + at as u64, 8),
            0x1234_5678_9abc_u64.to_le_bytes()
        );
        assert_eq!(
            w.call(nr(EPOLL_PWAIT, 281), &[ep, OUT, 4, 0, 0]).0,
            0,
            "one-shot: disabled after it fired"
        );
        assert_eq!(w.call(nr(EPOLL_PWAIT, 281), &[ep, OUT, 0, 0, 0]).0, -EINVAL);
        w.fs.put_file(b"/f", b"").unwrap();
        let f =
            w.fs.open(None, b"/f", rhizo_fs::OpenFlags::default(), 0)
                .unwrap();
        assert_eq!(
            w.call(nr(EPOLL_CTL, 233), &[ep, 1, u64::from(f), BUF]).0,
            -1,
            "EPERM"
        );
    }
}

/// An `epoll` instance holding the read ends of `n` pipes, each entry with
/// `events` and its number as data; the pipes' write ends.
fn epoll_of_pipes(w: &mut World, n: u64, events: u32) -> (u64, Vec<u64>) {
    let ep = w.call(EPOLL_CREATE1, &[0]).0 as u64;
    let writers = (0..n).map(|i| {
        w.call(PIPE2, &[OUT, 0]);
        let (r, wr) = w.fds_at(OUT);
        w.poke(BUF, &u64::from(events).to_le_bytes());
        w.poke(BUF + 8, &i.to_le_bytes());
        assert_eq!(w.call(EPOLL_CTL, &[ep, 1, r, BUF]).0, 0);
        wr
    });
    let writers = writers.collect();
    (ep, writers)
}

/// With more descriptors ready than a call takes, the calls that follow
/// report the others first: a descriptor always ready hides none.
#[test]
fn epoll_reports_every_ready_entry_in_turn() {
    let mut w = World::new(Arch::Aarch64);
    let (ep, writers) = epoll_of_pipes(&mut w, 5, EPOLLIN);
    for i in [0, 2, 4] {
        w.call(WRITE, &[writers[i], BUF, 1]);
    }
    let mut seen = Vec::new();
    for _ in 0..3 {
        assert_eq!(w.call(EPOLL_PWAIT, &[ep, OUT, 2, 0, 0]).0, 2);
        seen.push([w.peek(OUT + 8, 1)[0], w.peek(OUT + 24, 1)[0]]);
    }
    assert_eq!(seen, [[0, 2], [4, 0], [2, 4]]);
}

/// Errors and hang-ups are reported whatever events an entry asks for, none
/// included, but not for a one-shot entry that fired.
#[test]
fn epoll_reports_hang_ups_to_an_entry_without_events() {
    let mut w = World::new(Arch::Aarch64);
    let (ep, writers) = epoll_of_pipes(&mut w, 1, 0);
    w.call(WRITE, &[writers[0], BUF, 1]);
    let wait = [ep, OUT, 4, 0, 0];
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 0, "readable is not asked for");
    w.call(CLOSE, &[writers[0]]);
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 1);
    assert_eq!(w.peek(OUT, 4), 0x10u32.to_le_bytes(), "EPOLLHUP");
    let (ep, writers) = epoll_of_pipes(&mut w, 1, EPOLLONESHOT);
    w.call(CLOSE, &[writers[0]]);
    let wait = [ep, OUT, 4, 0, 0];
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 1);
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 0, "one-shot");
}

/// Whether an entry of [`epoll_of_counter`] is reported now.
fn reported(w: &mut World, ep: u64) -> bool {
    w.call(EPOLL_PWAIT, &[ep, OUT, 4, 0, 0]).0 == 1
}

/// An event counter, and an `epoll` instance with it as an entry of `events`.
fn epoll_of_counter(w: &mut World, events: u32) -> (u64, u64) {
    let counter = w.call(EVENTFD2, &[0, 0]).0 as u64;
    let ep = w.call(EPOLL_CREATE1, &[0]).0 as u64;
    assert_eq!(epoll_ctl(w, ep, 1, counter, events), 0);
    (counter, ep)
}

fn epoll_ctl(w: &mut World, ep: u64, op: u64, fd: u64, events: u32) -> i64 {
    w.poke(BUF, &u64::from(events).to_le_bytes());
    w.call(EPOLL_CTL, &[ep, op, fd, BUF]).0
}

fn add_one(w: &mut World, counter: u64) {
    w.poke(BUF, &1u64.to_le_bytes());
    assert_eq!(w.call(WRITE, &[counter, BUF, 8]).0, 8);
}

/// An edge-triggered entry is reported at a change and not again before the
/// next one, though it stays ready: a wait then waits (spec `linux-abi`,
/// waiting on descriptors).
#[test]
fn epoll_reports_an_edge_once() {
    let mut w = World::new(Arch::Aarch64);
    let (counter, ep) = epoll_of_counter(&mut w, EPOLLIN | EPOLLET);
    assert!(!reported(&mut w, ep), "nothing in it yet");
    for _ in 0..2 {
        add_one(&mut w, counter); // the second while it is ready already
        assert!(reported(&mut w, ep));
        assert!(!reported(&mut w, ep));
    }
    let wait = [ep, OUT, 4, 20, 0];
    assert_eq!(w.waits(EPOLL_PWAIT, &wait), Some(Some(20 * MS)));
    w.deadline = None;
    let again = w.call(DUP, &[counter]).0 as u64;
    add_one(&mut w, again);
    assert!(reported(&mut w, ep), "written through another descriptor");
    assert_eq!(epoll_ctl(&mut w, ep, 3, counter, EPOLLIN | EPOLLET), 0);
    assert!(reported(&mut w, ep), "changed while ready");
    let second = w.call(EVENTFD2, &[0, 0]).0 as u64;
    add_one(&mut w, second);
    assert!(reported(&mut w, ep), "one more than Linux gives");
    assert!(!reported(&mut w, ep));
    let other = w.call(EPOLL_CREATE1, &[0]).0 as u64;
    assert_eq!(epoll_ctl(&mut w, other, 1, counter, EPOLLIN | EPOLLET), 0);
    assert!(reported(&mut w, other), "added while ready");
    assert!(!reported(&mut w, other));
}

/// So is the end of a pipe, and its other end closed.
#[test]
fn epoll_reports_edges_of_pipes() {
    let mut w = World::new(Arch::Aarch64);
    let (ep, writers) = epoll_of_pipes(&mut w, 1, EPOLLIN | EPOLLET);
    for _ in 0..2 {
        w.call(WRITE, &[writers[0], BUF, 1]);
        assert!(reported(&mut w, ep));
        assert!(!reported(&mut w, ep));
    }
    w.call(CLOSE, &[writers[0]]);
    assert!(reported(&mut w, ep));
    assert!(!reported(&mut w, ep));
}

/// A one-shot entry stays off after its edge until it is changed.
#[test]
fn epoll_reports_a_one_shot_edge_when_asked_again() {
    const EVENTS: u32 = EPOLLIN | EPOLLET | EPOLLONESHOT;
    let mut w = World::new(Arch::Aarch64);
    let (counter, ep) = epoll_of_counter(&mut w, EVENTS);
    add_one(&mut w, counter);
    assert!(reported(&mut w, ep));
    add_one(&mut w, counter);
    assert!(!reported(&mut w, ep), "off");
    assert_eq!(epoll_ctl(&mut w, ep, 3, counter, EVENTS), 0);
    assert!(reported(&mut w, ep));
}

/// Of edges that do not fit an answer, the next call gives the others; one
/// whose event could not be written to the cell is given again.
#[test]
fn epoll_loses_no_edge() {
    let mut w = World::new(Arch::Aarch64);
    let (ep, writers) = epoll_of_pipes(&mut w, 3, EPOLLIN | EPOLLET);
    for wr in writers {
        w.call(WRITE, &[wr, BUF, 1]);
    }
    assert_eq!(w.call(EPOLL_PWAIT, &[ep, 8, 4, 0, 0]).0, -14, "EFAULT");
    assert_eq!(w.call(EPOLL_PWAIT, &[ep, OUT, 2, 0, 0]).0, 2);
    let first = [w.peek(OUT + 8, 1)[0], w.peek(OUT + 24, 1)[0]];
    assert_eq!(w.call(EPOLL_PWAIT, &[ep, OUT, 2, 0, 0]).0, 1);
    assert_eq!((first, w.peek(OUT + 8, 1)[0]), ([0, 1], 2));
    assert_eq!(w.call(EPOLL_PWAIT, &[ep, OUT, 2, 0, 0]).0, 0);
}

/// A cell and its fork wait on the `epoll` instance they share: each gets a
/// report of its own, and waiting copies no tables.
#[test]
fn a_fork_has_edges_of_its_own() {
    let mut w = World::new(Arch::Aarch64);
    let (counter, ep) = epoll_of_counter(&mut w, EPOLLIN | EPOLLET);
    add_one(&mut w, counter);
    let mut fork = w.fs.clone();
    for _ in 0..2 {
        assert!(reported(&mut w, ep));
        assert!(!reported(&mut w, ep));
        std::mem::swap(&mut w.fs, &mut fork);
    }
    assert!(w.fs.shares_with(&fork), "none was copied");
    add_one(&mut w, counter);
    assert!(reported(&mut w, ep), "its own change");
    std::mem::swap(&mut w.fs, &mut fork);
    assert!(!reported(&mut w, ep), "nothing of the other's");
}

/// A change is one of every ready entry, as the cell counts them together:
/// two threads that wait, one after the other here, are then told of the
/// counter written and of the pipe that stays closed. Linux tells of the
/// counter alone. Each is told of once.
#[test]
fn a_change_is_an_edge_of_what_else_is_ready_too() {
    let mut w = World::new(Arch::Aarch64);
    let (ep, writers) = epoll_of_pipes(&mut w, 1, EPOLLIN | EPOLLET);
    w.call(CLOSE, &[writers[0]]);
    let counter = w.call(EVENTFD2, &[0, 0]).0 as u64;
    assert_eq!(epoll_ctl(&mut w, ep, 1, counter, EPOLLIN | EPOLLET), 0);
    let wait = [ep, OUT, 1, 0, 0];
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 1, "the closed pipe");
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 0);
    add_one(&mut w, counter);
    let mut told = [(); 2].map(|()| {
        assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 1);
        u32::from_le_bytes(w.peek(OUT, 4).try_into().unwrap())
    });
    told.sort_unstable();
    assert_eq!(
        told,
        [EPOLLIN, 0x10],
        "the counter, and EPOLLHUP of the pipe"
    );
    assert_eq!(w.call(EPOLL_PWAIT, &wait).0, 0);
}

/// A connection in one cell, its two ends listed one in each of two `epoll`
/// instances for both edges: `[(end, instance); 2]`.
fn connection_with_edges(w: &mut World, port: u16) -> [(u64, u64); 2] {
    let l = w.tcp_listener(port);
    let c = w.tcp_connect(port);
    let s = w.call(ACCEPT4, &[l, 0, 0, O_NONBLOCK]).0 as u64;
    w.call(FCNTL, &[c, 4, O_NONBLOCK]);
    let ends = [c, s].map(|end| (end, w.call(EPOLL_CREATE1, &[0]).0 as u64));
    for (end, ep) in ends {
        let events = EPOLLIN | EPOLLOUT | EPOLLET;
        assert_eq!(epoll_ctl(w, ep, 1, end, events), 0);
    }
    ends
}

/// The events of the one entry of `ep`, 0 if it is not reported.
fn edge(w: &mut World, ep: u64) -> u32 {
    match w.call(EPOLL_PWAIT, &[ep, OUT, 4, 0, 0]).0 {
        0 => 0,
        n => {
            assert_eq!(n, 1);
            u32::from_le_bytes(w.peek(OUT, 4).try_into().unwrap())
        }
    }
}

/// An idle connection is reported once, though it can always be written to;
/// then at each change of its own, with all that is ready (change
/// `report-socket-edges`).
#[test]
fn epoll_reports_an_edge_of_a_socket_once() {
    let mut w = World::new(Arch::Aarch64);
    let [(c, at_c), (s, at_s)] = connection_with_edges(&mut w, 7000);
    let [(other, at_other), _] = connection_with_edges(&mut w, 7001);
    for ep in [at_c, at_s, at_other] {
        assert_eq!([edge(&mut w, ep), edge(&mut w, ep)], [EPOLLOUT, 0]);
    }
    for _ in 0..2 {
        // The second while the first is unread.
        assert_eq!(w.send(c, b"x"), 1);
        let both = EPOLLIN | EPOLLOUT;
        assert_eq!([edge(&mut w, at_s), edge(&mut w, at_s)], [both, 0]);
    }
    assert_eq!(edge(&mut w, at_c), 0, "sending is no edge of the sender");
    assert_eq!(w.recv(s, 1), Ok(b"x".to_vec()));
    assert_eq!([edge(&mut w, at_s), edge(&mut w, at_c)], [0, 0]);
    // Room again after a full queue.
    let full = [b'y'; 256];
    while w.send(c, &full) > 0 {}
    assert_eq!(edge(&mut w, at_c), 0, "no room");
    while w.recv(s, 256).is_ok_and(|data| !data.is_empty()) {}
    assert_eq!([edge(&mut w, at_c), edge(&mut w, at_c)], [EPOLLOUT, 0]);
    assert_eq!(edge(&mut w, at_other), 0, "another connection's changes");
    let _ = edge(&mut w, at_s);
    assert_eq!(w.call(SHUTDOWN, &[c, 1]).0, 0);
    let end = EPOLLIN | EPOLLOUT;
    assert_eq!([edge(&mut w, at_s), edge(&mut w, at_s)], [end, 0]);
    w.call(CLOSE, &[other]);
}

/// A socket listed before it connects, and one opened under the numbers of a
/// closed one, are told of.
#[test]
fn epoll_reports_a_new_socket_under_old_numbers() {
    let mut w = World::new(Arch::Aarch64);
    let _l = w.tcp_listener(7000);
    let ep = w.call(EPOLL_CREATE1, &[0]).0 as u64;
    let mut last = None;
    for _ in 0..3 {
        let c = w.call(SOCKET, &[2, 1, 0]).0 as u64;
        assert_eq!(*last.get_or_insert(c), c, "the same number");
        assert_eq!(epoll_ctl(&mut w, ep, 1, c, EPOLLOUT | EPOLLET), 0);
        let _ = edge(&mut w, ep); // not connected: `EPOLLHUP`
        w.poke(ADDR, &sin([127, 0, 0, 1], 7000));
        assert_eq!(w.call(CONNECT, &[c, ADDR, 16]).0, 0);
        assert_eq!([edge(&mut w, ep), edge(&mut w, ep)], [EPOLLOUT, 0]);
        w.call(CLOSE, &[c]);
    }
}

#[test]
fn tcp_over_loopback_in_one_cell() {
    let mut w = World::new(Arch::Aarch64);
    let l = w.tcp_listener(7000);
    let c = w.tcp_connect(7000);
    w.poke(LEN, &int(16));
    let s = w.call(ACCEPT4, &[l, ADDR, LEN, 0]).0 as u64;
    assert!(s > c, "a new descriptor: {s}");
    let peer = w.peek(ADDR, 16);
    assert_eq!(&peer[..2], &[2, 0]);
    assert_eq!(&peer[4..8], &[127, 0, 0, 1]);
    assert_eq!(w.peek(LEN, 4), int(16));
    assert_eq!(w.send(c, b"ping"), 4);
    assert_eq!(w.recv(s, 100), Ok(b"ping".to_vec()));
    assert_eq!(
        w.waits(READ, &[s, BUF, 100]),
        Some(None),
        "nothing more yet"
    );
    w.poke(LEN, &int(16));
    assert_eq!(w.call(GETSOCKNAME, &[s, ADDR, LEN]).0, 0);
    assert_eq!(w.peek(ADDR, 8), sin([127, 0, 0, 1], 7000)[..8]);
    w.poke(LEN, &int(16));
    assert_eq!(w.call(GETPEERNAME, &[c, ADDR, LEN]).0, 0);
    assert_eq!(w.peek(ADDR, 8), sin([127, 0, 0, 1], 7000)[..8]);
    assert_eq!(w.call(SHUTDOWN, &[c, 1]).0, 0);
    assert_eq!(w.recv(s, 100), Ok(vec![]), "end of the stream");
    assert_eq!(w.call(GETPEERNAME, &[l, ADDR, LEN]).0, -ENOTCONN);
    let open = w.net.open();
    w.call(CLOSE, &[s]);
    assert_eq!(
        w.net.open(),
        open - 1,
        "closing the last descriptor closes the socket"
    );
    w.call(FCNTL, &[l, 4, O_NONBLOCK]);
    assert_eq!(w.call(ACCEPT4, &[l, 0, 0, 0]).0, -EAGAIN);
}

#[test]
fn tcp_between_two_cells_shares_the_network() {
    let mut server = World::new(Arch::Aarch64);
    let mut client = World::new(Arch::X86_64);
    let l = server.tcp_listener(8080);
    core::mem::swap(&mut server.net, &mut client.net);
    let c = client.call(41, &[2, 1, 0]).0 as u64; // x86_64 socket
    client.poke(ADDR, &sin([127, 0, 0, 1], 8080));
    assert_eq!(client.call(42, &[c, ADDR, 16]).0, 0); // x86_64 connect
    client.poke(BUF, b"hello");
    assert_eq!(client.call(1, &[c, BUF, 5]).0, 5);
    core::mem::swap(&mut server.net, &mut client.net);
    let s = server.call(ACCEPT4, &[l, 0, 0, 0]).0 as u64;
    assert_eq!(server.recv(s, 10), Ok(b"hello".to_vec()));
}

/// A connection the cell has no descriptor, socket or memory left for waits
/// on: the next `accept` with room takes it, first come first served.
#[test]
fn a_connection_accept_has_no_room_for_waits() {
    let mut w = World::new(Arch::Aarch64);
    let l = w.tcp_listener(7100);
    assert_eq!(w.call(FCNTL, &[l, 4, O_NONBLOCK]).0, 0);
    let (a, _b) = (w.tcp_connect(7100), w.tcp_connect(7100));
    assert_eq!(w.send(a, b"first"), 5);
    let accept = |w: &mut World| w.call(ACCEPT4, &[l, 0, 0, O_NONBLOCK]).0;
    w.fs.set_limits(64, 3);
    assert_eq!(accept(&mut w), -23, "ENFILE: three sockets are open");
    w.fs.set_limits(6, 64);
    assert_eq!(accept(&mut w), -24, "EMFILE: 0 to 5 are open");
    w.fs.set_limits(64, 64);
    w.frames.kernel_limit = w.frames.kernel;
    assert_eq!(accept(&mut w), -12, "ENOMEM");
    w.frames.kernel_limit = u64::MAX;
    let first = accept(&mut w);
    assert!(first >= 0, "{first}");
    assert_eq!(w.recv(first as u64, 64), Ok(b"first".to_vec()));
    assert!(accept(&mut w) >= 0, "the second");
    assert_eq!(accept(&mut w), -EAGAIN, "both were taken");
}

#[test]
fn non_blocking_connect_is_in_progress_and_writable() {
    let mut w = World::new(Arch::Aarch64);
    w.tcp_listener(7001);
    let c = w.call(SOCKET, &[2, 1 | O_NONBLOCK, 0]).0 as u64;
    w.poke(ADDR, &sin([127, 0, 0, 1], 7001));
    assert_eq!(w.call(CONNECT, &[c, ADDR, 16]).0, -EINPROGRESS);
    assert_eq!(w.call(CONNECT, &[c, ADDR, 16]).0, -106, "EISCONN");
    w.poke(LEN, &int(4));
    assert_eq!(w.call(GETSOCKOPT, &[c, 1, 4, OUT, LEN]).0, 0, "SO_ERROR");
    assert_eq!(w.peek(OUT, 4), int(0));
}

#[test]
fn socket_errors_follow_linux() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(SOCKET, &[10, 1, 0]).0, -EAFNOSUPPORT, "IPv6");
    assert_eq!(w.call(SOCKET, &[2, 3, 0]).0, -ESOCKTNOSUPPORT, "raw");
    assert_eq!(
        w.call(SOCKET, &[2, 1, 17]).0,
        -EPROTONOSUPPORT,
        "TCP over UDP"
    );
    let c = w.call(SOCKET, &[2, 1, 0]).0 as u64;
    w.poke(ADDR, &sin([127, 0, 0, 1], 9));
    assert_eq!(w.call(CONNECT, &[c, ADDR, 16]).0, -111, "ECONNREFUSED");
    w.poke(ADDR, &sin([10, 0, 0, 1], 9));
    // Egress `none`, every cell's default (design D7 of `add-cell-hierarchy`).
    assert_eq!(w.call(CONNECT, &[c, ADDR, 16]).0, -13, "EACCES");
    assert_eq!(
        w.services.denied,
        [(w.cell.id, rhizo_net::Proto::Tcp, [10, 0, 0, 1], 9)],
        "reported for the audit log"
    );
    // Egress `full`, the host opened the address, and the kernel has no card.
    w.net.set_floor(&[], &[lan()]).unwrap();
    w.net.set_egress(w.cell.id, rhizo_net::Egress::Full);
    assert_eq!(w.call(CONNECT, &[c, ADDR, 16]).0, -101, "ENETUNREACH");
    assert_eq!(w.call(BIND, &[c, ADDR, 16]).0, -99, "EADDRNOTAVAIL");
    assert_eq!(w.call(CONNECT, &[c, ADDR, 8]).0, -EINVAL, "short address");
    assert_eq!(w.call(LISTEN, &[0, 1]).0, -ENOTSOCK);
    assert_eq!(w.call(LISTEN, &[77, 1]).0, -EBADF);
    assert_eq!(w.call(READ, &[c, BUF, 1]).0, -ENOTCONN);
    w.tcp_listener(9);
    let d = w.call(SOCKET, &[2, 1, 0]).0 as u64;
    w.poke(ADDR, &sin([127, 0, 0, 1], 9));
    assert_eq!(w.call(BIND, &[d, ADDR, 16]).0, -EADDRINUSE);
}

#[test]
fn udp_datagrams_with_addresses() {
    let mut w = World::new(Arch::Aarch64);
    let a = w.call(SOCKET, &[2, 2, 0]).0 as u64;
    let b = w.call(SOCKET, &[2, 2, 0]).0 as u64;
    w.poke(ADDR, &sin([127, 0, 0, 1], 5353));
    assert_eq!(w.call(BIND, &[b, ADDR, 16]).0, 0);
    w.poke(BUF, b"datagram");
    assert_eq!(w.call(SENDTO, &[a, BUF, 8, 0, ADDR, 16]).0, 8);
    w.poke(LEN, &int(16));
    assert_eq!(
        w.call(RECVFROM, &[b, OUT, 4, 0x20, ADDR + 32, LEN]).0,
        8,
        "MSG_TRUNC: full length"
    );
    assert_eq!(w.peek(OUT, 4), b"data");
    assert_eq!(w.peek(ADDR + 32 + 4, 4), [127, 0, 0, 1]);
    // sendmsg with two buffers, recvmsg into two buffers.
    let iov = [BUF, 3, BUF + 3, 5].map(u64::to_le_bytes).concat();
    w.poke(DATA + 0x600, &iov);
    let mut hdr = vec![0u8; 56];
    hdr[..8].copy_from_slice(&ADDR.to_le_bytes());
    hdr[8..12].copy_from_slice(&16u32.to_le_bytes());
    hdr[16..24].copy_from_slice(&(DATA + 0x600).to_le_bytes());
    hdr[24..32].copy_from_slice(&2u64.to_le_bytes());
    w.poke(DATA + 0x700, &hdr);
    assert_eq!(w.call(SENDMSG, &[a, DATA + 0x700, 0]).0, 8);
    let iov = [OUT, 2, OUT + 0x10, 2].map(u64::to_le_bytes).concat();
    w.poke(DATA + 0x600, &iov);
    hdr[..8].copy_from_slice(&(ADDR + 64).to_le_bytes());
    w.poke(DATA + 0x700, &hdr);
    assert_eq!(w.call(RECVMSG, &[b, DATA + 0x700, 0]).0, 4);
    assert_eq!(w.peek(OUT, 2), b"da");
    assert_eq!(w.peek(OUT + 0x10, 2), b"ta");
    assert_eq!(
        w.peek(DATA + 0x700 + 48, 4),
        0x20u32.to_le_bytes(),
        "MSG_TRUNC"
    );
    assert_eq!(
        w.peek(DATA + 0x700 + 8, 4),
        16u32.to_le_bytes(),
        "name length"
    );
    assert_eq!(
        w.call(RECVFROM, &[b, OUT, 4, 0x40, 0, 0]).0,
        -EAGAIN,
        "MSG_DONTWAIT"
    );
}

#[test]
fn unix_sockets_are_named_by_files() {
    let mut w = World::new(Arch::Aarch64);
    let l = w.call(SOCKET, &[1, 1, 0]).0 as u64;
    let path = sun(b"sock");
    w.poke(ADDR, &path);
    assert_eq!(w.call(BIND, &[l, ADDR, path.len() as u64]).0, 0);
    assert_eq!(w.call(LISTEN, &[l, 4]).0, 0);
    w.poke(OUT, b"sock\0");
    assert_eq!(w.call(NEWFSTATAT, &[AT_FDCWD, OUT, BUF, 0]).0, 0);
    let mode = u32::from_le_bytes(w.peek(BUF + 16, 4).try_into().unwrap());
    assert_eq!(mode & 0o170_000, 0o140_000, "a socket file");
    let c = w.call(SOCKET, &[1, 1, 0]).0 as u64;
    assert_eq!(w.call(CONNECT, &[c, ADDR, path.len() as u64]).0, 0);
    let s = w.call(ACCEPT4, &[l, 0, 0, 0]).0 as u64;
    assert_eq!(w.send(s, b"unix"), 4);
    assert_eq!(w.recv(c, 10), Ok(b"unix".to_vec()));
    w.poke(LEN, &int(110));
    assert_eq!(w.call(GETPEERNAME, &[c, OUT, LEN]).0, 0);
    assert_eq!(w.peek(OUT, path.len()), path);
    let again = w.call(SOCKET, &[1, 1, 0]).0 as u64;
    assert_eq!(
        w.call(BIND, &[again, ADDR, path.len() as u64]).0,
        -EADDRINUSE
    );
    w.call(CLOSE, &[l]);
    assert_eq!(w.call(CONNECT, &[again, ADDR, path.len() as u64]).0, -111);
    let other = sun(b"none");
    w.poke(ADDR, &other);
    assert_eq!(
        w.call(CONNECT, &[again, ADDR, other.len() as u64]).0,
        -ENOENT
    );
    assert_eq!(w.call(SOCKETPAIR, &[1, 1, 0, OUT]).0, 0);
    let (x, y) = w.fds_at(OUT);
    assert_eq!(w.send(x, b"pair"), 4);
    assert_eq!(w.recv(y, 10), Ok(b"pair".to_vec()));
}

#[test]
fn socket_options_are_kept_and_reported() {
    let mut w = World::new(Arch::Aarch64);
    let s = w.call(SOCKET, &[2, 1, 0]).0 as u64;
    let get = |w: &mut World, level: u64, name: u64| -> i32 {
        w.poke(LEN, &int(4));
        assert_eq!(w.call(GETSOCKOPT, &[s, level, name, OUT, LEN]).0, 0);
        i32::from_le_bytes(w.peek(OUT, 4).try_into().unwrap())
    };
    w.poke(BUF, &int(1));
    assert_eq!(w.call(SETSOCKOPT, &[s, 1, 2, BUF, 4]).0, 0);
    assert_eq!(get(&mut w, 1, 2), 1, "SO_REUSEADDR");
    w.poke(BUF, &int(65536));
    assert_eq!(w.call(SETSOCKOPT, &[s, 1, 8, BUF, 4]).0, 0);
    assert_eq!(
        get(&mut w, 1, 8),
        131_072,
        "SO_RCVBUF is doubled, as Linux does"
    );
    assert_eq!(get(&mut w, 1, 3), 1, "SO_TYPE");
    assert_eq!(get(&mut w, 1, 39), 2, "SO_DOMAIN");
    assert_eq!(get(&mut w, 1, 30), 0, "SO_ACCEPTCONN");
    w.poke(BUF, &int(1));
    assert_eq!(w.call(SETSOCKOPT, &[s, 6, 1, BUF, 4]).0, 0);
    assert_eq!(get(&mut w, 6, 1), 1, "TCP_NODELAY");
    assert_eq!(w.call(SETSOCKOPT, &[s, 1, 99, BUF, 4]).0, -ENOPROTOOPT);
    assert_eq!(
        w.call(SETSOCKOPT, &[s, 1, 2, BUF, 2]).0,
        -EINVAL,
        "short value"
    );
}

#[test]
fn receive_timeout_bounds_a_blocking_receive() {
    let mut w = World::new(Arch::Aarch64);
    let l = w.tcp_listener(7002);
    let _c = w.tcp_connect(7002);
    let s = w.call(ACCEPT4, &[l, 0, 0, 0]).0 as u64;
    w.poke(BUF, &[0i64.to_le_bytes(), 10_000i64.to_le_bytes()].concat()); // 10 ms
    assert_eq!(w.call(SETSOCKOPT, &[s, 1, 20, BUF, 16]).0, 0);
    w.services.clock = 7;
    assert_eq!(w.waits(READ, &[s, BUF, 1]), Some(Some(7 + 10 * MS)));
    w.services.clock = 7 + 10 * MS;
    assert_eq!(w.call(READ, &[s, BUF, 1]).0, -EAGAIN, "timed out");
}

#[test]
fn only_calls_on_sockets_reach_them() {
    let mut w = World::new(Arch::Aarch64);
    w.call(PIPE2, &[OUT, 0]);
    let (r, wr) = w.fds_at(OUT);
    w.send(wr, b"abc");
    assert_eq!(w.call(READ, &[r, BUF, 3]).0, 3);
    let e = w.call(EVENTFD2, &[1, 0]).0 as u64;
    let ep = w.call(EPOLL_CREATE1, &[0]).0 as u64;
    w.poke(BUF, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(w.call(EPOLL_CTL, &[ep, 1, e, BUF]).0, 0);
    assert_eq!(w.call(EPOLL_PWAIT, &[ep, BUF, 4, 0, 0]).0, 1);
    assert!(!w.used_net, "pipes, counters and epoll without sockets");
    assert!(w.call(SOCKET, &[2, 1, 0]).0 >= 0);
    assert!(w.used_net);
}

/// Hostile (finding S25): what another cell binds does not move a cell's
/// ephemeral ports. Each cell's calls take them from its own cursor
/// (design D2 of `close-cross-cell-leaks`); with the one counter all cells
/// shared, the observer's second port would be 101 past its first.
#[test]
fn another_cells_binds_do_not_show_in_my_ports() {
    fn bound(w: &mut World) -> (u64, u16) {
        let s = w.call(SOCKET, &[2, 1, 0]).0 as u64;
        w.poke(ADDR, &sin([127, 0, 0, 1], 0));
        assert_eq!(w.call(BIND, &[s, ADDR, 16]).0, 0);
        w.poke(LEN, &int(16));
        assert_eq!(w.call(GETSOCKNAME, &[s, OUT, LEN]).0, 0);
        let a = w.peek(OUT, 4);
        (s, u16::from_be_bytes([a[2], a[3]]))
    }
    let mut observer = World::new(Arch::Aarch64);
    let mut neighbour = World::new(Arch::Aarch64);
    neighbour.cell.id = 6;
    let (_, first) = bound(&mut observer);
    core::mem::swap(&mut observer.net, &mut neighbour.net);
    for _ in 0..100 {
        let (s, _) = bound(&mut neighbour);
        assert_eq!(neighbour.call(CLOSE, &[s]).0, 0);
    }
    core::mem::swap(&mut observer.net, &mut neighbour.net);
    let (_, second) = bound(&mut observer);
    let next = if first == *rhizo_net::EPHEMERAL.end() {
        *rhizo_net::EPHEMERAL.start()
    } else {
        first + 1
    };
    assert_eq!(second, next);
    // A listener and a connection take theirs from the same cursor.
    let l = observer.call(SOCKET, &[2, 1, 0]).0 as u64;
    assert_eq!(observer.call(LISTEN, &[l, 8]).0, 0);
    observer.poke(LEN, &int(16));
    assert_eq!(observer.call(GETSOCKNAME, &[l, OUT, LEN]).0, 0);
    let a = observer.peek(OUT, 4);
    assert_eq!(u16::from_be_bytes([a[2], a[3]]), next + 1);
}

/// A write to a pipe without a reader, or a send on a stream socket shut
/// for writing, returns `EPIPE` and raises `SIGPIPE` on the writing thread
/// (change `add-signals`, design D7), unless `MSG_NOSIGNAL` or an ignored
/// `SIGPIPE`.
#[test]
fn broken_pipes_raise_sigpipe() {
    use rhizo_cell::signals::{SIG_IGN, SIGPIPE, bit};
    let pending = |w: &World| {
        let tid = w.cell.threads.current().tid;
        w.cell
            .signals
            .as_deref()
            .map_or(0, |s| s.pending_for(tid) & bit(SIGPIPE))
    };
    let mut w = World::new(Arch::Aarch64);
    w.call(PIPE2, &[OUT, 0]);
    let (r, wr) = w.fds_at(OUT);
    w.call(CLOSE, &[r]);
    w.poke(SEND, b"x");
    assert_eq!(w.call(WRITE, &[wr, SEND, 1]), (-EPIPE, Outcome::Signal));
    assert_ne!(pending(&w), 0, "SIGPIPE pending for the writer");
    // Ignored: `EPIPE` alone.
    let mut w = World::new(Arch::Aarch64);
    w.poke(DATA, &SIG_IGN.to_le_bytes());
    w.call(134, &[SIGPIPE.into(), DATA, 0, 8]);
    w.call(PIPE2, &[OUT, 0]);
    let (r, wr) = w.fds_at(OUT);
    w.call(CLOSE, &[r]);
    w.poke(SEND, b"x");
    assert_eq!(w.call(WRITE, &[wr, SEND, 1]), (-EPIPE, Outcome::Resume));
    assert_eq!(pending(&w), 0);
    // A stream socket shut for writing: with and without MSG_NOSIGNAL.
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(SOCKETPAIR, &[1, 1, 0, OUT]).0, 0);
    let (a, _) = w.fds_at(OUT);
    assert_eq!(w.call(SHUTDOWN, &[a, 1]).0, 0);
    w.poke(SEND, b"x");
    let nosignal = 0x4000;
    assert_eq!(
        w.call(SENDTO, &[a, SEND, 1, nosignal, 0, 0]),
        (-EPIPE, Outcome::Resume)
    );
    assert_eq!(pending(&w), 0, "MSG_NOSIGNAL");
    assert_eq!(
        w.call(SENDTO, &[a, SEND, 1, 0, 0, 0]),
        (-EPIPE, Outcome::Signal)
    );
    assert_ne!(pending(&w), 0);
}

/// What the card takes for a connection, or for a UDP socket at its first
/// datagram, is asked of the kernel when it is taken: a cell without a
/// memory limit is refused if the kernel is short, and one with a limit has
/// it set aside.
#[test]
fn the_card_takes_memory_the_kernel_has() {
    for limited in [false, true] {
        let mut w = World::new(Arch::Aarch64);
        let mut link = rhizo_hal::testing::QueueLink::default();
        let config = rhizo_net::WireConfig::Static {
            addr: [10, 0, 0, 2],
            prefix: 24,
            gateway: None,
        };
        w.net.attach(&mut link, config, 0, 7);
        w.net.set_floor(&[], &[lan()]).unwrap();
        w.net.set_egress(w.cell.id, rhizo_cap::Egress::Full);
        if limited {
            w.frames.metered = Some((0, 1024));
        }
        w.poke(ADDR, &sin([10, 0, 0, 1], 80));
        let tcp = w.call(SOCKET, &[2, 1 | O_NONBLOCK, 0]).0 as u64;
        let udp = w.call(SOCKET, &[2, 2 | O_NONBLOCK, 0]).0 as u64;
        w.services.room = Some(4096);
        let send = [udp, DATA, 8, 0, ADDR, 16];
        if !limited {
            assert_eq!(w.call(CONNECT, &[tcp, ADDR, 16]).0, -12, "ENOMEM");
            assert_eq!(w.call(SENDTO, &send).0, -12, "ENOMEM");
            w.services.room = None;
        }
        assert_eq!(w.call(SENDTO, &send).0, 8);
        assert_eq!(w.call(CONNECT, &[tcp, ADDR, 16]).0, -115);
    }
}

/// A connection through the card that is still closing counts as one of its
/// cell's sockets, and gives way to those the cell opens.
#[test]
fn closing_connections_make_room_for_sockets() {
    let mut w = World::new(Arch::Aarch64);
    let mut link = rhizo_hal::testing::QueueLink::default();
    let config = rhizo_net::WireConfig::Static {
        addr: [10, 0, 0, 2],
        prefix: 24,
        gateway: None,
    };
    w.net.attach(&mut link, config, 0, 7);
    w.net.set_floor(&[], &[lan()]).unwrap();
    w.net.set_egress(w.cell.id, rhizo_cap::Egress::Full);
    w.fs.set_limits(64, 1);
    w.poke(ADDR, &sin([10, 0, 0, 1], 80));
    // The card is never polled, so none of them is ever done.
    for _ in 0..300 {
        let s = w.call(SOCKET, &[2, 1 | O_NONBLOCK, 0]).0;
        assert!(s >= 0, "{s}");
        assert!(!w.net.wire_busy(), "the last one made room");
        let connected = w.call(CONNECT, &[s as u64, ADDR, 16]).0;
        assert_eq!(connected, -115, "EINPROGRESS");
        assert_eq!(w.call(SOCKET, &[2, 1, 0]).0, -23, "ENFILE: one is open");
        assert_eq!(w.call(CLOSE, &[s as u64]).0, 0);
    }
}

/// A cell whose first thread waits in a call, and a second thread.
struct Two {
    w: World,
    first: u32,
    second: u32,
    /// The first thread's call, and the program counter after it.
    made: (u64, Vec<u64>, u64),
}

impl Two {
    fn new() -> Self {
        Self::of(World::new(Arch::Aarch64))
    }

    /// The thread `w` has, and a second.
    fn of(mut w: World) -> Self {
        let first = w.cell.threads.current().tid;
        let second = w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
        Self {
            w,
            first,
            second,
            made: (0, Vec::new(), 0),
        }
    }

    /// Descriptors with nothing to read and no room to write that the
    /// first call waits on: the end it uses and the other one.
    fn stuck_pipe(&mut self, write: bool) -> (u64, u64) {
        assert_eq!(self.w.call(PIPE2, &[OUT, 0]).0, 0);
        let (r, wr) = self.w.fds_at(OUT);
        if write {
            self.fill(wr);
            return (wr, r);
        }
        (r, wr)
    }

    fn stuck_stream(&mut self, write: bool) -> (u64, u64) {
        assert_eq!(self.w.call(SOCKETPAIR, &[1, 1, 0, OUT]).0, 0);
        let (a, b) = self.w.fds_at(OUT);
        if write {
            self.fill(a);
        }
        (a, b)
    }

    fn fill(&mut self, fd: u64) {
        self.w.call(FCNTL, &[fd, 4, O_NONBLOCK]);
        while self.w.call(WRITE, &[fd, DATA, 0x800]).0 > 0 {}
        self.w.call(FCNTL, &[fd, 4, 0]);
    }

    /// The first thread makes a call that waits, and is woken to make it
    /// again; the second runs before it does.
    fn waits_in(&mut self, nr: u64, args: &[u64]) {
        self.waits_or_woken(true, nr, args);
    }

    /// [`waits_in`](Self::waits_in), woken or still waiting.
    fn waits_or_woken(&mut self, woken: bool, nr: u64, args: &[u64]) {
        self.made = (nr, args.to_vec(), self.w.cell.regs().pc);
        assert_eq!(self.w.call(nr, args).1, Outcome::Block);
        if !woken {
            self.w
                .cell
                .threads
                .block(rhizo_cell::threads::Wait::Io { until: None });
        }
        assert!(self.w.cell.threads.make_current(self.second));
    }

    /// The first thread runs again: what its call returns, made again if it
    /// is still at it.
    fn ends_with(&mut self) -> i64 {
        assert!(self.w.cell.threads.make_current(self.first));
        let (nr, args, after) = &self.made;
        if self.w.cell.regs().pc == *after {
            return self.w.cell.regs().gpr[0] as i64;
        }
        self.w.cell.regs_mut().pc = *after;
        self.w.call(*nr, args).0
    }
}

/// Woken or not, and on a stream socket or a pipe.
const CASES: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

/// How another thread gives a descriptor's number to another file.
#[derive(Debug, Clone, Copy)]
enum Swap {
    CloseAndOpen,
    CloseRangeAndOpen,
    Dup3,
}

const SWAPS: [Swap; 3] = [Swap::CloseAndOpen, Swap::CloseRangeAndOpen, Swap::Dup3];

impl Two {
    /// The number `fd` names an end of another socket pair from now on;
    /// returns the pair's other end.
    fn swap(&mut self, fd: u64, how: Swap) -> u64 {
        match how {
            Swap::CloseAndOpen => assert_eq!(self.w.call(CLOSE, &[fd]).0, 0),
            Swap::CloseRangeAndOpen => {
                // Refused, or only marking it, it leaves the waiting call be.
                assert_eq!(self.w.call(CLOSE_RANGE, &[fd, fd, 8]).0, -22);
                assert_eq!(self.w.call(CLOSE_RANGE, &[fd, fd, 4]).0, 0);
                // Nor does a table of its own for one of several threads.
                assert_eq!(self.w.call(CLOSE_RANGE, &[fd, fd, 2]).0, -22);
                let ends = |t: &Self| t.w.cell.threads.iter().any(|t| t.wait == Wait::Closed);
                assert!(!ends(self));
                assert_eq!(self.w.call(CLOSE_RANGE, &[fd, fd, 0]).0, 0);
                assert!(ends(self));
            }
            Swap::Dup3 => {}
        }
        assert_eq!(self.w.call(SOCKETPAIR, &[1, 1, 0, OUT]).0, 0);
        let (a, b) = self.w.fds_at(OUT);
        match how {
            Swap::CloseAndOpen | Swap::CloseRangeAndOpen => {
                assert_eq!(a, fd, "the lowest number free")
            }
            Swap::Dup3 => assert_eq!(self.w.call(DUP3, &[a, fd, 0]).0, fd as i64),
        }
        b
    }
}

/// A thread waits to read, and another gives the descriptor's number to
/// another file: the call never takes that file's bytes.
#[test]
fn a_waiting_read_never_takes_another_files_bytes() {
    for how in SWAPS {
        for (woken, stream) in CASES {
            let mut t = Two::new();
            let (fd, _) = match stream {
                false => t.stuck_pipe(false),
                true => t.stuck_stream(false),
            };
            t.waits_or_woken(woken, READ, &[fd, BUF, 10]);
            let other = t.swap(fd, how);
            assert_eq!(t.w.send(other, b"secret"), 6);
            assert_eq!(t.ends_with(), -EBADF, "{how:?} {woken} {stream}");
            // The bytes are there for who reads that file.
            assert_eq!(t.w.recv(fd, 10), Ok(b"secret".to_vec()));
        }
    }
}

/// The same for a write: not a byte of it reaches the other file.
#[test]
fn a_waiting_write_never_reaches_another_file() {
    for how in SWAPS {
        for (woken, stream) in CASES {
            let mut t = Two::new();
            let (fd, _) = match stream {
                false => t.stuck_pipe(true),
                true => t.stuck_stream(true),
            };
            t.w.poke(SEND, b"secret");
            t.waits_or_woken(woken, WRITE, &[fd, SEND, 6]);
            let other = t.swap(fd, how);
            let ended = t.ends_with();
            t.w.call(FCNTL, &[other, 4, O_NONBLOCK]);
            assert_eq!(
                t.w.recv(other, 10),
                Err(-EAGAIN),
                "{how:?} {woken} {stream}"
            );
            assert_eq!(ended, -EBADF, "{how:?} {woken} {stream}");
        }
    }
}

/// The same for `accept`: the other listener keeps its connection.
#[test]
fn a_waiting_accept_never_takes_another_listeners_connection() {
    for woken in [false, true] {
        let mut t = Two::new();
        let l = t.w.tcp_listener(80);
        t.waits_or_woken(woken, ACCEPT4, &[l, 0, 0, 0]);
        assert_eq!(t.w.call(CLOSE, &[l]).0, 0);
        assert_eq!(t.w.tcp_listener(81), l);
        t.w.tcp_connect(81);
        assert_eq!(t.ends_with(), -EBADF);
        assert!(t.w.call(ACCEPT4, &[l, 0, 0, 0]).0 > 0);
    }
}

/// The same for `epoll_wait`: the other instance keeps its event, which is
/// given once.
#[test]
fn a_waiting_epoll_takes_no_event_of_another_instance() {
    let mut t = Two::new();
    let (empty, _) = t.stuck_pipe(false);
    let (full, wr) = t.stuck_pipe(false);
    assert_eq!(t.w.send(wr, b"x"), 1);
    let [ep, other] = [empty, full].map(|fd| {
        let ep = t.w.call(EPOLL_CREATE1, &[0]).0 as u64;
        t.w.poke(SEND, &(EPOLLIN | EPOLLONESHOT).to_le_bytes());
        assert_eq!(t.w.call(EPOLL_CTL, &[ep, 1, fd, SEND]).0, 0);
        ep
    });
    let wait = [ep, BUF, 1, u64::MAX, 0, 8];
    t.waits_in(EPOLL_PWAIT, &wait);
    assert_eq!(t.w.call(DUP3, &[other, ep, 0]).0, ep as i64);
    assert_eq!(t.ends_with(), -EBADF);
    assert_eq!(t.w.call(EPOLL_PWAIT, &wait).0, 1, "not lost");
}

/// A cell of one thread waited, and its call ended; then it makes a second
/// thread, which replaces the descriptor: the first one's next call is
/// another, and goes to the file that is there.
#[test]
fn a_call_that_ended_leaves_no_mark() {
    let mut w = World::new(Arch::Aarch64);
    assert_eq!(w.call(PIPE2, &[OUT, 0]).0, 0);
    let (fd, wr) = w.fds_at(OUT);
    assert_eq!(w.waits(READ, &[fd, BUF, 10]), Some(None));
    assert_eq!(w.send(wr, b"mine"), 4);
    assert_eq!(w.recv(fd, 10), Ok(b"mine".to_vec()), "woken, it ends");
    let mut t = Two::of(w);
    // Its registers are those of a read of `fd` from here on.
    let next = [fd, BUF, 10];
    t.w.cell.regs_mut().gpr[..3].copy_from_slice(&next);
    t.w.cell.regs_mut().gpr[8] = READ;
    assert!(t.w.cell.threads.make_current(t.second));
    let other = t.swap(fd, Swap::Dup3);
    assert_eq!(t.w.send(other, b"new"), 3);
    assert!(t.w.cell.threads.make_current(t.first));
    assert_eq!(t.w.recv(fd, 10), Ok(b"new".to_vec()));
}

/// The thread that replaced the descriptor ends, and the one in the call
/// is alone: its call is over all the same.
#[test]
fn a_call_is_over_when_who_replaced_its_file_ended() {
    let mut t = Two::new();
    let (fd, _) = t.stuck_pipe(false);
    t.waits_in(READ, &[fd, BUF, 10]);
    let other = t.swap(fd, Swap::Dup3);
    assert_eq!(t.w.send(other, b"secret"), 6);
    t.w.call(EXIT, &[0]);
    assert_eq!(t.w.cell.threads.len(), 1);
    assert_eq!(t.ends_with(), -EBADF);
    assert_eq!(t.w.recv(fd, 10), Ok(b"secret".to_vec()), "the next is made");
}

/// The cell is copied between the close and the thread's return: the call
/// is over in the copy too.
#[test]
fn a_copy_keeps_that_a_call_is_over() {
    let mut t = Two::new();
    let (fd, _) = t.stuck_pipe(false);
    t.waits_in(READ, &[fd, BUF, 10]);
    let other = t.swap(fd, Swap::Dup3);
    assert_eq!(t.w.send(other, b"secret"), 6);
    t.w.cell = t.w.cell.clone();
    t.w.fs = t.w.fs.clone();
    assert_eq!(t.ends_with(), -EBADF);
    assert_eq!(t.w.recv(fd, 10), Ok(b"secret".to_vec()), "the next is made");
}

/// Two numbers name one open file: closing one ends the calls made on it,
/// and those made on the other go on.
#[test]
fn a_closed_number_ends_only_calls_made_on_it() {
    for (on_closed, result) in [(true, -EBADF), (false, 4)] {
        let mut t = Two::new();
        let (fd, wr) = t.stuck_pipe(false);
        let twin = t.w.call(DUP, &[fd]).0 as u64;
        t.waits_in(READ, &[if on_closed { fd } else { twin }, BUF, 10]);
        assert_eq!(t.w.call(CLOSE, &[fd]).0, 0);
        assert_eq!(t.w.send(wr, b"mine"), 4);
        assert_eq!(t.ends_with(), result);
        if on_closed {
            assert_eq!(t.w.recv(twin, 10), Ok(b"mine".to_vec()), "not lost");
        }
    }
}

/// A thread that computes is not in a call, whatever its registers hold,
/// and a call on another number goes on.
#[test]
fn a_replaced_descriptor_ends_no_other_call() {
    let mut t = Two::new();
    let (kept, wr) = t.stuck_pipe(false);
    let (fd, _) = t.stuck_pipe(false);
    t.waits_in(READ, &[kept, BUF, 10]);
    t.swap(fd, Swap::Dup3);
    assert_eq!(t.w.send(wr, b"mine"), 4);
    assert_eq!(t.ends_with(), 4);
    // About to write to `fd`, the thread gets the file that is there then.
    let args = [fd, SEND, 4];
    t.w.cell.regs_mut().gpr[..3].copy_from_slice(&args);
    t.w.cell.regs_mut().gpr[8] = WRITE;
    assert!(t.w.cell.threads.make_current(t.second));
    let other = t.swap(fd, Swap::Dup3);
    assert!(t.w.cell.threads.make_current(t.first));
    assert_eq!(t.w.call(WRITE, &args).0, 4);
    assert_eq!(t.w.recv(other, 10).map(|b| b.len()), Ok(4));
}
