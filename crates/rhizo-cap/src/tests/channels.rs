//! Channels (design D10): queues, their bounds, and the room reserved
//! from the creator when a channel is made.

use super::{limits, spec};
use crate::limits::{MESSAGE_HANDLES_MAX, MESSAGE_MAX, QUEUE_BYTES_MAX, QUEUE_MESSAGES_MAX};
use crate::*;
use proptest::prelude::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const H: usize = MESSAGE_HANDLES_MAX as usize;

fn none(_: u32) -> Limits {
    Limits::ZERO
}

fn host_channel() -> (Channels, u32, u32) {
    let mut ch = Channels::new();
    let c = ch.create(&Tree::new(), Actor::Host, &none).unwrap();
    let [a, b] = Channels::endpoints(c);
    (ch, a, b)
}

/// Spec `cell-hierarchy`, "Bounded queue": the 65th message to a peer that
/// does not read fails with `EAGAIN`, and the next send after one read
/// succeeds.
#[test]
fn channels_bound_their_queues() {
    let (mut ch, a, b) = host_channel();
    for k in 0..QUEUE_MESSAGES_MAX {
        ch.send(a, &k.to_le_bytes(), &[]).unwrap();
    }
    let before = ch.clone();
    assert_eq!(ch.send(a, b"one more", &[]), Err(Error::Full));
    assert_eq!(ch, before, "a refused send changes nothing");
    let mut buf = [0; 4];
    let mut hs = [0; H];
    assert_eq!(
        ch.recv(b, &mut buf, &mut hs),
        Ok(Recv::Message { len: 4, handles: 0 })
    );
    assert_eq!(buf, 0u32.to_le_bytes(), "oldest first");
    ch.send(a, b"one more", &[]).unwrap();
    // The other way has its own queue.
    ch.send(b, b"back", &[]).unwrap();
    assert_eq!(ch.queued(a), Some((1, 4)));
}

#[test]
fn channels_bound_queued_bytes() {
    let (mut ch, a, b) = host_channel();
    let big = vec![7u8; MESSAGE_MAX as usize];
    for _ in 0..QUEUE_BYTES_MAX / MESSAGE_MAX {
        ch.send(a, &big, &[]).unwrap();
    }
    assert_eq!(ch.send(a, b"x", &[]), Err(Error::Full));
    assert_eq!(
        ch.send(a, &[], &[]),
        Ok(()),
        "an empty message takes no byte"
    );
    assert_eq!(
        ch.send(a, &vec![0; MESSAGE_MAX as usize + 1], &[]),
        Err(Error::TooBig)
    );
    assert_eq!(ch.send(a, b"", &[1; H + 1]), Err(Error::TooManyRefs));
    let mut hs = [0; H];
    let mut buf = vec![0; MESSAGE_MAX as usize];
    ch.recv(b, &mut buf, &mut hs).unwrap();
    assert_eq!(buf, big);
    ch.send(a, b"x", &[]).unwrap();
}

/// Each read takes one whole message: what does not fit the buffer is
/// dropped, its full length reported (`MSG_TRUNC`), and handles come with
/// their message.
#[test]
fn channels_keep_message_boundaries() {
    let (mut ch, a, b) = host_channel();
    ch.send(a, b"hello world", &[3, 4]).unwrap();
    ch.send(a, b"next", &[]).unwrap();
    assert_eq!(ch.peek(b), Some(11), "the oldest message's length");
    assert_eq!(ch.peek(a), None, "nothing queued the other way");
    let mut buf = [0; 5];
    let mut hs = [0; H];
    assert_eq!(
        ch.recv(b, &mut buf, &mut hs),
        Ok(Recv::Message {
            len: 11,
            handles: 2
        })
    );
    assert_eq!((&buf, &hs[..2]), (b"hello", &[3, 4][..]));
    assert_eq!(ch.peek(b), Some(4));
    let mut buf = [0; 16];
    assert_eq!(
        ch.recv(b, &mut buf, &mut hs),
        Ok(Recv::Message { len: 4, handles: 0 })
    );
    assert_eq!(&buf[..4], b"next");
    assert_eq!(ch.recv(b, &mut buf, &mut hs), Ok(Recv::Empty));
}

