//! Host tests of channel endpoints as sockets (design D10 of
//! `add-cell-hierarchy`), through the public operations.

use super::*;
use proptest::prelude::*;
use rhizo_cap::limits::{
    INBOX_MAX, MESSAGE_HANDLES_MAX, MESSAGE_MAX, QUEUE_BYTES_MAX, QUEUE_MESSAGES_MAX,
};
use rhizo_cap::{Actor, Limits, Recv, Tree};

const ALL: Rights = Rights::SEND.union(Rights::RECEIVE).union(Rights::CARRY);
const H: usize = MESSAGE_HANDLES_MAX as usize;

/// A host channel: its endpoints.
fn channel(net: &mut Net) -> [u32; 2] {
    let ch = net
        .channels_mut()
        .create(&Tree::new(), Actor::Host, &|_| Limits::ZERO)
        .unwrap();
    Channels::endpoints(ch)
}

/// The oldest turn of the next session with some, as the kernel takes it
/// once the answer has room for 4 bytes.
fn next_turn(net: &mut Net) -> Option<(SessionEnd, Vec<u8>)> {
    let end = net.next_session()?;
    let (bytes, _) = net.take_turn(end, &mut 0, |_| 4).ok()?;
    Some((end, bytes))
}

/// The next message on `h`, whole, with its handles.
fn take(net: &mut Net, h: Handle) -> Result<(Vec<u8>, Vec<u32>)> {
    let (mut out, mut hs) = (Vec::new(), [0; H]);
    match net.recv_message(h, usize::MAX, &mut hs, &mut |p| {
        out.extend_from_slice(p);
        true
    })? {
        Recv::Message { handles, .. } => Ok((out, hs[..handles].to_vec())),
        _ => Err(Error::ConnReset),
    }
}

/// A message wakes the waiters of the sockets holding its endpoint only,
/// and keeps its boundaries.
#[test]
fn endpoint_messages_wake_only_their_endpoint() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let [c, _] = channel(&mut net);
    let x = net.endpoint(a, 10, ALL).unwrap();
    let y = net.endpoint(b, 11, ALL).unwrap();
    let other = net.endpoint(c, 12, ALL).unwrap();
    assert_eq!(net.kind(y), Ok((Family::Unix, Type::SeqPacket)));
    assert_eq!(net.endpoint_of(y), Some((b, 11, ALL)));
    assert_eq!(net.poll(y) & events::IN, 0);
    assert_eq!(take(&mut net, y), Err(Error::Again));
    net.end_call(|| Some(1)); // waits on `y`
    assert_eq!(net.poll(other), events::OUT);
    net.end_call(|| Some(2)); // waits on `other`
    net.send_message(x, b"hello", &[]).unwrap();
    net.send_message(x, b"world!", &[]).unwrap();
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [1], "only the waiter of the peer endpoint");
    assert_eq!(net.poll(y), events::IN | events::OUT);
    let (mut buf, mut hs) = ([0u8; 3], [0; H]);
    let mut at = 0;
    let got = net.recv_message(y, 3, &mut hs, &mut |p| {
        buf[at..at + p.len()].copy_from_slice(p);
        at += p.len();
        true
    });
    assert_eq!(got, Ok(Recv::Message { len: 5, handles: 0 }));
    assert_eq!(&buf, b"hel", "cut to the buffer");
    assert_eq!(take(&mut net, y), Ok((b"world!".to_vec(), vec![])));
}

/// A receive wakes the peer's waiters only when the queue it takes from
/// had no room for a largest message: a sender can have waited only then,
/// and a peer waiting for a reply is left alone (as a stream socket wakes
/// its writer only from a full buffer).
#[test]
fn a_receive_wakes_the_sender_only_from_a_queue_without_room() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let x = net.endpoint(a, 1, ALL).unwrap();
    let y = net.endpoint(b, 2, ALL).unwrap();
    net.send_message(x, b"ping", &[]).unwrap();
    assert_eq!(take(&mut net, x), Err(Error::Again));
    net.end_call(|| Some(7)); // waits for the reply on `x`
    net.drain_woken(drop);
    take(&mut net, y).unwrap();
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert!(woken.is_empty(), "nothing it waits for came: {woken:?}");
    // A queue that cannot take a largest message: its sender may wait.
    let big = vec![0; MESSAGE_MAX as usize];
    let fill = (QUEUE_BYTES_MAX / MESSAGE_MAX) as usize;
    for _ in 0..fill {
        net.send_message(x, &big, &[]).unwrap();
    }
    assert_eq!(net.send_message(x, b"m", &[]), Err(Error::Again));
    net.end_call(|| Some(7));
    take(&mut net, y).unwrap();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [7], "room for the sender");
    // Room for a largest message already: the next receive wakes nobody.
    assert_eq!(take(&mut net, x), Err(Error::Again));
    net.end_call(|| Some(7));
    net.drain_woken(drop);
    take(&mut net, y).unwrap();
    woken.clear();
    net.drain_woken(|k| woken.push(k));
    assert!(woken.is_empty(), "the sender had room: {woken:?}");
}

/// A full queue refuses with `Again` and a receive wakes the senders; the
/// rights of the grant are kept.
#[test]
fn endpoint_queues_are_bounded_and_rights_kept() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let x = net.endpoint(a, 1, Rights::SEND).unwrap();
    let y = net.endpoint(b, 2, Rights::RECEIVE).unwrap();
    for _ in 0..QUEUE_MESSAGES_MAX {
        net.send_message(x, b"m", &[]).unwrap();
    }
    assert_eq!(net.send_message(x, b"m", &[]), Err(Error::Again));
    assert_eq!(net.poll(x), 0, "no room");
    net.end_call(|| Some(7));
    take(&mut net, y).unwrap();
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [7], "room for the sender");
    assert_eq!(net.poll(x), events::OUT);
    assert_eq!(net.send_message(y, b"back", &[]), Err(Error::Access));
    assert_eq!(take(&mut net, x), Err(Error::Access));
    assert_eq!(
        net.send_message(x, b"", &[y]),
        Err(Error::Access),
        "no carry right"
    );
    let s = net.socket(Family::Unix, Type::SeqPacket).unwrap();
    assert_eq!(net.send_message(s, b"", &[]), Err(Error::NotConn));
    assert_eq!(
        net.socket(Family::Inet, Type::SeqPacket),
        Err(Error::OpNotSupp)
    );
}

