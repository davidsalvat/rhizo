//! Host tests of network budgets on the card (design D2 of
//! `add-budgets-v2`), against the `smoltcp` peer of `wire_tests`.

use super::tests::woken;
use super::wire_tests::{MS, World, drain, peer_at};
use super::*;
use proptest::prelude::*;
use rhizo_cap::{Actor, HOST, Limits, NetBudget, OnParentEnd, Spec, Tree};

/// Network of the cell under test, and of its owner's bucket.
const NET: u32 = 5;

/// A world where network [`NET`] reaches everything, charging a bucket
/// of `bps` bytes per second and `conns` connections.
fn budgeted(bps: u64, conns: u32) -> World {
    let mut w = World::new();
    w.net.set_egress(NET, Egress::Full);
    w.net.set_budget(NET, Some(Budget { bps, conns }));
    w
}

/// A tree whose cell [`NET`] is a root with a child 7, which shares its
/// budget.
fn family(budget: Budget) -> Tree {
    let mut t = Tree::new();
    let limits = |memory, cells| Limits {
        memory,
        cpu_ns: 1 << 40,
        sockets: 0,
        cells,
    };
    let spec = |limits| Spec {
        limits,
        ..Spec::default()
    };
    t.add_root(NET, spec(limits(1 << 30, 64)), 0).unwrap();
    t.add_child(7, NET, spec(limits(1 << 20, 4)), Actor::Host, &unused)
        .unwrap();
    t.set_net(NET, some(budget)).unwrap();
    t
}

fn unused(_: u32) -> Limits {
    Limits::ZERO
}

fn some(b: Budget) -> Option<NetBudget> {
    Some(NetBudget {
        bps: b.bps,
        conns: b.conns,
    })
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
    w.net.set_budget(6, Some(Budget { bps: 1, conns: 0 }));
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
    let mut tree = family(one);
    w.net.follow_budgets(&mut tree);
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
    tree.set_net(NET, some(none)).unwrap();
    w.net.follow_budgets(&mut tree);
    assert_eq!(w.net.charged(7), Some((NET, none)));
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

/// A cell's budget follows it when it is resumed under a new number, its
/// bucket starting full, and goes with it, not with its network: the cells
/// below one that ended share it until the tree lets it go.
#[test]
fn budgets_follow_their_cells() {
    let slow = Budget {
        bps: 1,
        conns: u32::MAX,
    };
    let mut w = budgeted(1, u32::MAX);
    let mut tree = family(slow);
    w.net.follow_budgets(&mut tree);
    let to = peer_at(53);
    let u = w.socket_in(NET, Type::Dgram);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500));
    assert_eq!(w.net.send(u, &[1; 1], Some(&to)), Err(Error::Again));
    w.net.release(u);
    tree.rekey(NET, 8).unwrap();
    w.net.follow_budgets(&mut tree);
    w.net.rename_network(NET, 8);
    assert_eq!(w.net.charged(7), Some((8, slow)), "its child's owner");
    w.net.set_egress(8, Egress::Full);
    let u = w.socket_in(8, Type::Dgram);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500), "full again");
    let more = w.net.send(u, &[1; 1], Some(&to));
    assert_eq!(more, Err(Error::Again), "followed");
    w.net.drop_network(8);
    assert_eq!(w.net.charged(7), Some((8, slow)), "its cell is there");
    tree.end(8, 0, &mut || unreachable!()).unwrap();
    w.net.follow_budgets(&mut tree);
    w.net.set_egress(8, Egress::Full);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500), "gone");
}

/// Following a change keeps the tokens of the buckets that stay, so a tree
/// change refills nothing; one that changes nothing for the networks there
/// wakes nobody.
#[test]
fn a_change_keeps_tokens() {
    let mut w = budgeted(1, u32::MAX);
    let to = peer_at(53);
    let u = w.socket_in(NET, Type::Dgram);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500));
    let budget = Budget {
        bps: 2,
        conns: u32::MAX,
    };
    let mut tree = family(budget);
    w.net.set_egress(7, Egress::Full);
    w.net.follow_budgets(&mut tree);
    assert_eq!(w.net.send(u, &[1; 1], Some(&to)), Err(Error::Again), "kept");
    let child = w.socket_in(7, Type::Dgram);
    assert_eq!(
        w.net.send(child, &[1; 1], Some(&to)),
        Err(Error::Again),
        "a network below charges the same bucket"
    );
    w.net.end_call(|| None);
    w.net.poll(u);
    w.net.end_call(|| Some(4));
    woken(&mut w.net);
    let little = Limits {
        memory: 1 << 20,
        ..unused(0)
    };
    let spec = Spec {
        limits: little,
        ..Spec::default()
    };
    tree.add_child(9, NET, spec, Actor::Host, &unused).unwrap();
    w.net.follow_budgets(&mut tree);
    assert_eq!(w.net.charged(9), Some((NET, budget)));
    assert!(woken(&mut w.net).is_empty(), "nothing changed for them");
    let half = Budget {
        bps: 1,
        conns: u32::MAX,
    };
    tree.set_net(7, some(half)).unwrap();
    w.net.follow_budgets(&mut tree);
    assert_eq!(woken(&mut w.net), [4], "a change wakes the waiters");
    assert_eq!(w.net.send(u, &[1; 1], Some(&to)), Err(Error::Again), "kept");
    assert_eq!(
        w.net.send(child, &[1; 1500], Some(&to)),
        Ok(1500),
        "its own bucket, new and full"
    );
    tree.set_net(7, None).unwrap();
    w.net.follow_budgets(&mut tree);
    w.net.end_call(|| None);
    w.net.poll(child);
    w.net.end_call(|| Some(6));
    woken(&mut w.net);
    tree.reparent(7, HOST, Actor::Host, &unused, 0, &mut || 90)
        .unwrap();
    w.net.follow_budgets(&mut tree);
    assert_eq!(w.net.charged(7), None, "out of its budget");
    assert_eq!(woken(&mut w.net), [6], "a move wakes the waiters");
    tree.set_net(NET, None).unwrap();
    w.net.follow_budgets(&mut tree);
    assert_eq!(w.net.send(u, &[1; 1500], Some(&to)), Ok(1500), "no budget");
}

