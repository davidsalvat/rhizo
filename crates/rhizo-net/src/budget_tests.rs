//! Host tests of network budgets on the card (design D2 of
//! `add-budgets-v2`), against the `smoltcp` peer of `wire_tests`.

use super::tests::woken;
use super::wire_tests::{MS, World, drain, peer_at};
use super::*;

/// Network of the cell under test, and of its owner's bucket.
const NET: u32 = 5;

/// A world where network [`NET`] reaches everything, charging a bucket
/// of `bps` bytes per second and `conns` connections.
fn budgeted(bps: u64, conns: u32) -> World {
    let mut w = World::new();
    w.net.set_egress(NET, Egress::Full);
    w.net.set_budgets(&[(NET, NET, Budget { bps, conns })]);
    w
}

/// A connection of [`NET`] to the peer's echo, open.
fn connected(w: &mut World) -> Handle {
    let s = w.socket_in(NET, Type::Stream);
    assert_eq!(w.net.connect(s, &peer_at(80)), Err(Error::InProgress));
    w.run(20);
    assert_eq!(w.net.connect(s, &peer_at(80)), Ok(()));
    s
}

/// What `recv` takes of `h`, up to `len` bytes.
fn take(net: &mut Net, h: Handle, len: usize) -> Result<usize> {
    net.recv(h, len, false, &mut |_| true).map(|r| r.len)
}

/// Over any interval of `T` ms a connection moves at most `depth + bps *
/// T` bytes through the card in each direction, and close to the rate
/// over a long one.
#[test]
fn a_budget_bounds_every_interval() {
    let bps = 40_000;
    let depth = 4_000;
    let mut w = budgeted(bps, u32::MAX);
    let s = connected(&mut w);
    let chunk = [7u8; 700];
    let (mut out, mut inn) = (Vec::new(), Vec::new());
    for _ in 0..2_000 {
        let mut sent = 0;
        while let Ok(n) = w.net.send(s, &chunk, None) {
            sent += n;
        }
        let mut got = 0;
        while let Ok(n) = take(&mut w.net, s, usize::MAX) {
            if n == 0 {
                break;
            }
            got += n;
        }
        out.push(sent as u64);
        inn.push(got as u64);
        w.run(1);
    }
    for per_ms in [&out, &inn] {
        for a in 0..per_ms.len() {
            let mut sum = 0;
            for (t, n) in per_ms[a..].iter().enumerate() {
                sum += n;
                let most = depth + bps * t as u64 / 1000;
                assert!(sum <= most, "{sum} bytes in {t} ms from {a}");
            }
        }
        let total: u64 = per_ms.iter().sum();
        assert!(total >= bps * 2 * 8 / 10, "{total} bytes in 2 s flow");
    }
}

/// With no tokens, bytes wait in `smoltcp` and `poll` hides the
/// direction; a peer that closed with nothing left is still the end of
/// file.
#[test]
fn an_empty_bucket_waits_and_still_reads_the_end() {
    // 1 byte per second: the depth, one frame, is all there is.
    let mut w = budgeted(1, u32::MAX);
    let s = connected(&mut w);
    assert_eq!(w.net.send(s, &[1; 1000], None), Ok(1000));
    w.run(20);
    assert_eq!(take(&mut w.net, s, usize::MAX), Ok(1000));
    assert_eq!(w.net.send(s, &[2; 800], None), Ok(500), "what is left");
    assert_eq!(w.net.send(s, &[2; 1], None), Err(Error::Again));
    assert_eq!(w.net.poll(s) & OUT, 0, "no tokens out");
    w.run(20);
    assert_eq!(w.net.poll(s) & IN, IN);
    assert_eq!(take(&mut w.net, s, 300), Ok(300));
    assert_eq!(take(&mut w.net, s, usize::MAX), Ok(200));
    assert_eq!(take(&mut w.net, s, usize::MAX), Err(Error::Again));
    w.net.shutdown(s, Shutdown::Write).unwrap();
    w.run(20);
    assert_eq!(w.net.poll(s) & IN, IN, "the end of file shows");
    assert_eq!(take(&mut w.net, s, usize::MAX), Ok(0), "end of file");
}