/// The endpoint closes with its last socket: the peer reads what is queued
/// then end of file, its sends fail with `EPIPE`, the handles queued on
/// the closed endpoint are released and every grant is handed back.
#[test]
fn endpoint_closes_with_its_last_socket() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let [t0, t1] = channel(&mut net);
    let x = net.endpoint(a, 1, ALL).unwrap();
    let x2 = net.endpoint(a, 2, ALL).unwrap();
    let y = net.endpoint(b, 3, ALL).unwrap();
    let inner = net.endpoint(t0, 4, ALL).unwrap();
    let far = net.endpoint(t1, 5, ALL).unwrap();
    net.send_message(y, b"for x", &[inner]).unwrap();
    net.send_message(x, b"last", &[]).unwrap();
    assert_eq!(net.end_grants(a).collect::<Vec<_>>(), [2, 1]);
    net.release(x);
    assert_eq!(net.take_dropped(), [1]);
    assert_eq!(net.poll(y) & events::HUP, 0, "x2 still holds it");
    net.end_call(|| Some(9));
    net.release(x2);
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert!(woken.contains(&9), "the peer sees the close");
    assert_eq!(net.take_dropped(), [2, 4], "the handle in flight too");
    assert_eq!(
        net.poll(far) & events::HUP,
        events::HUP,
        "t0 closed with it"
    );
    assert_eq!(
        net.poll(y),
        events::IN | events::OUT | events::HUP | events::RDHUP
    );
    assert_eq!(take(&mut net, y), Ok((b"last".to_vec(), vec![])));
    let mut hs = [0; H];
    assert_eq!(
        net.recv_message(y, 8, &mut hs, &mut |_| true),
        Ok(Recv::End)
    );
    assert_eq!(net.send_message(y, b"x", &[]), Err(Error::Pipe));
    net.release(y);
    net.release(far);
    assert_eq!(net.open(), 0);
    assert_eq!(net.take_dropped(), [3, 5]);
    assert_eq!(net.channels().owner(a >> 1), None, "the channels ended");
}

/// Endpoints in flight in each other's queues, which no socket outside a
/// message holds any more, stay until their grants go with their holder
/// (the cell that would have received them ends), then are all released
/// without recursion.
#[test]
fn endpoint_cycles_are_released() {
    let mut net = Net::new();
    let mut hs = Vec::new();
    let mut ends = Vec::new();
    for g in 0..100 {
        let [a, b] = channel(&mut net);
        ends.push((net.endpoint(a, 2 * g, ALL).unwrap(), b));
        hs.push(net.endpoint(b, 2 * g + 1, ALL).unwrap());
    }
    // Each channel's far end travels in the next channel's queue.
    for i in 0..100 {
        let (x, _) = ends[(i + 1) % 100];
        net.send_message(x, b"", &[hs[i]]).unwrap();
    }
    for (x, _) in ends {
        net.release(x);
    }
    assert_eq!(net.take_dropped().len(), 100);
    assert_eq!(net.open(), 100, "the far ends, in flight");
    for g in 0..100 {
        net.grant_gone(2 * g + 1);
    }
    assert_eq!(net.open(), 0, "every socket closed");
    // The first revocation closed a channel, which released the rest in
    // flight: their grants come back as dropped.
    assert_eq!(net.take_dropped().len(), 99);
}

/// A revoked grant's sockets read as closed at once, whatever is queued,
/// and the endpoint closes when no other socket holds it.
#[test]
fn endpoint_revoked_reads_closed() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let x = net.endpoint(a, 1, ALL).unwrap();
    let y = net.endpoint(b, 2, ALL).unwrap();
    let y2 = net.endpoint(b, 3, ALL).unwrap();
    net.send_message(x, b"queued", &[]).unwrap();
    net.end_call(|| None);
    net.poll(y);
    net.end_call(|| Some(4));
    net.grant_gone(2);
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [4]);
    let mut hs = [0; H];
    assert_eq!(
        net.recv_message(y, 8, &mut hs, &mut |_| true),
        Ok(Recv::End)
    );
    assert_eq!(net.send_message(y, b"x", &[]), Err(Error::Pipe));
    assert_eq!(net.endpoint_of(y), None);
    assert_eq!(net.poll(x) & events::HUP, 0, "y2 holds the endpoint");
    assert_eq!(take(&mut net, y2), Ok((b"queued".to_vec(), vec![])));
    net.grant_gone(3);
    assert_eq!(net.poll(x) & events::HUP, events::HUP);
    net.release(y);
    assert_eq!(
        net.take_dropped(),
        [] as [u32; 0],
        "a revoked grant is gone already"
    );
}

/// A copy's endpoint reads as closed (design D13 of `add-cell-hierarchy`),
/// and a snapshot record of one comes back closed unless this boot parked
/// it (format version 12, task 2.6: then it comes back as it is).
#[test]
fn endpoint_copies_read_closed() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let x = net.endpoint(a, 1, ALL).unwrap();
    let y = net.endpoint(b, 2, ALL).unwrap();
    let copy = net.fork(x, 9).unwrap();
    assert_eq!(net.kind(copy), Ok((Family::Unix, Type::SeqPacket)));
    assert_eq!(net.endpoint_of(copy), None);
    assert_eq!(net.send_message(copy, b"x", &[]), Err(Error::Pipe));
    assert_eq!(net.take_error(copy), Ok(None), "no reset reported");
    let r = net.export(y, 0).unwrap();
    assert_eq!((r.ty, r.state), (Type::SeqPacket, Saved::Reset));
    let park = r.parked.expect("parked for its cell's resume");
    let mut bytes = Vec::new();
    encode_records(core::slice::from_ref(&r), &mut bytes);
    assert_eq!(decode_records(&bytes), Ok(vec![r.clone()]));
    // Not parked in this boot: closed.
    let elsewhere = Record {
        parked: Some(Park {
            boot: park.boot ^ 1,
            ..park
        }),
        ..r.clone()
    };
    assert_eq!(net.parked_endpoint(&elsewhere, 0), None);
    assert_eq!(
        net.parked_endpoint(&r, 0),
        Some((b, 2, ALL)),
        "named, still parked"
    );
    let (back, _) = net.adopt(&elsewhere, 0, 9).unwrap();
    let mut hs = [0; H];
    assert_eq!(
        net.recv_message(back, 8, &mut hs, &mut |_| true),
        Ok(Recv::End)
    );
    // Parked here: the same socket, holding its endpoint, with what was
    // sent to it meanwhile; once only.
    net.release(y);
    net.send_message(x, b"meanwhile", &[]).unwrap();
    let (again, _) = net.adopt(&r, 0, 9).unwrap();
    assert_eq!(again, y);
    assert_eq!(take(&mut net, y), Ok((b"meanwhile".to_vec(), vec![])));
    assert_eq!(net.parked_endpoint(&r, 0), None, "taken back");
    let (twice, _) = net.adopt(&r, 0, 9).unwrap();
    assert_ne!(twice, y);
    assert_eq!(
        net.recv_message(twice, 8, &mut hs, &mut |_| true),
        Ok(Recv::End)
    );
    // A sequenced-packet record of the Inet family is refused.
    bytes[4] = 0;
    assert_eq!(decode_records(&bytes), Err(DecodeError::Corrupt));
}

