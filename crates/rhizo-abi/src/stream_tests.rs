//! Blocking writes to pipes and stream sockets (change
//! `complete-blocking-calls`, design D1 and D2). The other end is read in
//! the tables, so that the only thread of most tests is the one that writes.

use super::*;
use crate::tests::{DATA, World};
use proptest::prelude::*;
use rhizo_cell::signals::SIGUSR1;

// AArch64 call numbers and flags.
const FCNTL: u64 = 25;
const PIPE2: u64 = 59;
const WRITE: u64 = 64;
const WRITEV: u64 = 66;
const TGKILL: u64 = 131;
const RT_SIGACTION: u64 = 134;
const RT_SIGRETURN: u64 = 139;
const SOCKET: u64 = 198;
const SOCKETPAIR: u64 = 199;
const BIND: u64 = 200;
const LISTEN: u64 = 201;
const CONNECT: u64 = 203;
const SENDTO: u64 = 206;
const SETSOCKOPT: u64 = 208;
const SENDMSG: u64 = 211;
const CLONE: u64 = 220;
const ACCEPT4: u64 = 242;
const O_NONBLOCK: u64 = 0x800;
const MSG_DONTWAIT: u64 = 0x40;
const SA_RESTART: u64 = 0x1000_0000;
const MS: u64 = 1_000_000;

/// The bytes written, more than a pipe or a socket holds.
const FROM: u64 = 0x1000_0000;
const BIG: usize = 384 << 10;
const PIPE: usize = rhizo_fs::PIPE_CAP;
const SOCK: usize = rhizo_net::STREAM_BUF;
/// Where the buffers of a `writev` are told.
const IOV: u64 = DATA + 0x100;
const HDR: u64 = DATA + 0x80;

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i / 256 * 31 + i) as u8).collect()
}

struct Rig(World);

impl Rig {
    fn new() -> Self {
        let mut w = World::new(Arch::Aarch64);
        let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        w.map(FROM, BIG as u64, rw);
        w.poke(FROM, &data(BIG));
        w.map(rhizo_cell::STACK_TOP - 0x1_0000, 0x1_0000, rw); // for a handler's frame
        Self(w)
    }

    fn fds(&mut self) -> (u64, u64) {
        let b = self.0.peek(DATA, 8);
        let fd = |at: usize| u64::from(u32::from_le_bytes(b[at..at + 4].try_into().unwrap()));
        (fd(0), fd(4))
    }

    /// The read and the write end of a pipe.
    fn pipe(&mut self) -> (u64, u64) {
        assert_eq!(self.0.call(PIPE2, &[DATA, 0]).0, 0);
        self.fds()
    }

    /// Two connected Unix stream sockets.
    fn unix(&mut self) -> (u64, u64) {
        assert_eq!(self.0.call(SOCKETPAIR, &[1, 1, 0, DATA]).0, 0);
        self.fds()
    }