/// Bytes the cell has no tokens for stay unread until the refill, which
/// wakes the waiters, and the card is polled again by then.
#[test]
fn a_refill_wakes_the_waiters() {
    // 15 000 bytes per second: a depth of one frame, refilled in 100 ms.
    let mut w = budgeted(15_000, u32::MAX);
    let s = connected(&mut w);
    assert_eq!(w.net.send(s, &[1; 1500], None), Ok(1500));
    w.run(20);
    assert_eq!(w.net.send(s, &[1; 1500], None), Ok(300), "20 ms of tokens");
    w.run(20);
    assert_eq!(take(&mut w.net, s, usize::MAX), Ok(1500), "a full bucket");
    w.net.end_call(|| None);
    assert_eq!(take(&mut w.net, s, usize::MAX), Err(Error::Again));
    assert_eq!(w.net.poll(s) & IN, 0, "300 bytes wait for tokens");
    w.net.end_call(|| Some(9));
    woken(&mut w.net);
    let delay = w.net.poll_wire(&mut w.link, w.now).unwrap();
    assert!(delay <= 100 * MS, "polled again within a frame's worth");
    let mut waited = 0;
    while !woken(&mut w.net).contains(&9) {
        w.run(1);
        waited += 1;
        assert!(waited <= 100, "woken within a frame's worth");
    }
    assert_eq!(w.net.poll(s) & IN, IN);
    assert_eq!(take(&mut w.net, s, usize::MAX), Ok(300), "the rest");
}

/// A direction refills at its rate while the other's tokens are all
/// there, however often the card is polled: here every 20 us, a third of
/// the time one byte takes.
#[test]
fn a_direction_refills_beside_a_full_one() {
    let mut w = budgeted(15_000, u32::MAX);
    let s = connected(&mut w);
    assert_eq!(w.net.send(s, &[1; 1500], None), Ok(1500), "all of them");
    assert_eq!(w.net.send(s, &[1; 1], None), Err(Error::Again));
    for _ in 0..5_000 {
        w.now += 20_000;
        w.net.poll_wire(&mut w.link, w.now);
    }
    let sent = w.net.send(s, &[1; 1500], None);
    assert!(
        sent.is_ok_and(|n| (1490..=1500).contains(&n)),
        "{sent:?} after 100 ms"
    );
}

/// Datagrams pass whole or not at all; one larger than what is left
/// passes on a full bucket and is owed.
#[test]
fn datagrams_pass_whole() {
    let mut w = budgeted(1, u32::MAX);
    let u = w.socket_in(NET, Type::Dgram);
    let to = peer_at(53);
    assert_eq!(w.net.send(u, &[1; 1000], Some(&to)), Ok(1000));
    assert_eq!(w.net.send(u, &[1; 1000], Some(&to)), Err(Error::Again));
    assert_eq!(w.net.send(u, &[1; 400], Some(&to)), Ok(400));
    w.run(20);
    // A frame in: the first echo; the second waits.
    assert_eq!(w.net.poll(u) & IN, IN);
    assert_eq!(take(&mut w.net, u, usize::MAX), Ok(1000));
    assert_eq!(w.net.poll(u) & IN, 0);
    assert_eq!(take(&mut w.net, u, usize::MAX), Err(Error::Again));
    // A full bucket of another cell sends one larger than its depth once.
    w.net.set_egress(6, Egress::Full);
    let mine = Budget {
        bps: 1,
        conns: u32::MAX,
    };
    w.net
        .set_budgets(&[(NET, NET, mine), (6, 6, Budget { bps: 1, conns: 0 })]);
    let big = w.socket_in(6, Type::Dgram);
    assert_eq!(w.net.send(big, &[1; 4000], Some(&to)), Ok(4000));
    assert_eq!(w.net.send(big, &[1; 1], Some(&to)), Err(Error::Again));
}

/// With all its connections open a cell's next one fails with
/// `ENOBUFS`, until one closes; datagrams are not connections.
#[test]
fn connections_beyond_the_budget_fail() {
    let mut w = budgeted(u64::MAX, 1);
    let first = connected(&mut w);
    let second = w.socket_in(NET, Type::Stream);
    assert_eq!(w.net.connect(second, &peer_at(80)), Err(Error::NoBufs));
    assert_eq!(Error::NoBufs.errno(), 105);
    let u = w.socket_in(NET, Type::Dgram);
    assert_eq!(w.net.send(u, b"q", Some(&peer_at(53))), Ok(1));
    // A network of the same owner shares the count.
    w.net.set_egress(7, Egress::Full);
    let one = Budget {
        bps: u64::MAX,
        conns: 1,
    };
    w.net.set_budgets(&[(NET, NET, one), (7, NET, one)]);
    let child = w.socket_in(7, Type::Stream);
    assert_eq!(w.net.connect(child, &peer_at(80)), Err(Error::NoBufs));
    w.net.release(first);
    w.run(50);
    assert_eq!(w.net.connect(second, &peer_at(80)), Err(Error::InProgress));
    w.run(20);
    // A limit lowered below what is open resets nothing.
    let none = Budget {
        bps: u64::MAX,
        conns: 0,
    };
    w.net.set_budgets(&[(NET, NET, none), (7, NET, none)]);
    assert_eq!(w.net.send(second, b"still up", None), Ok(8));
}