/// A channel cell 7 made, both ends taken by the kernel's sockets of no
/// grant: its endpoints.
fn cell_channel(net: &mut Net, owner: u32) -> [u32; 2] {
    let mut t = Tree::new();
    let spec = rhizo_cap::Spec::default();
    t.add_root(owner, spec, 0).unwrap();
    let ch = net
        .channels_mut()
        .create(&t, Actor::Cell(owner), &|_| Limits::ZERO)
        .unwrap();
    Channels::endpoints(ch)
}

/// Spec `cell-hierarchy`, "Accepting from the inbox": a cell's inbox is
/// one listener, made at its first use, where channels opened to it wait
/// (at most 64) until accepted; with the cell it closes, and the channels
/// still waiting there read as closed to their openers.
#[test]
fn inbox_queues_channels_until_accepted() {
    let mut net = Net::new();
    let inbox = net.inbox(5).unwrap();
    assert_eq!(net.inbox(5), Ok(inbox), "one per cell");
    assert_eq!(net.kind(inbox), Ok((Family::Unix, Type::SeqPacket)));
    assert_eq!(net.poll(inbox), 0, "nothing waits");
    net.end_call(|| Some(5)); // the cell waits on it
    let [a, b] = cell_channel(&mut net, 6);
    let opener = net.endpoint(a, 1, Rights::SEND | Rights::RECEIVE).unwrap();
    let theirs = net.endpoint(b, 2, Rights::SEND | Rights::RECEIVE).unwrap();
    net.deliver(5, theirs).unwrap();
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [5], "the inbox's waiter");
    assert_eq!(net.poll(inbox), events::IN);
    net.send_message(opener, b"hi", &[]).unwrap();
    assert!(!net.take_after(5), "nothing for the kernel yet");
    let got = net.accept(inbox).unwrap();
    assert_eq!(got, theirs);
    assert!(
        net.take_after(5) && net.take_received(),
        "a channel received"
    );
    assert!(!net.take_after(5) && !net.take_received(), "once");
    assert_eq!(take(&mut net, got), Ok((b"hi".to_vec(), vec![])));
    assert!(
        net.take_after(5) && net.take_received(),
        "a message received"
    );
    assert_eq!(net.accept(inbox), Err(Error::Again));
    // A full inbox refuses the next channel, changing nothing.
    let mut waiting = Vec::new();
    for g in 0..INBOX_MAX {
        let [_, e] = cell_channel(&mut net, 6);
        let s = net.endpoint(e, 100 + g, Rights::RECEIVE).unwrap();
        net.deliver(5, s).unwrap();
        waiting.push(s);
    }
    let [c, d] = cell_channel(&mut net, 6);
    let first = net.endpoint(c, 3, Rights::SEND).unwrap();
    let late = net.endpoint(d, 4, Rights::RECEIVE).unwrap();
    assert_eq!(net.deliver(5, late), Err(Error::ConnRefused));
    net.release(late);
    assert_eq!(net.send_message(first, b"x", &[]), Err(Error::Pipe));
    // The inbox of a copy is its own; the one it inherited reads closed.
    let copy = net.fork(inbox, 9).unwrap();
    assert_eq!(net.accept(copy), Err(Error::Invalid));
    let r = net.export(inbox, 0).unwrap();
    assert_eq!((r.state, r.parked), (Saved::Reset, None), "never parked");
    // With the cell, the inbox and its waiting channels go.
    let before = net.open();
    net.take_dropped();
    net.cell_ended(5, b"");
    assert_eq!(net.open(), before - 1 - INBOX_MAX as usize);
    assert_eq!(net.take_dropped().len(), INBOX_MAX as usize);
    let new = net.inbox(5).unwrap();
    assert_eq!(net.accept(new), Err(Error::Again), "a new one, empty");
}