/// A closed peer gives end of file once its messages are read, and
/// `EPIPE` to senders; the channel ends with its second endpoint.
#[test]
fn channels_close_like_sockets() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(64 << 20, 4)), 0).unwrap();
    let mut ch = Channels::new();
    let c = ch.create(&t, Actor::Cell(1), &none).unwrap();
    let [a, b] = Channels::endpoints(c);
    ch.send(a, b"last", &[]).unwrap();
    ch.send(b, b"lost", &[9]).unwrap();
    let mut dropped = Vec::new();
    assert_eq!(ch.close(a, &mut |h| dropped.push(h)), None);
    assert_eq!(dropped, [9], "handles queued on a closed endpoint");
    assert_eq!(ch.send(b, b"x", &[]), Err(Error::Pipe));
    let (mut buf, mut hs) = ([0; 8], [0; H]);
    assert_eq!(
        ch.recv(b, &mut buf, &mut hs),
        Ok(Recv::Message { len: 4, handles: 0 })
    );
    assert_eq!(ch.recv(b, &mut buf, &mut hs), Ok(Recv::End));
    assert_eq!(ch.send(a, b"x", &[]), Err(Error::NotFound));
    assert_eq!(
        ch.close(b, &mut |_| {}),
        Some(1),
        "the creator's room comes back"
    );
    assert_eq!(ch.owner(c), None);
    // The slot is used again.
    assert_eq!(ch.create(&t, Actor::Host, &none), Ok(c));
}

/// The room of both queues is reserved from the creator's memory budget
/// when the channel is made, and a full queue is refused the same way
/// whatever the budget.
#[test]
fn channels_reserve_room_at_creation() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(2 * ROOM + ROOM / 2, 4)), 0)
        .unwrap();
    let mut ch = Channels::new();
    let mut made = 0u64;
    loop {
        let usage = |_: u32| Limits {
            memory: made * ROOM,
            ..Limits::ZERO
        };
        match ch.create(&t, Actor::Cell(1), &usage) {
            Ok(_) => made += 1,
            Err(e) => {
                assert_eq!(e, Error::Budget);
                break;
            }
        }
    }
    assert_eq!(made, 2);
    assert_eq!(ch.create(&t, Actor::Cell(9), &none), Err(Error::NotFound));
    assert!(ROOM >= 2 * u64::from(QUEUE_BYTES_MAX));
}

/// Bytes a channel's queues may still take in the test below, and what they
/// were given.
static LEFT: AtomicU64 = AtomicU64::new(0);
static GIVEN: AtomicU64 = AtomicU64::new(0);

/// A queue asks before it grows, and only then; refused, the message is not
/// sent and nothing changes. A channel counted in its creator's limit asks
/// nothing, under its creator's next number too, and one of the host's neither.
#[test]
fn queues_ask_before_they_grow() {
    fn take(bytes: u64, holds: u64) -> bool {
        assert!(holds >= ROOM && holds.is_multiple_of(ROOM));
        let left = LEFT.load(Relaxed).checked_sub(bytes);
        if let Some(left) = left {
            LEFT.store(left, Relaxed);
            GIVEN.fetch_add(1, Relaxed);
        }
        left.is_some()
    }
    let mut t = Tree::new();
    t.add_root(1, spec(limits(8 * ROOM, 4)), 0).unwrap();
    let mut ch = Channels::new();
    ch.set_memory(take, || ());
    let [asks, counted] = [0; 2].map(|_| ch.create(&t, Actor::Cell(1), &none).unwrap());
    let host = ch.create(&t, Actor::Host, &none).unwrap();
    ch.counted(counted);
    let before = ch.clone();
    assert_eq!(ch.send(2 * asks, b"first", &[7]), Err(Error::NoMemory));
    assert_eq!(ch, before, "refused, nothing changed");
    for free in [counted, host] {
        assert_eq!(ch.send(2 * free, b"first", &[7]), Ok(()));
    }
    // Room for one message: a second of the same size needs none.
    LEFT.store(4096, Relaxed);
    let mut hs = [0; H];
    for _ in 0..3 {
        assert_eq!(ch.send(2 * asks, b"first", &[7]), Ok(()));
        let got = ch.recv(2 * asks + 1, &mut [0; 8], &mut hs).unwrap();
        assert_eq!(got, Recv::Message { len: 5, handles: 1 });
    }
    assert_eq!(GIVEN.load(Relaxed), 1, "asked once");
    // Its creator resumed under another number.
    LEFT.store(0, Relaxed);
    let big = [0; 4096];
    ch.rekey(1, 2);
    assert_eq!(ch.send(2 * counted, &big, &[]), Ok(()));
    // It ended, and its parent counts it.
    assert_eq!(ch.hand_on(2, 3, false), 2);
    assert_eq!(ch.send(2 * counted, &[0; 9000], &[]), Ok(()));
}