    /// Two connected TCP sockets on the loopback.
    fn tcp(&mut self) -> (u64, u64) {
        let w = &mut self.0;
        let l = w.call(SOCKET, &[2, 1, 0]).0 as u64;
        w.poke(
            DATA,
            &[2, 0, 0x1f, 0x90, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(w.call(BIND, &[l, DATA, 16]).0, 0);
        assert_eq!(w.call(LISTEN, &[l, 1]).0, 0);
        let c = w.call(SOCKET, &[2, 1, 0]).0 as u64;
        assert_eq!(w.call(CONNECT, &[c, DATA, 16]).0, 0);
        (w.call(ACCEPT4, &[l, 0, 0, 0]).0 as u64, c)
    }

    /// Makes a call, or makes it again: its result, or `None` if it waits.
    fn turn(&mut self, nr: u64, args: &[u64]) -> Option<i64> {
        let pc = self.0.cell.regs().pc;
        match self.0.call(nr, args) {
            (_, Outcome::Block) => {
                assert_eq!(self.0.cell.regs().pc, pc - 4, "at its call again");
                self.0.cell.regs_mut().pc = pc;
                None
            }
            (n, _) => {
                assert_eq!(self.0.cell.threads.current().done, 0, "no count left");
                Some(n)
            }
        }
    }

    fn done(&self) -> usize {
        self.0.cell.threads.current().done as usize
    }

    /// Reads up to `len` bytes that wait at `fd`.
    fn drain(&mut self, fd: u64, len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut take = |b: &[u8]| {
            out.extend_from_slice(b);
            true
        };
        if let Ok(h) = self.0.fs.socket(fd as u32) {
            let _ = self.0.net.recv(h, len, false, &mut take);
        } else {
            let _ = self.0.fs.read_pipe(fd as u32, len, &mut take);
        }
        out
    }

    /// Makes a call until it ends, its peer `r` reading `pace` bytes at a
    /// time; returns its result and all that was read.
    fn all(&mut self, nr: u64, args: &[u64], r: u64, pace: usize) -> (i64, Vec<u8>) {
        let mut got = Vec::new();
        let n = loop {
            match self.turn(nr, args) {
                Some(n) => break n,
                None => got.extend(self.drain(r, pace)),
            }
        };
        loop {
            let more = self.drain(r, BIG);
            if more.is_empty() {
                return (n, got);
            }
            got.extend(more);
        }
    }

    fn iov(&mut self, entries: &[(u64, u64)]) {
        let bytes: Vec<u8> = entries
            .iter()
            .flat_map(|&(base, len)| [base, len])
            .flat_map(u64::to_le_bytes)
            .collect();
        self.0.poke(IOV, &bytes);
        let header = [0, 0, IOV, entries.len() as u64, 0, 0, 0];
        self.0.poke(HDR, &header.map(u64::to_le_bytes).concat());
    }

    fn timeout(&mut self, fd: u64, ms: u64) {
        self.0
            .poke(DATA, &[0u64, ms * 1000].map(u64::to_le_bytes).concat());
        assert_eq!(self.0.call(SETSOCKOPT, &[fd, 1, 21, DATA, 16]).0, 0);
    }
}

#[test]
fn a_blocking_write_returns_the_full_count() {
    for ends in [Rig::pipe, Rig::unix, Rig::tcp] {
        let mut r = Rig::new();
        let (rd, wr) = ends(&mut r);
        let big = BIG as u64;
        let (n, got) = r.all(WRITE, &[wr, FROM, big], rd, 20_000);
        assert_eq!(n, BIG as i64);
        assert!(got == data(BIG), "every byte once and in order");
        // The same bytes in three buffers, one of them empty.
        r.iov(&[
            (FROM, 5),
            (0, 0),
            (FROM + 5, 70_000),
            (FROM + 70_005, big - 70_005),
        ]);
        let (n, got) = r.all(WRITEV, &[wr, IOV, 4], rd, 50_000);
        assert_eq!(n, BIG as i64);
        assert!(got == data(BIG));
        if r.0.fs.socket(wr as u32).is_ok() {
            let (n, got) = r.all(SENDMSG, &[wr, HDR, 0], rd, 50_000);
            assert_eq!(n, BIG as i64);
            assert!(got == data(BIG));
            let (n, got) = r.all(SENDTO, &[wr, FROM, big, 0, 0, 0], rd, 50_000);
            assert_eq!(n, BIG as i64);
            assert!(got == data(BIG));
        }
    }
}

#[test]
fn a_non_blocking_write_returns_what_fits() {
    let mut r = Rig::new();
    let (rd, wr) = r.pipe();
    r.0.call(FCNTL, &[wr, 4, O_NONBLOCK]);
    let args = [wr, FROM, BIG as u64];
    assert_eq!(r.turn(WRITE, &args), Some(PIPE as i64));
    assert_eq!(r.turn(WRITE, &args), Some(-EAGAIN));
    // Made non-blocking while it waits, by another thread.
    r.0.call(FCNTL, &[wr, 4, 0]);
    r.drain(rd, 100);
    assert_eq!(r.turn(WRITE, &args), None);
    r.0.fs
        .set_status_flags(wr as u32, O_NONBLOCK as u32)
        .unwrap();
    assert_eq!(r.turn(WRITE, &args), Some(100));
    let (_, s) = r.unix();
    let args = [s, FROM, BIG as u64, MSG_DONTWAIT, 0, 0];
    assert_eq!(r.turn(SENDTO, &args), Some(SOCK as i64));
    assert_eq!(r.turn(SENDTO, &args), Some(-EAGAIN));
}

#[test]
fn a_handler_ends_a_write_with_its_count() {
    for flags in [0, SA_RESTART] {
        let mut r = Rig::new();
        let page = r.0.frame();
        r.0.services.return_page = Some(page);
        let action = [0x40_2000u64, flags, 0, 0];
        r.0.poke(DATA, &action.map(u64::to_le_bytes).concat());
        assert_eq!(r.0.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 8]).0, 0);
        let me = r.0.cell.threads.current().tid;
        let other = r.0.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
        let (_, wr) = r.pipe();
        let pc = r.0.cell.regs().pc;
        assert_eq!(r.0.call(WRITE, &[wr, FROM, BIG as u64]).1, Outcome::Block);
        assert_eq!(r.done(), PIPE);
        // The harness made it runnable again: it waits, as in the kernel.
        r.0.cell.threads.current_mut().wait = Wait::Io { until: None };
        assert!(r.0.cell.threads.make_current(other));
        let pid = r.0.cell.pid.into();
        let sent = r.0.call(TGKILL, &[pid, me.into(), SIGUSR1.into()]);
        assert_eq!(sent.0, 0);
        assert!(r.0.cell.threads.make_current(me));
        assert!(r.0.cell.threads.current().wait.is_ready());
        assert_eq!(r.0.deliver(), signals::Delivered::Handler);
        assert_eq!(r.0.cell.regs().pc, 0x40_2000);
        assert_eq!(r.0.call(WRITE, &[1, FROM, 5]).0, 5, "a count of its own");
        r.0.call(RT_SIGRETURN, &[]);
        let regs = r.0.cell.regs();
        assert_eq!((regs.gpr[0], regs.pc), (PIPE as u64, pc), "flags {flags:x}");
    }
}