/// The kernel holds an endpoint for a cell's observer: the cell's output
/// goes there, what does not fit is dropped (the cell never waits), the
/// last message comes before end of file, and an observer that goes
/// takes the endpoint with it; its channel's room comes back to its
/// creator.
#[test]
fn held_endpoints_observe_a_cell() {
    let mut net = Net::new();
    let [a, b] = cell_channel(&mut net, 6);
    let watcher = net.endpoint(a, 1, Rights::RECEIVE).unwrap();
    assert!(!net.observed());
    net.hold(b, 5, 40, true, false).unwrap();
    assert!(net.observed());
    net.poll(watcher);
    net.end_call(|| Some(6));
    net.tell(5, b"out");
    net.tell(8, b"another cell's");
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [6]);
    for _ in 0..QUEUE_MESSAGES_MAX {
        net.tell(5, b"more");
    }
    assert_eq!(take(&mut net, watcher), Ok((b"out".to_vec(), vec![])));
    let mut n = 0;
    while take(&mut net, watcher).is_ok() {
        n += 1;
    }
    assert_eq!(n, QUEUE_MESSAGES_MAX - 1, "the rest was dropped");
    net.cell_ended(5, b"ended");
    assert_eq!(take(&mut net, watcher), Ok((b"ended".to_vec(), vec![])));
    let mut hs = [0; H];
    assert_eq!(
        net.recv_message(watcher, 8, &mut hs, &mut |_| true),
        Ok(Recv::End)
    );
    assert!(!net.observed());
    assert_eq!(net.take_refunds(6), 0, "the watcher still holds its end");
    net.release(watcher);
    assert!(net.has_refunds());
    assert_eq!(net.take_refunds(6), 1);
    // An observer that left first: the next output closes the endpoint.
    let [c, d] = cell_channel(&mut net, 6);
    let w = net.endpoint(c, 2, Rights::RECEIVE).unwrap();
    net.hold(d, 5, 41, true, false).unwrap();
    net.release(w);
    net.tell(5, b"nobody");
    assert!(!net.observed());
    assert_eq!(net.take_refunds(6), 1);
    // A revoked cell handle closes what it opened.
    let [e, f] = cell_channel(&mut net, 6);
    let w = net.endpoint(e, 3, Rights::RECEIVE).unwrap();
    net.hold(f, 5, 42, true, false).unwrap();
    net.grant_gone(42);
    assert_eq!(
        net.recv_message(w, 8, &mut hs, &mut |_| true),
        Ok(Recv::End)
    );
}

/// Standard input with room for this many bytes, and what came.
struct Taken<'a>(usize, &'a mut Vec<Vec<u8>>);

impl Input for Taken<'_> {
    fn has_room(&mut self, len: usize) -> bool {
        len <= self.0
    }
    fn push(&mut self, bytes: &[u8]) -> bool {
        self.0 -= bytes.len();
        self.1.push(bytes.to_vec());
        true
    }
}

/// The input of a cell that takes none.
struct NoInput;

impl Input for NoInput {
    fn has_room(&mut self, _: usize) -> bool {
        true
    }
    fn push(&mut self, _: &[u8]) -> bool {
        false
    }
}

/// The kernel holds an endpoint for a cell's input: what its sender
/// writes wakes the cell and waits there whole, never making the sender
/// wait (past the queue's bound it is dropped), until the kernel hands it
/// over as it fits the cell's standard input.
#[test]
fn held_endpoints_take_input_for_a_cell() {
    let mut net = Net::new();
    let [a, b] = cell_channel(&mut net, 6);
    let writer = net.endpoint(a, 1, Rights::SEND).unwrap();
    net.hold(b, 5, 40, false, true).unwrap();
    assert!(!net.has_input() && !net.observed());
    net.send_message(writer, b"first", &[]).unwrap();
    net.send_message(writer, b"second", &[]).unwrap();
    assert!(net.has_input() && net.input_for(5) && !net.input_for(6));
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [5, 5], "the cell, to take its input");
    let mut got: Vec<Vec<u8>> = Vec::new();
    net.take_input(5, &mut Taken(8, &mut got));
    assert_eq!(got, [b"first".to_vec()], "only what fits");
    assert!(net.input_for(5), "the rest waits");
    net.take_input(5, &mut Taken(64, &mut got));
    assert_eq!(got[1], b"second");
    assert!(!net.has_input());
    for _ in 0..QUEUE_MESSAGES_MAX + 3 {
        assert_eq!(net.send_message(writer, b"m", &[]), Ok(()), "never waits");
    }
    net.cell_ended(5, b"");
    assert!(!net.has_input());
    assert_eq!(net.send_message(writer, b"m", &[]), Err(Error::Pipe));
    // A sender that closed takes back nothing it sent (design D9): the
    // input waits, and the endpoint goes once it was taken.
    let [e, f] = cell_channel(&mut net, 6);
    let gone = net.endpoint(e, 3, Rights::SEND).unwrap();
    net.hold(f, 5, 42, false, true).unwrap();
    net.forget_grant(42); // its handle dropped with its holder
    net.send_message(gone, b"last words", &[]).unwrap();
    net.release(gone);
    net.grant_gone(42);
    assert!(net.input_for(5), "a dropped handle closes nothing");
    let mut late = Vec::new();
    net.take_input(5, &mut Taken(64, &mut late));
    assert_eq!(late, [b"last words".to_vec()]);
    assert!(net.has_refunds(), "the channel ended");
    assert_eq!(net.take_refunds(6), 1);
    // A cell that takes no input: the endpoint closes.
    let [c, d] = cell_channel(&mut net, 6);
    let writer = net.endpoint(c, 2, Rights::SEND).unwrap();
    net.hold(d, 5, 41, false, true).unwrap();
    net.send_message(writer, b"lost", &[]).unwrap();
    net.take_input(5, &mut NoInput);
    assert!(!net.has_input());
    assert_eq!(net.send_message(writer, b"m", &[]), Err(Error::Pipe));
}

/// A channel outlives the cell that made it while the kernel or another cell
/// holds an end. Without a cell to count it, it takes no more messages and
/// delivers what waits; nothing stays to be done after every later call of
/// every cell.
#[test]
fn a_channel_of_an_ended_cell_leaves_no_refund() {
    let mut net = Net::new();
    // Input the kernel holds for cell 5, sent by cell 6, which ends first.
    let [a, b] = cell_channel(&mut net, 6);
    let writer = net.endpoint(a, 1, Rights::SEND).unwrap();
    net.hold(b, 5, 40, false, true).unwrap();
    net.send_message(writer, b"waits", &[]).unwrap();
    net.release(writer);
    // And an end cell 7 holds.
    let [c, d] = cell_channel(&mut net, 6);
    let mine = net.endpoint(c, 2, Rights::SEND).unwrap();
    let theirs = net.endpoint(d, 3, Rights::RECEIVE).unwrap();
    // Full: a sender waits for room.
    while net.send_message(mine, b"full", &[]).is_ok() {}
    assert_eq!(net.end_events(c) & (events::IN | events::OUT), 0);
    net.poll(mine);
    net.end_call(|| Some(1));
    net.drain_woken(drop);
    net.cell_ended(6, b"");
    net.shut_channels(6);
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [1], "the sender that waits");
    assert_eq!(
        net.end_events(c) & (events::IN | events::OUT),
        events::IN | events::OUT,
        "it fails at once"
    );
    assert_eq!(net.send_message(mine, b"more", &[]), Err(Error::Pipe));
    for _ in 0..64 {
        assert_eq!(take(&mut net, theirs), Ok((b"full".to_vec(), vec![])));
    }
    let mut hs = [0; H];
    let last = net.recv_message(theirs, 8, &mut hs, &mut |_| true);
    assert_eq!(last, Ok(Recv::End));
    net.release(mine);
    net.cell_ended(5, b"");
    net.release(theirs);
    assert!(!net.has_refunds(), "a refund nobody takes");
    net.take_after(5);
    assert!(!net.take_after(5), "nothing left to do after a call");
}