/// What each network charges by the walk over the whole tree that the notes
/// of what changed take the place of.
fn walked(t: &Tree) -> Vec<(u32, Option<(u32, Budget)>)> {
    let carved = |o: u32| {
        t.iter()
            .filter(|n| n.id() != o && t.net(n.id()).is_some())
            .filter(|n| {
                t.get(n.parent())
                    .is_some_and(|p| t.owner(p.id()) == Some(o))
            })
            .filter_map(|n| t.net(n.id()))
            .fold((0u64, 0u32), |(bps, conns), b| {
                (bps.saturating_add(b.bps), conns.saturating_add(b.conns))
            })
    };
    let less = |all: u64, by: u64, none: u64| if all == none { all } else { all - by };
    t.iter()
        .map(|n| {
            let owner = t.owner(n.id()).map(|o| {
                let (all, (bps, conns)) = (t.net(o).unwrap(), carved(o));
                let left = Budget {
                    bps: less(all.bps, bps, u64::MAX),
                    conns: less(all.conns.into(), conns.into(), u32::MAX.into()) as u32,
                };
                (o, left)
            });
            (n.id(), owner)
        })
        .collect()
}

/// A change of the tree: what, and the two cells it is about.
fn change() -> impl Strategy<Value = (u8, usize, usize, u64)> {
    (0u8..10, 0usize..64, 0usize..64, 0u64..9)
}

fn make(t: &mut Tree, (what, a, b, n): (u8, usize, usize, u64), next: &mut u32) {
    let ids: Vec<u32> = t.iter().map(|n| n.id()).collect();
    let pick = |i: usize| ids.get(i % ids.len().max(1)).copied().unwrap_or(1);
    *next += 300;
    let (id, mut new) = (*next, *next + 280);
    let mut fresh = || {
        new += 1;
        new
    };
    let free = t.free_budget(pick(a), unused(0)).unwrap_or(Limits::ZERO);
    let limits = Limits {
        memory: free.memory.min(1 << 50) / 2,
        cpu_ns: free.cpu_ns.min(1 << 50) / 2,
        sockets: 0,
        cells: free.cells.min(1 << 14) / 2,
    };
    let spec = Spec {
        limits,
        on_parent_end: match n % 2 {
            0 => OnParentEnd::Promote,
            _ => OnParentEnd::Cascade,
        },
        ..Spec::default()
    };
    // Refused changes are changes too: they touch nothing.
    let _ = match what {
        0 => {
            let limits = Limits {
                memory: 1 << 50,
                cpu_ns: 1 << 50,
                sockets: 0,
                cells: 1 << 14,
            };
            t.add_root(id, Spec { limits, ..spec }, 0).map(|_| ())
        }
        1 | 2 => t.add_child(id, pick(a), spec, Actor::Host, &unused),
        3 => {
            // Now and then as many as are noted one by one (32), or about.
            let many = if n == 0 { 30 + b as u32 % 6 } else { n as u32 };
            let ids: Vec<u32> = (id..id + many).collect();
            t.add_copies(pick(a), &ids, &unused, &mut |_, _, _| {})
        }
        4 | 5 => {
            let to = if n < 3 { HOST } else { pick(b) };
            let by = match n % 3 {
                0 => Actor::Host,
                _ => Actor::Cell(t.get(pick(a)).map_or(HOST, |n| n.parent())),
            };
            t.reparent(pick(a), to, by, &unused, 0, &mut fresh)
        }
        6 => t.end(pick(a), 0, &mut fresh).map(|_| ()),
        7 => t
            .rekey(pick(a), id)
            .map(|_| ())
            .ok_or(rhizo_cap::Error::NotFound),
        _ => {
            let bps = [0, 1, 2, 4, 8, 16, 32, u64::MAX, u64::MAX][n as usize];
            let conns = [u32::MAX, 0, 1, 2, 4, 8, 16, 32, u32::MAX][n as usize];
            t.set_net(pick(a), (b % 8 != 0).then_some(NetBudget { bps, conns }))
        }
    };
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    /// After any changes of the tree, followed one by one or several at
    /// once, every network charges the owner, and the budget, that a walk
    /// over the whole tree gives it, and none charges one that is gone.
    #[test]
    fn budgets_are_those_of_the_whole_tree(
        changes in proptest::collection::vec((change(), any::<bool>()), 1..60),
    ) {
        let (mut t, mut net, mut next) = (Tree::new(), Net::new(), 1);
        for (what, follows) in changes {
            let before: Vec<u32> = t.iter().map(|n| n.id()).collect();
            make(&mut t, what, &mut next);
            if !follows {
                continue;
            }
            net.follow_budgets(&mut t);
            t.check().unwrap();
            for (id, owner) in walked(&t) {
                prop_assert_eq!(net.charged(id), owner, "network {}", id);
            }
            for id in before.into_iter().filter(|&id| t.get(id).is_none()) {
                prop_assert_eq!(net.charged(id), None, "network {} is gone", id);
            }
        }
    }
}