#[test]
fn a_send_timeout_ends_a_tcp_write_and_starts_again_on_a_unix_socket() {
    for (ends, unix) in [(Rig::tcp as fn(&mut Rig) -> _, false), (Rig::unix, true)] {
        let mut r = Rig::new();
        let (rd, wr) = ends(&mut r);
        r.timeout(wr, 300);
        let args = [wr, FROM, BIG as u64];
        let start = r.0.services.clock;
        assert_eq!(r.turn(WRITE, &args), None);
        assert_eq!(r.0.io, Some(Some(start + 300 * MS)));
        // Woken for another reason, it keeps the deadline it had.
        r.0.services.clock += 50 * MS;
        assert_eq!(r.turn(WRITE, &args), None);
        assert_eq!(r.0.io, Some(Some(start + 300 * MS)));
        // Some bytes move.
        r.0.services.clock += 50 * MS;
        r.drain(rd, 1000);
        assert_eq!(r.turn(WRITE, &args), None);
        let until = start + if unix { 400 } else { 300 } * MS;
        assert_eq!(r.0.io, Some(Some(until)));
        r.0.services.clock = until;
        assert_eq!(r.turn(WRITE, &args), Some(SOCK as i64 + 1000));
        // With no byte moved, `EAGAIN` as before.
        assert_eq!(r.turn(WRITE, &args), None);
        r.0.services.clock += 300 * MS;
        assert_eq!(r.turn(WRITE, &args), Some(-EAGAIN));
    }
}

#[test]
fn a_peer_that_goes_ends_a_write_with_its_count() {
    let mut r = Rig::new();
    let (rd, wr) = r.pipe();
    let args = [wr, FROM, BIG as u64];
    assert_eq!(r.turn(WRITE, &args), None);
    r.0.fs.close(rd as u32).unwrap();
    assert_eq!(r.0.call(WRITE, &args), (PIPE as i64, Outcome::Signal));
    assert_eq!(r.0.deliver(), signals::Delivered::Ends(13), "SIGPIPE");

    let mut r = Rig::new();
    let (rd, wr) = r.unix();
    let args = [wr, FROM, BIG as u64];
    assert_eq!(r.turn(WRITE, &args), None);
    let h = r.0.fs.socket(rd as u32).unwrap();
    r.0.net.release(h);
    assert_eq!(
        r.0.call(WRITE, &args),
        (SOCK as i64, Outcome::Resume),
        "no SIGPIPE"
    );
    assert_eq!(r.done(), 0);
}