/// The room of channels that ended waits for the cell that made them, which
/// may sleep for ever: the calls of other cells find nothing to do for it
/// (issue #741), and each creator takes its own at once.
#[test]
fn room_waiting_for_a_cell_is_no_work_for_others() {
    let mut net = Net::new();
    for creator in (6..=106).cycle().take(4096) {
        let [a, b] = cell_channel(&mut net, creator);
        let mine = net.endpoint(a, 1, Rights::SEND).unwrap();
        let theirs = net.endpoint(b, 2, Rights::RECEIVE).unwrap();
        net.release(mine);
        net.release(theirs);
    }
    while net.has_dropped() {
        net.take_dropped();
    }
    net.take_after(5);
    assert!(!net.take_after(5), "nothing for this cell");
    assert!(net.take_after(6), "its room");
    assert_eq!((net.take_refunds(6), net.take_refunds(6)), (41, 0));
    assert!(!net.take_after(6), "all taken");
    assert_eq!(net.take_refunds(106), 40);
    // What the kernel has to do whoever called is still said to all.
    let [a, _] = cell_channel(&mut net, 5);
    let end = net.endpoint(a, 3, Rights::SEND).unwrap();
    net.release(end);
    assert!(net.take_after(5) && net.has_dropped());
}

/// Design D13 (task 2.6): a suspended cell keeps its inbox, where channels
/// opened to it wait, while the streams of its observers end without a
/// last word; resumed under a new identifier, its inbox and the room of
/// its channels that ended meanwhile follow it.
#[test]
fn a_suspended_cell_keeps_its_inbox() {
    let mut net = Net::new();
    let inbox = net.inbox(5).unwrap();
    // An observer of cell 5: the kernel holds the other end.
    let [o, k] = cell_channel(&mut net, 6);
    let observer = net.endpoint(o, 1, Rights::RECEIVE).unwrap();
    net.hold(k, 5, 2, true, false).unwrap();
    net.cell_suspended(5);
    let mut hs = [0; H];
    assert_eq!(
        net.recv_message(observer, 8, &mut hs, &mut |_| true),
        Ok(Recv::End),
        "the stream ends, nothing more"
    );
    let [a, b] = cell_channel(&mut net, 6);
    let opener = net.endpoint(a, 3, Rights::SEND).unwrap();
    let theirs = net.endpoint(b, 4, Rights::RECEIVE).unwrap();
    net.deliver(5, theirs).unwrap();
    net.send_message(opener, b"waiting", &[]).unwrap();
    // A channel cell 5 made ends while it is suspended.
    let [c, d] = cell_channel(&mut net, 5);
    let mine = net.endpoint(c, 7, Rights::SEND).unwrap();
    net.channels_mut().close(d, &mut |_| {});
    net.release(mine);
    net.rekey_cell(5, 8);
    assert_eq!(net.inbox(8), Ok(inbox), "the same inbox");
    let got = net.accept(inbox).unwrap();
    assert_eq!(take(&mut net, got), Ok((b"waiting".to_vec(), vec![])));
    assert_eq!((net.take_refunds(5), net.take_refunds(8)), (0, 1));
}

/// Change `keep-kernel-endpoint`: a suspended cell's kernel endpoint stays
/// served, with its rights; a request the kernel had not taken waits for
/// the resume, and no one is asked meanwhile. It goes with the parked end
/// if the snapshot is dropped.
#[test]
fn a_suspended_cell_keeps_its_kernel_endpoint() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    net.serve(b, 5, 0b101).unwrap();
    net.send_message(cell, b"early", &[]).unwrap();
    net.cell_suspended(5);
    assert!(!net.has_requests() && net.take_request().is_none());
    net.rekey_cell(5, 8);
    assert_eq!((net.kernel_rights(5), net.kernel_rights(8)), (0, 0b101));
    assert!(net.has_requests(), "it waited");
    let got = net.take_request().unwrap();
    assert_eq!((got.cell, &got.bytes[..]), (8, &b"early"[..]));
    net.answer(8, b"done", &[]).unwrap();
    assert_eq!(take(&mut net, cell), Ok((b"done".to_vec(), vec![])));
    net.cell_suspended(8);
    net.rekey_cell(8, 9);
    assert!(!net.has_requests(), "none waited");
    net.cell_suspended(9);
    net.release(cell);
    assert!(!net.serves(b));
}

/// Change `keep-kernel-endpoint`: a kernel endpoint whose grant is revoked
/// while its cell is suspended is gone when the cell is back, and the
/// request that waited on it is never served.
#[test]
fn a_kernel_endpoint_revoked_meanwhile_is_not_kept() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    net.serve(b, 5, 0b101).unwrap();
    net.send_message(cell, b"early", &[]).unwrap();
    net.cell_suspended(5);
    net.grant_gone(1);
    net.rekey_cell(5, 8);
    assert_eq!(net.kernel_rights(8), 0);
    assert!(!net.has_requests() && net.take_request().is_none());
    assert_eq!(net.send_message(cell, b"late", &[]), Err(Error::Pipe));
}

/// Keys of cell handles (design D13, finding S15): the same words under
/// the same secret give the same key, other words or another secret
/// another.
#[test]
fn handle_keys_depend_on_the_secret() {
    let mut net = Net::new();
    net.set_secret([1, 2]);
    net.set_boot(77);
    let key = net.seal(&[1 << 32 | 5, 9]);
    assert_eq!(net.boot(), 77);
    assert_eq!(net.seal(&[1 << 32 | 5, 9]), key);
    assert_ne!(net.seal(&[1 << 32 | 5, 10]), key);
    assert_ne!(net.seal(&[9, 1 << 32 | 5]), key, "order counts");
    net.set_secret([1, 3]);
    assert_ne!(net.seal(&[1 << 32 | 5, 9]), key);
}