/// Spec `cell-hierarchy`, "Channels nobody counts any more": no message goes
/// in on either end, what waits comes out, then end of file.
#[test]
fn a_shut_channel_only_delivers() {
    let mut t = Tree::new();
    t.add_root(1, spec(limits(8 * ROOM, 4)), 0).unwrap();
    let mut ch = Channels::new();
    let [one, other] = [0; 2].map(|_| ch.create(&t, Actor::Cell(1), &none).unwrap());
    let [a, b] = Channels::endpoints(one);
    ch.send(a, b"waits", &[7]).unwrap();
    let mut told = Vec::new();
    ch.shut(1, &mut |c| told.push(c));
    assert_eq!(told, [one, other]);
    for end in [a, b] {
        assert_eq!(ch.send(end, b"late", &[]), Err(Error::Pipe));
        assert!(ch.is_over(end) && ch.is_open(end) == Some(true));
    }
    let mut hs = [0; H];
    let first = ch.recv(b, &mut [0; 8], &mut hs);
    assert_eq!(first, Ok(Recv::Message { len: 5, handles: 1 }));
    assert_eq!(ch.recv(b, &mut [0; 8], &mut hs), Ok(Recv::End));
    assert_eq!(ch.recv(a, &mut [0; 8], &mut hs), Ok(Recv::End));
    assert_eq!((ch.owned(1), ch.owned(HOST)), (0, 2));
    // The next channel in its place is a new one.
    ch.close(a, &mut |_| {});
    assert_eq!(ch.close(b, &mut |_| {}), Some(HOST));
    assert_eq!(ch.create(&t, Actor::Cell(1), &none), Ok(one));
    assert_eq!(ch.send(a, b"new", &[]), Ok(()));
}