#[test]
fn a_write_that_cannot_go_on_returns_its_count() {
    // The rest of its buffer is not there.
    let mut r = Rig::new();
    let (rd, wr) = r.pipe();
    let end = FROM + BIG as u64;
    let args = [wr, end - PIPE as u64, 2 * PIPE as u64];
    assert_eq!(r.turn(WRITE, &args), None);
    r.drain(rd, PIPE);
    assert_eq!(r.turn(WRITE, &args), Some(PIPE as i64));
    // The second buffer of a call that did not wait.
    r.drain(rd, PIPE);
    r.iov(&[(FROM, 10), (end, 10)]);
    assert_eq!(r.turn(WRITEV, &[wr, IOV, 2]), Some(10));
    assert_eq!(r.drain(rd, PIPE), data(10));
    // Its descriptor is closed, or its buffers are told nowhere any more.
    for (nr, args) in [(WRITE, [wr, FROM, BIG as u64]), (WRITEV, [wr, IOV, 1])] {
        let (_, wr) = r.pipe();
        r.iov(&[(FROM, BIG as u64)]);
        let args = [wr, args[1], args[2]];
        assert_eq!(r.turn(nr, &args), None);
        r.0.fs.close(wr as u32).unwrap();
        assert_eq!(r.turn(nr, &args), Some(PIPE as i64));
    }
    for nr in [WRITEV, SENDMSG] {
        let (_, wr) = r.unix();
        let first = if nr == WRITEV { IOV } else { HDR };
        assert_eq!(r.turn(nr, &[wr, first, 1]), None);
        assert_eq!(r.turn(nr, &[wr, 0x7000, 1]), Some(SOCK as i64));
    }
    // A socket's number taken by a file of another kind.
    let (_, wr) = r.unix();
    for (nr, args) in [
        (SENDTO, [wr, FROM, BIG as u64, 0, 0, 0]),
        (SENDMSG, [wr, HDR, 0, 0, 0, 0]),
    ] {
        r.0.cell.threads.current_mut().done = 7;
        let (rd, pipe) = r.pipe();
        r.0.fs.dup(pipe as u32, wr as u32, true, false).unwrap();
        assert_eq!(r.turn(nr, &args), Some(7));
        assert!(r.drain(rd, PIPE).is_empty(), "nothing went to the pipe");
    }
}

/// A cell copied while its write waits, and no memory for the copy of what
/// the two share: the pipe's bytes, or the tables before them.
#[test]
fn a_write_that_cannot_copy_its_pipe_returns_its_count() {
    for own_tables in [true, false] {
        for (nr, first, last) in [(WRITE, FROM, BIG as u64), (WRITEV, IOV, 1)] {
            let what = format!("call {nr}, own tables: {own_tables}");
            let mut r = Rig::new();
            let (rd, wr) = r.pipe();
            r.iov(&[(FROM, BIG as u64)]);
            assert_eq!(r.turn(nr, &[wr, first, last]), None);
            r.drain(rd, 8192);
            let source = r.0.fs.clone();
            if own_tables {
                assert_eq!(r.0.call(FCNTL, &[wr, 2, 0]).0, 0, "F_SETFD");
            }
            // Room for the bytes on their way, not for the pipe's.
            r.0.services.room = Some(if own_tables { 10_000 } else { 0 });
            assert_eq!(r.turn(nr, &[wr, first, last]), Some(PIPE as i64), "{what}");
            assert_eq!(r.0.services.aside, None, "{what}");
            // The next call starts at its own first byte.
            r.0.services.room = None;
            assert_eq!(r.turn(WRITE, &[wr, FROM, 10]), Some(10), "{what}");
            let got = r.drain(rd, BIG);
            assert_eq!(got[..PIPE - 8192], data(PIPE)[8192..], "{what}");
            assert_eq!(got[PIPE - 8192..], data(10), "{what}");
            // With memory, the source's own write goes on.
            r.0.fs = source;
            r.0.cell.threads.current_mut().done = PIPE as u32;
            let (n, rest) = r.all(nr, &[wr, first, last], rd, 5000);
            assert_eq!(n, BIG as i64, "{what}");
            assert_eq!(rest, data(BIG)[8192..], "{what}: the source");
        }
    }
}