/// An operation of [`sockets_by_grant_match_a_scan`].
#[derive(Debug, Clone)]
enum EndOp {
    /// A socket on an endpoint (of four channels) for a grant (of eight).
    Endpoint(u32, u32),
    /// A socket released.
    Release(usize),
    /// A grant revoked, or gone with its holder.
    Gone(u32),
    /// A socket carried in a message over another.
    Carry(usize, usize),
    /// A socket of a copy of its cell.
    Fork(usize),
}

fn end_op() -> impl Strategy<Value = EndOp> {
    prop_oneof![
        4 => (0u32..8, 0u32..8).prop_map(|(e, g)| EndOp::Endpoint(e, g)),
        2 => (0usize..16).prop_map(EndOp::Release),
        2 => (0u32..8).prop_map(EndOp::Gone),
        2 => (0usize..16, 0usize..16).prop_map(|(h, over)| EndOp::Carry(h, over)),
        1 => (0usize..16).prop_map(EndOp::Fork),
    ]
}

proptest! {
    /// Change `grant-gone-index`: after any sequence of endpoint sockets
    /// made, released, carried in messages and copied, and of grants going,
    /// the sockets by grant are those a scan finds (`Net::check`), and no
    /// socket holds an endpoint through a grant that went.
    #[test]
    fn sockets_by_grant_match_a_scan(ops in proptest::collection::vec(end_op(), 1..80)) {
        let mut net = Net::new();
        let ends: Vec<u32> = (0..4).flat_map(|_| channel(&mut net)).collect();
        let mut held: Vec<Handle> = Vec::new();
        let mut gone: Vec<u32> = Vec::new();
        let pick = |v: &[Handle], i: usize| v.get(i % v.len().max(1)).copied();
        for op in &ops {
            match *op {
                EndOp::Endpoint(e, g) => {
                    // A grant that went never comes back under its number
                    // while its sockets are still held.
                    if !gone.contains(&g)
                        && let Ok(h) = net.endpoint(ends[e as usize], g, ALL)
                    {
                        held.push(h);
                    }
                }
                EndOp::Release(i) => {
                    if let Some(h) = pick(&held, i) {
                        held.retain(|&x| x != h);
                        net.release(h);
                    }
                }
                EndOp::Gone(g) => {
                    net.grant_gone(g);
                    gone.push(g);
                }
                EndOp::Carry(i, over) => {
                    if let (Some(h), Some(o)) = (pick(&held, i), pick(&held, over))
                        && h != o
                        && net.send_message(o, b"", &[h]).is_ok()
                    {
                        held.retain(|&x| x != h);
                    }
                }
                EndOp::Fork(i) => {
                    if let Some(h) = pick(&held, i) {
                        held.push(net.fork(h, 9).unwrap());
                    }
                }
            }
            prop_assert_eq!(net.check(), Ok(()), "after {:?}", op);
            for &h in &held {
                let g = net.endpoint_of(h).map(|(_, g, _)| g);
                prop_assert!(g.is_none_or(|g| !gone.contains(&g)), "after {:?}", op);
            }
        }
    }
}

/// A kernel endpoint (design D10 of `add-cell-hierarchy`): what the cell
/// sends there waits for the kernel, with the sockets it carried, and
/// never wakes anyone; the kernel's answer wakes the cell, comes with the
/// sockets it gives, and sets no sticky bit; the endpoint goes with the
/// cell.
#[test]
fn kernel_endpoints_take_requests_and_answer() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    assert_eq!(net.serve(b, 5, 0), Err(Error::Invalid), "no rights");
    let cell = net.endpoint(a, 1, ALL).unwrap();
    net.serve(b, 5, 0b101).unwrap();
    assert!(net.serves(b) && !net.serves(a));
    assert_eq!((net.kernel_rights(5), net.kernel_rights(1)), (0b101, 0));
    assert!(!net.has_requests() && net.take_request().is_none());
    // A request with a socket it names.
    let [c, _] = channel(&mut net);
    let sent = net.endpoint(c, 2, ALL).unwrap();
    net.retain(sent);
    net.send_message(cell, b"ask", &[sent]).unwrap();
    net.send_message(cell, b"again", &[]).unwrap();
    assert!(net.has_requests() && net.take_after(5));
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert!(woken.is_empty(), "nobody to wake");
    let first = net.take_request().unwrap();
    assert_eq!(
        (
            first.cell,
            first.rights,
            &first.bytes[..],
            &first.handles[..]
        ),
        (5, 0b101, &b"ask"[..], &[sent][..])
    );
    net.release(sent);
    assert_eq!(net.take_request().unwrap().bytes, b"again");
    assert!(!net.has_requests() && net.take_request().is_none());
    // The answer, with a socket it gives.
    net.end_call(|| Some(5)); // the cell waits on its end
    let [d, _] = channel(&mut net);
    let given = net.endpoint(d, 3, ALL).unwrap();
    net.answer(5, b"done", &[given]).unwrap();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [5]);
    let _ = net.take_received();
    assert_eq!(take(&mut net, cell), Ok((b"done".to_vec(), vec![given])));
    assert!(!net.take_received(), "the kernel is no other cell");
    assert_eq!(net.answer(6, b"x", &[]), Err(Error::Pipe), "no endpoint");
    // A cell that reads no answers: past its queue they are dropped.
    for _ in 0..QUEUE_MESSAGES_MAX {
        net.answer(5, b"r", &[]).unwrap();
    }
    assert_eq!(net.answer(5, b"r", &[]), Err(Error::Again));
    // Gone with the cell, requests waiting included.
    net.send_message(cell, b"late", &[]).unwrap();
    net.cell_ended(5, b"");
    assert!(!net.serves(b) && !net.has_requests());
    assert_eq!(net.send_message(cell, b"m", &[]), Err(Error::Pipe));
}