/// Loopback and the kernel's network are never charged, even at a rate
/// of 0.
#[test]
fn loopback_is_never_charged() {
    let mut w = budgeted(0, 0);
    let s = w.socket_in(NET, Type::Stream);
    w.net.enter(Ports::new(NET));
    let listener = w.net.socket(Family::Inet, Type::Stream).unwrap();
    let here = Addr::Inet {
        ip: LOOPBACK,
        port: 4000,
    };
    w.net.bind(listener, &here).unwrap();
    w.net.listen(listener, 1).unwrap();
    w.net.connect(s, &here).unwrap();
    let peer = w.net.accept(listener).unwrap();
    w.net.leave();
    assert_eq!(w.net.send(s, &[1; 3000], None), Ok(3000));
    assert_eq!(drain(&mut w.net, peer).unwrap().len(), 3000);
    let card = w.socket_in(NET, Type::Dgram);
    assert_eq!(
        w.net.send(card, b"q", Some(&peer_at(53))),
        Err(Error::Again),
        "a rate of 0 sends nothing through the card"
    );
    let kernel = w.net.socket(Family::Inet, Type::Dgram).unwrap();
    assert_eq!(w.net.send(kernel, b"q", Some(&peer_at(53))), Ok(1));
}

/// A network's row follows its cell when it is resumed under a new
/// number, its bucket starting full, and goes with it.
#[test]
fn rows_follow_their_networks() {
    let mut w = budgeted(1, u32::MAX);
    let to = peer_at(53);
    let u = w.socket_in(NET, Type::Dgram);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500));
    assert_eq!(w.net.send(u, &[1; 1], Some(&to)), Err(Error::Again));
    w.net.release(u);
    w.net.rename_network(NET, 8);
    w.net.set_egress(8, Egress::Full);
    let u = w.socket_in(8, Type::Dgram);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500), "full again");
    assert_eq!(
        w.net.send(u, &[1; 1], Some(&to)),
        Err(Error::Again),
        "followed"
    );
    w.net.drop_network(8);
    w.net.set_egress(8, Egress::Full);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500), "gone");
}

/// Setting the whole table keeps the tokens of the buckets that stay, so
/// the kernel rewriting it after a tree change refills nothing; networks
/// left out are charged nowhere, and an unchanged table wakes nobody.
#[test]
fn the_whole_table_keeps_tokens() {
    let mut w = budgeted(1, u32::MAX);
    let to = peer_at(53);
    let u = w.socket_in(NET, Type::Dgram);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500));
    let budget = Budget {
        bps: 1,
        conns: u32::MAX,
    };
    w.net.set_egress(9, Egress::Full);
    w.net.set_budgets(&[(NET, NET, budget), (9, NET, budget)]);
    assert_eq!(w.net.send(u, &[1; 1], Some(&to)), Err(Error::Again), "kept");
    let child = w.socket_in(9, Type::Dgram);
    assert_eq!(
        w.net.send(child, &[1; 1], Some(&to)),
        Err(Error::Again),
        "a network added charges the same bucket"
    );
    w.net.end_call(|| None);
    w.net.poll(u);
    w.net.end_call(|| Some(4));
    woken(&mut w.net);
    w.net.set_budgets(&[(NET, NET, budget), (9, NET, budget)]);
    assert!(woken(&mut w.net).is_empty(), "nothing changed");
    w.net.set_budgets(&[(9, 9, budget)]);
    assert_eq!(woken(&mut w.net), [4], "a change wakes the waiters");
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500), "left out");
    assert_eq!(
        w.net.send(child, &[1; 1500], Some(&to)),
        Ok(1500),
        "its own bucket, new and full"
    );
}