#[derive(Debug, Clone)]
enum Op {
    Send(bool, usize, usize),
    Recv(bool, usize),
    Close(bool),
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Against a model of two queues of whole messages: messages arrive
    /// whole and in order, each queue stays within its bounds, a full queue
    /// refuses with `EAGAIN` and nothing else, and every refusal or failed
    /// allocation changes nothing.
    #[test]
    fn channels_match_their_model(
        ops in prop::collection::vec(prop_oneof![
            6 => (any::<bool>(), 0usize..(MESSAGE_MAX as usize + 2), 0usize..H + 2)
                .prop_map(|(s, n, h)| Op::Send(s, n, h)),
            4 => (any::<bool>(), 0usize..(MESSAGE_MAX as usize + 2)).prop_map(|(s, n)| Op::Recv(s, n)),
            1 => any::<bool>().prop_map(Op::Close),
        ], 1..120),
        fail in prop::option::of(0u32..3),
    ) {
        FAIL_IN.with(|f| f.set(None));
        let (mut ch, a, _) = host_channel();
        let mut model: [VecDeque<(Vec<u8>, Vec<u32>)>; 2] = Default::default();
        let mut open = [true; 2];
        let mut seq = 0u32;
        for op in &ops {
            let before = ch.clone();
            FAIL_IN.with(|f| f.set(fail));
            match *op {
                Op::Send(side, n, h) => {
                    let (s, peer) = (usize::from(side), usize::from(!side));
                    seq += 1;
                    let bytes: Vec<u8> = (0..n).map(|i| (i as u32 ^ seq) as u8).collect();
                    let hs: Vec<u32> = (0..h as u32).map(|i| i + seq).collect();
                    let r = ch.send(a + s as u32, &bytes, &hs);
                    let q = &model[peer];
                    let held: usize = q.iter().map(|m| m.0.len()).sum();
                    let want = if !open[s] {
                        Err(Error::NotFound)
                    } else if n > MESSAGE_MAX as usize {
                        Err(Error::TooBig)
                    } else if h > H {
                        Err(Error::TooManyRefs)
                    } else if !open[peer] {
                        Err(Error::Pipe)
                    } else if q.len() >= QUEUE_MESSAGES_MAX as usize
                        || held + n > QUEUE_BYTES_MAX as usize
                    {
                        Err(Error::Full)
                    } else {
                        Ok(())
                    };
                    if r == Err(Error::NoMemory) && want.is_ok() {
                        prop_assert_eq!(&ch, &before);
                    } else {
                        prop_assert_eq!(r, want);
                        if r.is_ok() {
                            model[peer].push_back((bytes, hs));
                        } else {
                            prop_assert_eq!(&ch, &before);
                        }
                    }
                }
                Op::Recv(side, n) => {
                    let s = usize::from(side);
                    let mut buf = vec![0; n];
                    let mut hs = [0; H];
                    let r = ch.recv(a + s as u32, &mut buf, &mut hs);
                    let want = if !open[s] {
                        Err(Error::NotFound)
                    } else {
                        match model[s].pop_front() {
                            Some((bytes, h)) => {
                                let k = n.min(bytes.len());
                                prop_assert_eq!(&buf[..k], &bytes[..k]);
                                prop_assert_eq!(&hs[..h.len()], &h[..]);
                                Ok(Recv::Message { len: bytes.len(), handles: h.len() })
                            }
                            None if open[1 - s] => Ok(Recv::Empty),
                            None => Ok(Recv::End),
                        }
                    };
                    prop_assert_eq!(r, want);
                }
                Op::Close(side) => {
                    let s = usize::from(side);
                    let mut dropped = Vec::new();
                    let r = ch.close(a + s as u32, &mut |h| dropped.push(h));
                    let want: Vec<u32> = if open[s] {
                        model[s].drain(..).flat_map(|m| m.1).collect()
                    } else {
                        vec![]
                    };
                    prop_assert_eq!(dropped, want);
                    let ended = open[s] && !open[1 - s];
                    prop_assert_eq!(r, ended.then_some(HOST));
                    open[s] = false;
                }
            }
            FAIL_IN.with(|f| f.set(None));
            FAILED.with(|f| f.set(false));
            if !open[0] && !open[1] {
                break;
            }
            for (s, q) in model.iter().enumerate() {
                let (m, b) = ch.queued(a + s as u32).unwrap();
                prop_assert_eq!(m, q.len());
                prop_assert!(m <= QUEUE_MESSAGES_MAX as usize && b <= QUEUE_BYTES_MAX as usize);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Each cell is told once of each channel it counts that ended, under
    /// the number it has by then, and the host of none; a channel ends
    /// without asking for memory (issue #741). Those of a cell that ended
    /// count for the cell they are handed to, in its module budget or not,
    /// or take no more messages (issue #742).
    #[test]
    fn ended_channels_are_told_to_their_creators(
        ops in prop::collection::vec((0u8..11, 1u32..=8, any::<prop::sample::Index>()), 1..200),
    ) {
        FAIL_IN.with(|f| f.set(None));
        let mut t = Tree::new();
        for cell in 1..=8 {
            t.add_root(cell, spec(limits(64 << 20, 1)), 0).unwrap();
        }
        let mut ch = Channels::new();
        // Each channel, who counts it, and whether in a module budget.
        let mut live: Vec<(u32, u32, bool)> = Vec::new();
        let mut told = [0u32; 9];
        for (op, cell, pick) in ops {
            match op {
                0..=3 => {
                    live.push((ch.create(&t, Actor::Cell(cell), &none).unwrap(), cell, false));
                }
                4 | 5 if !live.is_empty() => {
                    let (c, owner, budget) = live.swap_remove(pick.index(live.len()));
                    let [a, b] = Channels::endpoints(c);
                    FAIL_IN.with(|f| f.set(Some(0)));
                    prop_assert_eq!(ch.close(a, &mut |_| {}), None);
                    prop_assert_eq!(ch.close(b, &mut |_| {}), Some(owner));
                    FAIL_IN.with(|f| f.set(None));
                    told[owner as usize] += u32::from(!budget);
                }
                6 => {
                    let n = core::mem::take(&mut told[cell as usize]);
                    prop_assert_eq!(ch.take_ended(cell), n);
                }
                // Resumed under another number.
                4 | 5 | 7 => {
                    let new = 1 + pick.index(8) as u32;
                    ch.rekey(cell, new);
                    for c in live.iter_mut().filter(|c| c.1 == cell) {
                        c.1 = new;
                    }
                    let n = core::mem::take(&mut told[cell as usize]);
                    told[new as usize] += n;
                }
                // It ended: a child, a module, or without anyone to count.
                _ => {
                    let to = pick.index(9) as u32;
                    if to == cell {
                        continue;
                    }
                    let mut n = 0;
                    for c in live.iter_mut().filter(|c| c.1 == cell) {
                        *c = (c.0, to, to != HOST && op == 8);
                        n += 1;
                    }
                    told[cell as usize] = 0;
                    match to {
                        HOST => ch.shut(cell, &mut |_| n -= 1),
                        _ => n -= ch.hand_on(cell, to, op == 8),
                    }
                    prop_assert_eq!(n, 0, "each of them");
                }
            }
            told[HOST as usize] = 0;
            for cell in 0..=8 {
                prop_assert_eq!(ch.has_ended(cell), told[cell as usize] > 0);
                let of = |budget: bool| live.iter().filter(|c| c.1 == cell && (!budget || c.2)).count();
                prop_assert_eq!(ch.owned(cell) as usize, of(false));
                prop_assert_eq!(ch.in_budget(cell) as usize, of(true));
            }
            prop_assert_eq!(ch.none_ended(), told == [0; 9]);
            for &(c, owner, _) in &live {
                let sent = ch.send(2 * c, b"", &[]);
                prop_assert_eq!(sent == Err(Error::Pipe), owner == HOST);
            }
        }
    }
}

/// `recv_with` hands the message in pieces up to its bound and takes it
/// whole, even when the caller stops early; `is_open` and `has_room` say
/// what `poll` reports.
#[test]
fn channels_receive_in_pieces() {
    let (mut ch, a, b) = host_channel();
    // Wrap the queue's ring so the next message spans its two halves.
    let big = vec![1u8; MESSAGE_MAX as usize];
    for _ in 0..3 {
        ch.send(a, &big, &[]).unwrap();
    }
    let mut hs = [0; H];
    let mut sink = vec![0; MESSAGE_MAX as usize];
    for _ in 0..2 {
        ch.recv(b, &mut sink, &mut hs).unwrap();
    }
    let msg: Vec<u8> = (0..MESSAGE_MAX).map(|i| i as u8).collect();
    ch.send(a, &msg, &[]).unwrap();
    ch.send(a, &msg, &[5]).unwrap();
    ch.recv(b, &mut sink, &mut hs).unwrap();
    let mut got = Vec::new();
    let r = ch.recv_with(b, 100_000, &mut hs, &mut |p| {
        got.extend_from_slice(p);
        true
    });
    assert_eq!(
        r,
        Ok(Recv::Message {
            len: msg.len(),
            handles: 0
        })
    );
    assert_eq!(got, msg);
    let mut calls = 0;
    let r = ch.recv_with(b, 10, &mut hs, &mut |_| {
        calls += 1;
        false
    });
    assert_eq!(
        r,
        Ok(Recv::Message {
            len: msg.len(),
            handles: 1
        })
    );
    assert_eq!((calls, hs[0]), (1, 5), "stopped at the first piece");
    assert_eq!(ch.queued(b), Some((0, 0)), "taken whole");
    assert_eq!(ch.is_open(b), Some(true));
    assert!(ch.has_room(b));
    for k in 0..QUEUE_MESSAGES_MAX {
        ch.send(a, &k.to_le_bytes(), &[]).unwrap();
    }
    assert!(!ch.has_room(b), "64 messages queued");
    ch.close(a, &mut |_| {});
    assert_eq!(ch.is_open(a), Some(false));
    assert_eq!(ch.is_open(u32::MAX - 1), None);
}

/// Design D13: a snapshot keeps the bytes of the messages queued on an
/// endpoint, oldest first, a ring that wrapped included; a resumed cell
/// keeps the channels it made, charged to it under its new identifier.
#[test]
fn handles_keep_queued_messages_and_owners() {
    let mut t = Tree::new();
    t.add_root(4, spec(limits(64 << 20, 1)), 0).unwrap();
    let mut ch = Channels::new();
    let c = ch.create(&t, Actor::Cell(4), &none).unwrap();
    ch.create(&t, Actor::Host, &none).unwrap();
    let [a, b] = Channels::endpoints(c);
    let mut buf = [0; 16];
    let mut hs = [0; H];
    // Wrap the queue's ring: send and take, then queue three.
    for k in 0..40u32 {
        ch.send(a, &k.to_le_bytes(), &[]).unwrap();
        ch.recv(b, &mut buf, &mut hs).unwrap();
    }
    for m in [&b"one"[..], b"", b"three"] {
        ch.send(a, m, &[7]).unwrap();
    }
    assert_eq!(
        ch.messages(b),
        [b"one".to_vec(), Vec::new(), b"three".to_vec()]
    );
    assert!(ch.messages(a).is_empty());
    assert!(ch.messages(99).is_empty(), "no such channel");
    assert_eq!((ch.owned(4), ch.owned(HOST)), (1, 1));
    ch.rekey(4, 9);
    assert_eq!((ch.owned(4), ch.owned(9)), (0, 1));
    assert_eq!(ch.owner(c), Some(9));
}