/// Change `add-accelerators` (design D4): what a cell sends on an
/// accelerator session the kernel holds waits for the kernel as a turn,
/// whatever handles it carried released; the kernel's answer wakes the
/// cell; the session ends with the cell's end, the cell or its handle, and
/// the turns waiting on it go with it.
#[test]
fn accelerator_sessions_take_turns_and_answer() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    let b = net.hold_session(b, 5, 40).unwrap();
    assert_eq!(net.session(b), Some((5, 40)));
    assert_eq!(net.sessions_of(40).collect::<Vec<_>>(), [b]);
    assert!(!net.serves(b.number), "no kernel endpoint");
    assert!(!net.has_requests() && net.next_session().is_none());
    let [c, _] = channel(&mut net);
    let sent = net.endpoint(c, 2, ALL).unwrap();
    net.send_message(cell, b"turn", &[sent]).unwrap();
    net.send_message(cell, b"again", &[]).unwrap();
    assert!(net.has_requests() && net.has_turns() && net.take_after(5));
    assert!(net.take_request().is_none(), "no request");
    let mut woken = Vec::new();
    net.drain_woken(|k| woken.push(k));
    assert!(woken.is_empty(), "nobody to wake");
    assert_eq!(net.next_session(), Some(b));
    assert!(!net.has_requests() && !net.has_turns() && net.next_session().is_none());
    assert_eq!(net.turns(b), 2);
    let mut take_turn = || net.take_turn(b, &mut 0, |_| 4);
    assert_eq!(take_turn(), Ok((b"turn".to_vec(), true)), "more queued");
    assert_eq!(take_turn(), Ok((b"again".to_vec(), false)));
    assert_eq!(take_turn(), Err(Error::Again));
    net.end_call(|| Some(5)); // the cell waits on its end
    net.answer_turn(b, b"tokens").unwrap();
    net.drain_woken(|k| woken.push(k));
    assert_eq!(woken, [5]);
    assert_eq!(take(&mut net, cell), Ok((b"tokens".to_vec(), vec![])));
    assert_eq!(net.session_at(a), None, "no session");
    assert_eq!(net.session_at(b.number), Some(b));
    // A handle dropped: the session stays, naming no handle.
    net.forget_grant(40);
    assert_eq!(net.session(b), Some((5, u32::MAX)));
    // The cell's end closes: the session ends, its turns with it.
    net.send_message(cell, b"late", &[]).unwrap();
    net.release(cell);
    assert_eq!(net.session(b), None);
    assert!(!net.has_requests() && net.next_session().is_none());
    assert_eq!(net.take_turn(b, &mut 0, |_| 4), Err(Error::Pipe));
    assert_eq!(net.answer_turn(b, b"x"), Err(Error::Pipe));
    // Gone with the handle, and with the cell.
    let [d, e] = channel(&mut net);
    let _mine = net.endpoint(d, 3, ALL).unwrap();
    let e = net.hold_session(e, 5, 41).unwrap();
    net.grant_gone(41);
    assert_eq!(net.session(e), None);
    let [f, g] = channel(&mut net);
    let _mine = net.endpoint(f, 4, ALL).unwrap();
    let g = net.hold_session(g, 5, 42).unwrap();
    net.cell_ended(5, b"");
    assert_eq!(net.session(g), None);
    assert_eq!(
        net.hold_session(g.number, 5, 42),
        Err(Error::Invalid),
        "closed"
    );
}

/// Change `one-answer-per-turn` (design D1): a turn is taken once its
/// longest answer fits, told by its first word, and stays queued until
/// then. An answer that has no room all the same ends the session: the cell
/// reads those before it, then end of file.
#[test]
fn a_turn_is_taken_once_its_answer_fits() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    let b = net.hold_session(b, 5, 40).unwrap();
    let longest = |word: u32| word as usize;
    for turn in [1u32, 2, 70_000] {
        net.send_message(cell, &turn.to_le_bytes(), &[]).unwrap();
    }
    net.send_message(cell, b"\x01", &[]).unwrap();
    assert!(net.take_turn(b, &mut 0, longest).is_ok());
    // All but one byte of the queue's room.
    let big = [7; MESSAGE_MAX as usize];
    for len in [big.len(), big.len(), big.len(), big.len() - 1] {
        net.answer_turn(b, &big[..len]).unwrap();
    }
    assert_eq!(net.take_turn(b, &mut 0, longest), Err(Error::TooMany));
    assert_eq!(net.turns(b), 3, "still queued");
    assert_eq!((net.next_session(), net.next_session()), (Some(b), None));
    take(&mut net, cell).unwrap();
    assert_eq!(
        net.next_session(),
        Some(b),
        "room made for a turn that waits"
    );
    let mut taken = || net.take_turn(b, &mut 0, longest).map(|t| t.0);
    assert_eq!(taken(), Ok(2u32.to_le_bytes().to_vec()));
    assert_eq!(taken(), Err(Error::TooMany), "a longer answer");
    take(&mut net, cell).unwrap();
    assert!(net.take_turn(b, &mut 0, longest).is_ok());
    assert_eq!(
        net.take_turn(b, &mut 0, longest),
        Ok((b"\x01".to_vec(), false)),
        "shorter than a word"
    );
    while net.next_session().is_some() {}
    take(&mut net, cell).unwrap();
    assert_eq!(net.next_session(), None, "no turn waits");
    net.answer_turn(b, b"").unwrap();
    // 64 messages fill it too, of any size.
    for _ in 0..QUEUE_MESSAGES_MAX - 2 {
        net.answer_turn(b, b"").unwrap();
    }
    net.send_message(cell, &[0; 4], &[]).unwrap();
    assert_eq!(net.take_turn(b, &mut 0, longest), Err(Error::TooMany));
    assert_eq!(net.answer_turn(b, b"lost"), Err(Error::Pipe));
    assert_eq!(net.session(b), None);
    for _ in 0..QUEUE_MESSAGES_MAX {
        take(&mut net, cell).unwrap();
    }
    let mut hs = [0; H];
    let end = net.recv_message(cell, 1, &mut hs, &mut |_| true);
    assert!(!matches!(end, Ok(Recv::Message { .. }) | Err(Error::Again)));
}