/// A queue the kernel has no memory to make longer refuses the write and
/// moves nothing of it, or ends it with the count of what went in; with
/// memory again, the rest follows and the reader sees every byte once.
#[test]
fn a_queue_without_memory_to_grow_ends_the_write_with_its_count() {
    type Ends = fn(&mut Rig) -> (u64, u64);
    // `ENOBUFS` without memory for the bytes on their way, too.
    let refusal = |pipe: bool, n: Option<i64>| match n {
        Some(-12) => pipe,
        Some(-105) => true,
        _ => false,
    };
    let kinds: [(Ends, bool); 3] = [(Rig::pipe, true), (Rig::unix, false), (Rig::tcp, false)];
    for (ends, pipe) in kinds {
        for room in [0, 20_000, 200_000] {
            let mut r = Rig::new();
            let (rd, wr) = ends(&mut r);
            assert_eq!(r.turn(WRITE, &[wr, FROM, 3_000]), Some(3_000));
            r.0.services.room = Some(room);
            let mut sent = 3_000;
            let refused = loop {
                let left = BIG - sent;
                match r.turn(WRITE, &[wr, FROM + sent as u64, left.min(9_000) as u64]) {
                    Some(n) if n > 0 => sent += n as usize,
                    end => break end,
                }
            };
            if refused.is_some() {
                assert!(refusal(pipe, refused), "room for {room}: {refused:?}");
                let n = r.turn(WRITE, &[wr, FROM + sent as u64, (BIG - sent) as u64]);
                // What there was room for without growing, if anything.
                match n {
                    Some(n) if n > 0 => sent += n as usize,
                    n => assert!(refusal(pipe, n), "room for {room}: {n:?}"),
                }
            } else {
                sent += r.done();
                r.0.cell.threads.current_mut().done = 0;
            }
            assert_eq!(r.0.services.aside, None);
            r.0.services.room = None;
            let got = r.drain(rd, BIG);
            assert!(got == data(BIG)[..sent], "room for {room}: {sent} sent");
            let (n, rest) = r.all(
                WRITE,
                &[wr, FROM + sent as u64, (BIG - sent) as u64],
                rd,
                30_000,
            );
            assert_eq!(n as usize, BIG - sent);
            assert!(rest == data(BIG)[sent..], "room for {room}: the rest");
        }
    }
}