/// Change `add-accelerators` (design D10): a suspended cell's session
/// stays held with its parked end, the turns queued on it waiting, and
/// follows the cell resumed under a new identifier; it ends with that end
/// if the snapshot is dropped.
#[test]
fn a_suspended_cells_sessions_wait_for_its_resume() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    let b = net.hold_session(b, 5, 40).unwrap();
    net.send_message(cell, b"turn", &[]).unwrap();
    net.cell_suspended(5);
    assert_eq!(net.session(b), Some((5, 40)), "still held");
    net.rekey_cell(5, 8);
    assert_eq!(net.session(b), Some((8, 40)), "the resumed cell's");
    assert_eq!(next_turn(&mut net), Some((b, b"turn".to_vec())));
    net.answer_turn(b, b"tokens").unwrap();
    assert_eq!(take(&mut net, cell), Ok((b"tokens".to_vec(), vec![])));
    // Dropped without a resume: its end closes, and the session with it.
    net.cell_suspended(8);
    net.release(cell);
    assert_eq!(net.session(b), None);
}

/// Change `add-accelerators` (design D6): a session forked for a copy is
/// held under its source's handle, for the copy, with the turns already
/// queued waiting for the kernel; it ends with the copy's end, not with its
/// source.
#[test]
fn forked_sessions_keep_their_handle_and_turns() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let source = net.endpoint(a, 1, ALL).unwrap();
    let b = net.hold_session(b, 5, 40).unwrap();
    net.send_message(source, b"first", &[]).unwrap();
    assert_eq!(next_turn(&mut net), Some((b, b"first".to_vec())));
    let [c, d] = channel(&mut net);
    let copy = net.endpoint(c, 2, ALL).unwrap();
    // A turn the copy inherited, queued before the kernel holds its end.
    net.send_message(copy, b"queued", &[]).unwrap();
    assert!(!net.has_turns(), "not a session yet");
    let d = net.fork_session(b, d, 6).unwrap();
    assert_eq!(net.session(d), Some((6, 40)));
    assert_eq!(net.sessions_of(40).collect::<Vec<_>>(), [b, d]);
    assert!(net.has_turns() && net.take_after(5));
    assert_eq!(next_turn(&mut net), Some((d, b"queued".to_vec())));
    // A fork of a session whose first turn is not taken yet.
    let [e, f] = channel(&mut net);
    let _untaken = net.endpoint(e, 3, ALL).unwrap();
    let f = net.hold_session(f, 5, 41).unwrap();
    let [g, h] = channel(&mut net);
    let second = net.endpoint(g, 4, ALL).unwrap();
    let h = net.fork_session(f, h, 6).unwrap();
    net.send_message(second, b"own", &[]).unwrap();
    assert_eq!(next_turn(&mut net), Some((h, b"own".to_vec())));
    // The source ends; the copy's session stays until its end closes.
    net.release(source);
    assert_eq!(net.session(b), None);
    assert_eq!(net.session(d), Some((6, 40)));
    net.release(copy);
    assert_eq!(net.session(d), None);
    let [_, closed] = channel(&mut net);
    net.drop_channel(closed >> 1);
    assert_eq!(net.fork_session(h, closed, 6), Err(Error::Invalid));
}

/// Change `add-accelerators` (design D10): a session a loaded snapshot
/// recorded is held under the handle the host bound, with the turns its
/// snapshot kept waiting for the kernel; one with none waits for the
/// cell's next.
#[test]
fn restored_sessions_take_their_kept_turns() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    net.channels_mut().send(a, b"kept", &[]).unwrap();
    let b = net.restore_session(b, 5, 40).unwrap();
    assert_eq!(net.session(b), Some((5, 40)));
    assert!(net.has_turns() && net.take_after(5));
    assert_eq!(next_turn(&mut net), Some((b, b"kept".to_vec())));
    let [c, d] = channel(&mut net);
    let other = net.endpoint(c, 2, ALL).unwrap();
    let d = net.restore_session(d, 5, 41).unwrap();
    assert!(!net.has_turns());
    net.send_message(other, b"next", &[]).unwrap();
    assert_eq!(next_turn(&mut net), Some((d, b"next".to_vec())));
    net.release(cell);
    assert_eq!(net.session(b), None);
    let [_, closed] = channel(&mut net);
    net.drop_channel(closed >> 1);
    assert_eq!(net.restore_session(closed, 5, 42), Err(Error::Invalid));
}

/// Each session is found as others end and move, wherever it was before,
/// and one that ended is not, whoever took its place.
#[test]
fn sessions_are_found_where_they_moved() {
    let mut net = Net::new();
    let mut open: Vec<_> = (0..8)
        .map(|i| {
            let [a, b] = channel(&mut net);
            let cell = net.endpoint(a, i, ALL).unwrap();
            (cell, net.hold_session(b, i, 40 + i).unwrap(), i, 0)
        })
        .collect();
    for ends in [0, 3, 5, 0, 1] {
        for (_, end, i, near) in &mut open {
            assert_eq!(net.session_near(*end, near), Some((*i, 40 + *i)));
        }
        let (cell, end, _, mut near) = open.remove(ends);
        net.release(cell);
        assert_eq!(net.session_near(end, &mut near), None);
    }
}

/// A session that takes the end number of one that ended is another one:
/// what was meant for the first (an answer, a fork) does not reach it.
#[test]
fn a_session_on_an_ended_ones_number_is_another() {
    let mut net = Net::new();
    let [a, b] = channel(&mut net);
    let cell = net.endpoint(a, 1, ALL).unwrap();
    let old = net.hold_session(b, 5, 40).unwrap();
    net.release(cell);
    let [c, d] = channel(&mut net);
    assert_eq!(d, b, "the number is taken again");
    let cell = net.endpoint(c, 2, ALL).unwrap();
    let new = net.hold_session(d, 6, 41).unwrap();
    assert_eq!((net.session(old), net.session(new)), (None, Some((6, 41))));
    assert_eq!(net.session_at(b), Some(new));
    assert_eq!(net.answer_turn(old, b"late"), Err(Error::Pipe));
    assert_eq!(take(&mut net, cell), Err(Error::Again));
    let [_, f] = channel(&mut net);
    assert_eq!(net.fork_session(old, f, 7), Err(Error::Invalid));
    net.answer_turn(new, b"own").unwrap();
    assert_eq!(take(&mut net, cell), Ok((b"own".to_vec(), vec![])));
}