/// A datagram the kernel has no memory to queue is refused whole: the reader
/// gets those before and after it.
#[test]
fn a_datagram_without_memory_is_refused_whole() {
    let mut r = Rig::new();
    let w = &mut r.0;
    let [rd, wr] = [(); 2].map(|()| w.call(SOCKET, &[2, 2, 0]).0 as u64);
    let at = [2, 0, 0x1f, 0x90, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    w.poke(DATA, &at);
    assert_eq!(w.call(BIND, &[rd, DATA, 16]).0, 0);
    assert_eq!(w.call(CONNECT, &[wr, DATA, 16]).0, 0);
    assert_eq!(r.turn(WRITE, &[wr, FROM, 10]), Some(10));
    r.0.services.room = Some(1_000);
    assert_eq!(r.turn(WRITE, &[wr, FROM + 10, 60_000]), Some(-105));
    assert_eq!(r.0.services.aside, None);
    r.0.services.room = None;
    assert_eq!(r.turn(WRITE, &[wr, FROM + 10, 60_000]), Some(60_000));
    assert_eq!(r.drain(rd, BIG), data(10));
    assert!(r.drain(rd, BIG) == data(60_010)[10..]);
    assert!(r.drain(rd, BIG).is_empty());
}

#[test]
fn an_empty_write_is_refused_by_a_read_end_only() {
    let mut r = Rig::new();
    let ((rd, wr), (_, socket)) = (r.pipe(), r.unix());
    r.iov(&[(FROM, 0), (FROM, 0)]);
    for (fd, result) in [(rd, -9), (wr, 0), (socket, 0)] {
        assert_eq!(r.turn(WRITE, &[fd, FROM, 0]), Some(result), "write");
        assert_eq!(r.turn(WRITEV, &[fd, IOV, 2]), Some(result), "writev");
    }
}

#[test]
fn entries_shrunk_between_two_turns_end_the_call() {
    let mut r = Rig::new();
    let (rd, wr) = r.pipe();
    r.iov(&[(FROM, BIG as u64 / 2), (FROM, BIG as u64 / 2)]);
    for left in [0, 100, PIPE as u64 / 2] {
        assert_eq!(r.turn(WRITEV, &[wr, IOV, 2]), None);
        assert_eq!(r.done(), PIPE);
        r.iov(&[(FROM, left), (FROM, left)]);
        r.drain(rd, PIPE);
        assert_eq!(r.turn(WRITEV, &[wr, IOV, 2]), Some(PIPE as i64));
        assert!(r.drain(rd, PIPE).is_empty(), "nothing more was written");
        r.iov(&[(FROM, BIG as u64 / 2), (FROM, BIG as u64 / 2)]);
    }
    // Lengths whose sum passes 2^64.
    r.iov(&[(FROM, i64::MAX as u64); 3]);
    assert_eq!(r.turn(WRITEV, &[wr, IOV, 3]), None);
    r.iov(&[(FROM, u64::MAX); 2]);
    assert_eq!(r.turn(WRITEV, &[wr, IOV, 2]), Some(PIPE as i64));
}

#[test]
fn a_small_pipe_write_is_whole_and_the_end_of_a_long_one_is_not() {
    let mut r = Rig::new();
    let (rd, wr) = r.pipe();
    assert_eq!(
        r.turn(WRITE, &[wr, FROM, PIPE as u64 - 3000]),
        Some(PIPE as i64 - 3000)
    );
    // 4,000 bytes in two buffers, the first of which would fit.
    r.iov(&[(FROM, 2000), (FROM + 2000, 2000)]);
    assert_eq!(r.turn(WRITEV, &[wr, IOV, 2]), None);
    assert_eq!(r.done(), 0, "none of it");
    r.drain(rd, 1000);
    assert_eq!(r.turn(WRITEV, &[wr, IOV, 2]), Some(4000));
    // 100 bytes are left of a long one, with room for 50.
    r.drain(rd, PIPE);
    let args = [wr, FROM, PIPE as u64 + 100];
    assert_eq!(r.turn(WRITE, &args), None);
    r.drain(rd, 50);
    assert_eq!(r.turn(WRITE, &args), None);
    assert_eq!(r.done(), PIPE + 50);
    r.drain(rd, 50);
    assert_eq!(r.turn(WRITE, &args), Some(PIPE as i64 + 100));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn a_reader_of_any_pace_gets_every_byte(
        kind in 0usize..3,
        lens in proptest::collection::vec(prop_oneof![0u64..9000, 0u64..150_000], 1..6),
        paces in proptest::collection::vec(1usize..100_000, 1..20),
    ) {
        let mut r = Rig::new();
        let (rd, wr) = [Rig::pipe, Rig::unix, Rig::tcp][kind](&mut r);
        let mut at = 0;
        let mut entries = Vec::new();
        for len in lens {
            let len = len.min(BIG as u64 - at);
            entries.push((FROM + at, len));
            at += len;
        }
        r.iov(&entries);
        let args = [wr, IOV, entries.len() as u64];
        let mut got = Vec::new();
        let mut turns = 0;
        let n = loop {
            match r.turn(WRITEV, &args) {
                Some(n) => break n,
                None => got.extend(r.drain(rd, paces[turns % paces.len()])),
            }
            prop_assert!(r.done() != 0, "bytes move");
            turns += 1;
        };
        got.extend(r.drain(rd, BIG));
        prop_assert_eq!(n, at as i64);
        prop_assert!(got == data(at as usize));
    }
}
