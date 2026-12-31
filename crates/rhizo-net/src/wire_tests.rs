//! Host tests of the network card path: a [`Net`] on a [`QueueLink`]
//! talks to a `smoltcp` peer (10.0.0.1) over an in-memory wire.

use super::hostile::{dhcp, eth, fix_checksums, ipv4, tcp_of, tcp_segment, without_memory};
use super::tests::woken;
use super::wire::{CLOSING_SHORT, ORPHANS_MAX, Phy};
use super::*;
use rhizo_hal::testing::QueueLink;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr};

pub(crate) const ME: [u8; 4] = [10, 0, 0, 2];
pub(crate) const PEER: [u8; 4] = [10, 0, 0, 1];
pub(crate) const MS: u64 = 1_000_000;

/// The other end of the wire: echoes TCP on port 80 and UDP on port 53.
pub(crate) struct Peer {
    iface: Interface,
    sockets: SocketSet<'static>,
    pub(crate) link: QueueLink,
    tcp: SocketHandle,
    udp: SocketHandle,
    /// Whether it closes its side once the client closed its own.
    pub(crate) closes: bool,
    /// How long it thinks before echoing (nanoseconds), and what it holds
    /// meanwhile with the time it arrived.
    delay: u64,
    held: Option<(u64, Vec<u8>)>,
    /// Whether it closes the connection after each echo (a server ending
    /// a kept-alive connection between requests).
    hangs_up: bool,
}

/// A socket listening on port 80, for the peer's next client.
fn listener() -> tcp::Socket<'static> {
    let mut tcp = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 4096]),
        tcp::SocketBuffer::new(vec![0; 4096]),
    );
    tcp.listen(80).unwrap();
    tcp
}

impl Peer {
    fn new() -> Self {
        Self::at([2, 0, 0, 0, 0, 1], PEER)
    }

    /// A peer with MAC address `mac` and address `ip`/24.
    pub(crate) fn at(mac: [u8; 6], ip: [u8; 4]) -> Self {
        let mut link = QueueLink {
            mac,
            ..QueueLink::default()
        };
        let config = Config::new(HardwareAddress::Ethernet(EthernetAddress(link.mac)));
        let mut phy = Phy::new(&mut link);
        let mut iface = Interface::new(config, &mut phy, Instant::from_micros(0));
        iface.update_ip_addrs(|a| {
            let [a0, a1, a2, a3] = ip;
            a.push(IpCidr::new(IpAddress::v4(a0, a1, a2, a3), 24))
                .unwrap();
        });
        drop(phy);
        let mut sockets = SocketSet::new(Vec::new());
        let mut udp = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
        );
        udp.bind(53).unwrap();
        Self {
            tcp: sockets.add(listener()),
            udp: sockets.add(udp),
            iface,
            sockets,
            link,
            closes: true,
            delay: 0,
            held: None,
            hangs_up: false,
        }
    }

    pub(crate) fn step(&mut self, now: u64) {
        let mut phy = Phy::new(&mut self.link);
        self.iface.poll(
            Instant::from_micros((now / 1000) as i64),
            &mut phy,
            &mut self.sockets,
        );
        let t = self.sockets.get_mut::<tcp::Socket>(self.tcp);
        if t.can_recv() {
            let mut buf = [0u8; 512];
            let n = t.recv_slice(&mut buf).unwrap();
            let (_, held) = self.held.get_or_insert((now, Vec::new()));
            held.extend_from_slice(&buf[..n]);
        }
        if let Some((since, _)) = self.held
            && now >= since + self.delay
            && let Some((_, data)) = self.held.take()
        {
            t.send_slice(&data).unwrap();
            if self.hangs_up {
                // It finishes closing on its own while a new socket
                // listens for the next client, as a server's would.
                t.close();
                self.tcp = self.sockets.add(listener());
                return;
            }
        }
        if self.closes && t.state() == tcp::State::CloseWait {
            t.close(); // the client is done: so is the echo
        }
        if matches!(t.state(), tcp::State::Closed | tcp::State::TimeWait) {
            // Ready for the next client at once.
            self.held = None;
            self.sockets.remove(self.tcp);
            self.tcp = self.sockets.add(listener());
        }
        let u = self.sockets.get_mut::<udp::Socket>(self.udp);
        if let Ok((data, meta)) = u.recv() {
            let (data, from) = (data.to_vec(), meta.endpoint);
            u.send_slice(&data, from).unwrap();
        }
    }

    /// The port its current TCP client comes from, as the wire shows it.
    fn client_port(&self) -> Option<u16> {
        let t = self.sockets.get::<tcp::Socket>(self.tcp);
        t.remote_endpoint().map(|e| e.port)
    }

    /// Sends `data` to `to`:`port` from its own UDP port `from` (a
    /// stranger, when `from` is not 53).
    fn send_from(&mut self, from: u16, to: [u8; 4], port: u16, data: &[u8]) {
        let mut u = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
        );
        u.bind(from).unwrap();
        let [a, b, c, d] = to;
        u.send_slice(data, (IpAddress::v4(a, b, c, d), port))
            .unwrap();
        self.sockets.add(u);
    }
}

/// The card's network in these tests, which is private: opened as the host
/// opens a range of it, for the cells that are to reach the peer.
pub(crate) fn lan() -> Rule {
    Rule::new(Proto::Any, [10, 0, 0, 0], 24, 0, u16::MAX).unwrap()
}

/// A kernel's sockets on a card with address 10.0.0.2/24, and the peer.
pub(crate) struct World {
    pub(crate) net: Net,
    pub(crate) link: QueueLink,
    pub(crate) peer: Peer,
    pub(crate) now: u64,
}

impl World {
    pub(crate) fn new() -> Self {
        Self::with_gateway(None)
    }

    /// The same, with `gateway` as the card's gateway (the host).
    fn with_gateway(gateway: Option<[u8; 4]>) -> Self {
        let mut link = QueueLink {
            mac: [2, 0, 0, 0, 0, 2],
            ..QueueLink::default()
        };
        let mut net = Net::new();
        let config = WireConfig::Static {
            addr: ME,
            prefix: 24,
            gateway,
        };
        net.attach(&mut link, config, 0, 7);
        net.set_floor(&[], &[lan()]).unwrap();
        Self {
            net,
            link,
            peer: Peer::new(),
            now: 0,
        }
    }

    /// A socket of `ty` made by a call of the cell with network `key`.
    pub(crate) fn socket_in(&mut self, key: u32, ty: Type) -> Handle {
        self.net.enter(Ports::new(key));
        let s = self.net.socket(Family::Inet, ty).unwrap();
        self.net.leave();
        s
    }

    /// Lets frames cross the wire for `ms` milliseconds.
    pub(crate) fn run(&mut self, ms: u64) {
        for _ in 0..ms {
            self.now += MS;
            self.net.poll_wire(&mut self.link, self.now);
            assert_eq!(self.link.untold, 0, "a poll ends by telling the card");
            self.peer.link.inbox.extend(self.link.sent.drain(..));
            self.peer.step(self.now);
            self.link.inbox.extend(self.peer.link.sent.drain(..));
            self.net.poll_wire(&mut self.link, self.now);
        }
    }

    fn connect(&mut self, port: u16) -> Handle {
        let s = self.net.socket(Family::Inet, Type::Stream).unwrap();
        let to = Addr::Inet { ip: PEER, port };
        assert_eq!(self.net.connect(s, &to), Err(Error::InProgress));
        assert_eq!(
            self.net.connect(s, &to),
            Err(Error::Again),
            "still connecting"
        );
        assert_eq!(self.net.poll(s), 0);
        self.run(20);
        s
    }
}

pub(crate) fn drain(net: &mut Net, h: Handle) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    net.recv(h, usize::MAX, false, &mut |b| {
        out.extend_from_slice(b);
        true
    })?;
    Ok(out)
}

#[test]
fn tcp_to_a_host_outside() {
    let mut w = World::new();
    let before = w.net.changes();
    let s = w.connect(80);
    assert!(w.net.changes() > before, "the handshake wakes waiters");
    let to = Addr::Inet { ip: PEER, port: 80 };
    assert_eq!(
        w.net.connect(s, &to),
        Ok(()),
        "a connect made again reports it"
    );
    assert_eq!(w.net.connect(s, &to), Err(Error::IsConn));
    assert_eq!(w.net.poll(s) & OUT, OUT);
    assert_eq!(w.net.peer_addr(s), Ok(to));
    assert!(matches!(
        w.net.local_addr(s),
        Ok(Some(Addr::Inet { ip: ME, port })) if EPHEMERAL.contains(&port)
    ));
    assert_eq!(drain(&mut w.net, s), Err(Error::Again));
    assert_eq!(w.net.send(s, b"hello, outside", None), Ok(14));
    w.run(20);
    assert_eq!(w.net.poll(s) & IN, IN);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"hello, outside");
    w.net.shutdown(s, Shutdown::Write).unwrap();
    assert_eq!(w.net.send(s, b"x", None), Err(Error::Pipe));
    w.net.release(s);
    w.run(50);
    assert!(!w.net.wire_busy(), "closed connections leave smoltcp");
}

/// Frames the card sends for two 1-byte writes on a connection, the
/// second before the peer could acknowledge the first, with `TCP_NODELAY`
/// set after connecting or not.
fn frames_for_two_writes(no_delay: bool) -> usize {
    let mut w = World::new();
    let s = w.connect(80);
    let opts = Options {
        no_delay,
        ..w.net.options(s).unwrap()
    };
    w.net.set_options(s, opts).unwrap();
    w.link.sent.clear();
    for byte in [b"a", b"b"] {
        assert_eq!(w.net.send(s, byte, None), Ok(1));
        w.now += MS;
        w.net.poll_wire(&mut w.link, w.now);
    }
    w.link.sent.len()
}

#[test]
fn no_delay_set_on_a_connection_applies_at_once() {
    assert_eq!(
        frames_for_two_writes(false),
        1,
        "Nagle holds the second byte"
    );
    assert_eq!(
        frames_for_two_writes(true),
        2,
        "TCP_NODELAY sends it at once"
    );
}

#[test]
fn a_peer_that_never_closes_is_given_up() {
    let mut w = World::new();
    let s = w.connect(80);
    w.peer.closes = false;
    w.net.release(s);
    w.run(20);
    assert!(w.net.wire_busy(), "waiting for the peer's FIN");
    w.run(61_000);
    assert!(!w.net.wire_busy(), "aborted after the linger time");
}

/// Spec `networking`, "Peers of connections that gave way": it is told, and
/// so ends its side.
#[test]
fn a_peer_given_up_is_told() {
    let mut w = World::new();
    let s = w.connect(80);
    w.peer.closes = false;
    w.net.release(s);
    w.run(61_000);
    let peer = w.peer.sockets.get::<tcp::Socket>(w.peer.tcp);
    assert_eq!(peer.state(), tcp::State::Listen, "for the next one");
}

/// Spec `networking`, "Peers of connections that gave way": a peer that was
/// not told never sees another connection from the same port.
#[test]
fn ports_of_connections_that_gave_way_are_not_drawn_again() {
    let mut w = World::new();
    let mut ports = Vec::new();
    for _ in 0..600 {
        let at = w.peer.tcp;
        let s = open_in(&mut w, 1, 1);
        let kept = w.peer.sockets.get::<tcp::Socket>(at);
        ports.push(kept.remote_endpoint().unwrap().port);
        w.net.release(s);
        limit_closing(&mut w, 1, 0);
    }
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 600);
}

/// The card ports of `n` connections to one server, each closed on both
/// sides before the next opens, by the server first if it `hangs_up`.
fn ports_in_turn(n: usize, hangs_up: bool) -> Vec<u16> {
    let mut w = World::new();
    w.peer.hangs_up = hangs_up;
    let one = |_| {
        let at = w.peer.tcp;
        let s = w.connect(80);
        let port = w.peer.sockets.get::<tcp::Socket>(at).remote_endpoint();
        assert_eq!(w.net.send(s, b"question", None), Ok(8));
        w.run(20);
        w.net.release(s);
        w.run(20);
        assert!(!w.net.wire_busy(), "closed on both sides");
        port.unwrap().port
    };
    (0..n).map(one).collect()
}

/// What stands for a server that still holds the ports of a boot before:
/// the first `holds` card ports it sees a SYN from get `answer`, made from
/// the port and the SYN's sequence number, in place of a connection.
struct Holder {
    holds: usize,
    answer: fn(u16, u32) -> Vec<u8>,
    /// The ports SYNs came from, each once, in order.
    seen: Vec<u16>,
}

impl Holder {
    fn new(holds: usize, answer: fn(u16, u32) -> Vec<u8>) -> Self {
        let seen = Vec::new();
        Self {
            holds,
            answer,
            seen,
        }
    }

    /// As [`World::run`], with the server's old connections in between.
    fn run(&mut self, w: &mut World, ms: u64) {
        for _ in 0..ms {
            w.now += MS;
            w.net.poll_wire(&mut w.link, w.now);
            for f in core::mem::take(&mut w.link.sent) {
                let (port, to, seq, flags) = tcp_of(&f).unwrap_or_default();
                if (to, flags & 0x12) == (80, 0x02) && !self.seen.contains(&port) {
                    self.seen.push(port);
                }
                let held = self.seen.iter().take(self.holds).any(|&p| p == port);
                if to != 80 || !held {
                    w.peer.link.inbox.push_back(f);
                } else if flags & 0x02 != 0 {
                    let mut f = eth(w.link.mac, 0x0800, &(self.answer)(port, seq));
                    fix_checksums(&mut f);
                    w.link.inbox.push_back(f);
                }
            }
            w.peer.step(w.now);
            w.link.inbox.extend(w.peer.link.sent.drain(..));
        }
    }
}

/// The acknowledgement of a connection the server has still, and we do not.
fn old_ack(port: u16, seq: u32) -> Vec<u8> {
    let ack = tcp_segment((80, port), 77, seq.wrapping_sub(9999), 0x10, &[], &[]);
    ipv4(PEER, ME, 6, 0, &[], &ack)
}

/// Starts connecting to the peer's port 80, its address known before.
fn starts(w: &mut World) -> (Handle, Addr) {
    let first = w.connect(80);
    w.net.release(first);
    w.run(20);
    let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
    let to = Addr::Inet { ip: PEER, port: 80 };
    assert_eq!(w.net.connect(s, &to), Err(Error::InProgress));
    (s, to)
}

/// Spec `networking`, "A port the peer still holds": another is taken at
/// once, and the cell sees one connection from one port of its own.
#[test]
fn a_port_the_peer_holds_is_changed_for_another() {
    for holds in [1, 2] {
        let mut w = World::new();
        let (s, to) = starts(&mut w);
        let (name, count) = (w.net.local_addr(s), w.net.sockets.iter().flatten().count());
        let mut server = Holder::new(holds, old_ack);
        server.run(&mut w, 2 + 2 * holds as u64);
        assert_eq!(w.net.connect(s, &to), Ok(()), "{holds} held");
        assert_eq!(server.seen.len(), holds + 1);
        assert_eq!(w.net.card_of(s), server.seen[holds]);
        assert_eq!(w.net.local_addr(s), name);
        assert_eq!(w.net.sockets.iter().flatten().count(), count);
        assert_eq!(w.net.wire_connected(), 1);
        assert_eq!(w.net.send(s, b"hello", None), Ok(5));
        server.run(&mut w, 5);
        assert_eq!(drain(&mut w.net, s), Ok(b"hello".to_vec()));
    }
}

/// The ports left are kept from new connections as those of ended ones are.
#[test]
fn a_port_the_peer_held_is_not_taken_soon() {
    let mut w = World::new();
    let (s, _) = starts(&mut w);
    let mut server = Holder::new(1, old_ack);
    server.run(&mut w, 5);
    w.net.release(s);
    w.run(20);
    for i in 0..1000 {
        let s = w.connect(80);
        assert_ne!(w.net.card_of(s), server.seen[0], "{i}");
        w.net.release(s);
        w.run(20);
    }
}

/// Three ports at most, and the deadline of the first.
#[test]
fn a_peer_that_holds_every_port_ends_in_one_timeout() {
    let mut w = World::new();
    let (s, to) = starts(&mut w);
    let mut server = Holder::new(usize::MAX, old_ack);
    server.run(&mut w, 19_990);
    assert_eq!(server.seen.len(), 3);
    assert_eq!(w.net.connect(s, &to), Err(Error::Again));
    server.run(&mut w, 20);
    assert_eq!(server.seen.len(), 3);
    assert_eq!(w.net.take_error(s), Ok(Some(Error::TimedOut)));
}

/// Only our own reset of a wrong acknowledgement takes another port: a
/// reset or an ICMP error from outside ends the connection, or does not, as
/// it did.
#[test]
fn nothing_from_outside_asks_for_another_port() {
    fn reset(port: u16, seq: u32) -> Vec<u8> {
        let rst = tcp_segment((80, port), 0, seq.wrapping_add(1), 0x14, &[], &[]);
        ipv4(PEER, ME, 6, 0, &[], &rst)
    }
    fn wrong_reset(port: u16, seq: u32) -> Vec<u8> {
        let rst = tcp_segment((80, port), 0, seq.wrapping_add(9), 0x14, &[], &[]);
        ipv4(PEER, ME, 6, 0, &[], &rst)
    }
    fn unreachable(port: u16, seq: u32) -> Vec<u8> {
        let syn = tcp_segment((port, 80), seq, 0, 0x02, &[], &[]);
        let sent = ipv4(ME, PEER, 6, 0, &[], &syn);
        let icmp = [&[3, 3, 0, 0, 0, 0, 0, 0][..], &sent[..28]].concat();
        ipv4(PEER, ME, 1, 0, &[], &icmp)
    }
    let refused = Some(Error::ConnRefused);
    for (answer, error) in [
        (reset as fn(u16, u32) -> Vec<u8>, refused),
        (wrong_reset, None),
        (unreachable, None),
    ] {
        let mut w = World::new();
        let (s, _) = starts(&mut w);
        let mut server = Holder::new(usize::MAX, answer);
        server.run(&mut w, 3000);
        assert_eq!(server.seen.len(), 1);
        assert_eq!(w.net.take_error(s), Ok(error));
    }
}

/// Spec `networking`, "Connections one after the other": the peer of one
/// that closed keeps it a while, and may not answer another from its port.
#[test]
fn connections_in_turn_have_ports_of_their_own() {
    for hangs_up in [false, true] {
        let mut ports = ports_in_turn(600, hangs_up);
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(ports.len(), 600, "the server closes first: {hangs_up}");
    }
}

/// Spec `networking`, "More connections than ports are kept".
#[test]
fn more_connections_than_ports_are_kept_all_open() {
    let ports = ports_in_turn(3000, false);
    for (i, port) in ports.iter().enumerate() {
        assert!(!ports[i.saturating_sub(1024)..i].contains(port), "{i}");
    }
}

/// Spec `networking`, "Closing connections let the kernel rest": polled as
/// often as an open one while data is on its way or another is in use, and
/// seldom once all that is left is the peer's close, which still ends it.
#[test]
fn a_connection_that_waits_for_its_peer_to_close_is_polled_seldom() {
    let mut w = World::new();
    assert_eq!(w.net.wire_rest(), None);
    let s = w.connect(80);
    let busy = w.net.wire_rest().unwrap();
    w.peer.closes = false;
    assert_eq!(w.net.send(s, b"last words", None), Ok(10));
    w.net.release(s);
    assert_eq!(w.net.wire_rest(), Some(busy), "not acknowledged yet");
    w.run(20);
    let quiet = w.net.wire_rest().unwrap();
    assert!(
        busy <= 100_000 && quiet >= 10_000_000,
        "{busy} and {quiet} ns"
    );
    let other = w.connect(80);
    assert_eq!(w.net.wire_rest(), Some(busy), "another is open");
    w.net.abort(other);
    w.run(61_000);
    assert_eq!(w.net.wire_rest(), None);
}

#[test]
fn a_connection_cut_short_waits_for_no_peer() {
    let mut w = World::new();
    let s = w.connect(80);
    w.peer.closes = false;
    w.net.abort(s);
    w.run(20);
    assert!(!w.net.wire_busy(), "nothing left in smoltcp");
}

/// A connection of the cell with network `net`, in domain `domain`, open
/// to a peer that never closes its side.
fn open_in(w: &mut World, net: u32, domain: u32) -> Handle {
    w.net.set_egress(net, Egress::Full);
    let s = w.socket_in(net, Type::Stream);
    let to = Addr::Inet { ip: PEER, port: 80 };
    w.net.enter(Ports {
        domain,
        ..Ports::new(net)
    });
    assert_eq!(w.net.connect(s, &to), Err(Error::InProgress));
    w.net.leave();
    w.run(5);
    assert_eq!(w.net.connect(s, &to), Ok(()));
    // The peer keeps this one, and listens for the next.
    w.peer.tcp = w.peer.sockets.add(listener());
    s
}

/// Whether the kernel still has each connection the peer kept, in order:
/// the peer sends on all of them, and is reset on those that are gone.
fn kept(w: &mut World) -> Vec<bool> {
    fn tcp<'a, 's>(s: &'a mut smoltcp::socket::Socket<'s>) -> Option<&'a mut tcp::Socket<'s>> {
        match s {
            smoltcp::socket::Socket::Tcp(t) if t.state() != tcp::State::Listen => Some(t),
            _ => None,
        }
    }
    for t in w.peer.sockets.iter_mut().filter_map(|(_, s)| tcp(s)) {
        t.send_slice(b"?").unwrap();
    }
    w.run(20);
    let sockets = w.peer.sockets.iter_mut().filter_map(|(_, s)| tcp(s));
    sockets.map(|t| t.state() != tcp::State::Closed).collect()
}

/// Drops all but `left` of network `net`'s connections still closing.
fn limit_closing(w: &mut World, net: u32, left: usize) {
    w.net.enter(Ports::new(net));
    w.net.limit_closing(left);
    w.net.leave();
}

/// What a cell writes just before it ends reaches the peer.
#[test]
fn last_bytes_outlive_their_cell() {
    let mut w = World::new();
    let s = w.connect(80);
    w.net.set_egress(0, Egress::Full);
    // The peer keeps what arrives, its side open.
    (w.peer.delay, w.peer.closes) = (u64::MAX / 2, false);
    assert_eq!(w.net.send(s, b"last words", None), Ok(10));
    w.net.release(s);
    w.net.drop_network(0);
    w.run(20);
    let held = w.peer.held.as_ref().map(|h| h.1.clone());
    assert_eq!(held.as_deref(), Some(&b"last words"[..]));
}

/// Connections still closing when their cell ended are bounded, and it is
/// the domain with the most of them that loses its oldest: another's stay.
#[test]
fn connections_of_ended_cells_are_bounded_by_domain() {
    let mut w = World::new();
    let few = open_in(&mut w, 1, 1);
    w.net.release(few);
    w.net.drop_network(1);
    // Cells of domain 2, one after another.
    for net in 2..ORPHANS_MAX as u32 + 4 {
        let s = open_in(&mut w, net, 2);
        w.net.release(s);
        w.net.drop_network(net);
        w.run(2);
    }
    let kept = kept(&mut w);
    assert!(kept[0], "the other domain's");
    let mut want = vec![false; 3];
    want.resize(ORPHANS_MAX + 2, true);
    assert_eq!(kept[1..], want, "the oldest three of domain 2");
}

/// With as many domains as there may be such connections, one more costs
/// one of them its own, and no more.
#[test]
fn connections_of_ended_cells_of_many_domains_stay_bounded() {
    let mut w = World::new();
    for net in 1..ORPHANS_MAX as u32 + 2 {
        let s = open_in(&mut w, net, net);
        w.net.release(s);
        w.net.drop_network(net);
        w.run(2);
    }
    let kept = kept(&mut w);
    let lost = kept.iter().filter(|k| !**k).count();
    assert_eq!((kept.len(), lost), (ORPHANS_MAX + 1, 1));
}

/// A cell's connections still closing leave at once when its sockets need
/// their place, its own only and the oldest first.
#[test]
fn closing_connections_give_way_at_once() {
    let mut w = World::new();
    let other = open_in(&mut w, 2, 2);
    let mine: Vec<_> = (0..4).map(|_| open_in(&mut w, 1, 1)).collect();
    w.net.release(other);
    for s in mine {
        w.net.release(s);
        limit_closing(&mut w, 1, 2); // the card is not polled between them
    }
    assert_eq!(kept(&mut w), [true, false, false, true, true]);
}

/// When the kernel is short, few stay in all, and it is the domain with the
/// most that loses its own, open or ended cells alike.
#[test]
fn closing_connections_of_a_domain_with_few_stay_when_the_kernel_is_short() {
    let mut w = World::new();
    let few = open_in(&mut w, 1, 1);
    w.net.release(few);
    let many: Vec<_> = (0..CLOSING_SHORT + 4)
        .map(|i| open_in(&mut w, 2 + i as u32 % 2, 2))
        .collect();
    many.into_iter().for_each(|s| w.net.release(s));
    w.net.drop_network(3);
    w.run(2);
    w.net.trim_closing();
    let mut want = vec![false; 5];
    want.resize(CLOSING_SHORT + 4, true);
    want.insert(0, true);
    assert_eq!(kept(&mut w), want);
}

/// The one that leaves is one whose peer has all it was sent, if there is
/// any, however old one still sending is.
#[test]
fn closing_connections_still_sending_stay_longest() {
    let mut w = World::new();
    let data = [7u8; 5000]; // more than the peer takes before it reads
    let sending = open_in(&mut w, 1, 1);
    let sent = open_in(&mut w, 1, 1);
    assert_eq!(w.net.send(sending, &data, None), Ok(data.len()));
    w.net.release(sending);
    w.net.release(sent);
    w.run(50);
    limit_closing(&mut w, 1, 1);
    let mut got = Vec::new();
    for _ in 0..200 {
        let first = w.peer.sockets.iter_mut().find_map(|(_, s)| match s {
            smoltcp::socket::Socket::Tcp(t) => Some(t),
            _ => None,
        });
        let _ = first.unwrap().recv(|b| {
            got.extend_from_slice(b);
            (b.len(), ())
        });
        w.run(10);
    }
    assert_eq!(got.len(), data.len());
    assert_eq!(kept(&mut w), [true, false]);
}

#[test]
fn a_port_nobody_listens_on_refuses() {
    let mut w = World::new();
    let s = w.connect(81);
    assert_eq!(w.net.poll(s) & ERR, ERR);
    let to = Addr::Inet { ip: PEER, port: 81 };
    assert_eq!(w.net.connect(s, &to), Err(Error::ConnRefused));
    let t = w.connect(81);
    assert_eq!(
        w.net.take_error(t),
        Ok(Some(Error::ConnRefused)),
        "SO_ERROR"
    );
}

/// Once a refusal was reported, by `connect` or `SO_ERROR`, the socket
/// connects again, outside or in the cell.
#[test]
fn a_refused_socket_connects_again() {
    let mut w = World::new();
    let out = |port| Addr::Inet { ip: PEER, port };
    let l = w.net.socket(Family::Inet, Type::Stream).unwrap();
    let inside = Addr::Inet {
        ip: LOOPBACK,
        port: 7,
    };
    w.net.bind(l, &inside).unwrap();
    w.net.listen(l, 1).unwrap();
    for (told_by_connect, to) in [(true, out(80)), (false, out(80)), (true, inside.clone())] {
        let s = w.connect(81);
        if told_by_connect {
            assert_eq!(w.net.connect(s, &to), Err(Error::ConnRefused));
        } else {
            assert_eq!(w.net.take_error(s), Ok(Some(Error::ConnRefused)));
        }
        let first = w.net.connect(s, &to);
        if to != inside {
            assert_eq!(first, Err(Error::InProgress));
            w.run(20);
            assert_eq!(w.net.connect(s, &to), Ok(()));
            assert_eq!(w.net.send(s, b"hello", None), Ok(5));
            w.run(20);
            assert_eq!(drain(&mut w.net, s), Ok(b"hello".to_vec()));
        } else {
            assert_eq!(first, Ok(()));
            let c = w.net.accept(l).unwrap();
            assert!(matches!(
                w.net.peer_addr(c),
                Ok(Addr::Inet { ip: LOOPBACK, .. })
            ));
        }
        w.net.release(s);
        w.run(20);
    }
    // The address the program bound stays; one the connection gave goes.
    for ip in [ME, ANY] {
        let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
        let bound = Addr::Inet { ip, port: 4000 };
        w.net.bind(s, &bound).unwrap();
        assert_eq!(w.net.connect(s, &out(81)), Err(Error::InProgress));
        w.run(20);
        assert_eq!(w.net.connect(s, &out(81)), Err(Error::ConnRefused));
        assert_eq!(w.net.local_addr(s), Ok(Some(bound)));
        w.net.release(s);
    }
}

/// Spec `networking`, "Nobody answers": a connection whose peer never
/// answers, or is no machine at all, reports a timeout and not a refusal,
/// after the 20 s and no earlier, also once resumed or in a copy, and the
/// socket connects again.
#[test]
fn a_connection_nobody_answers_times_out() {
    for ip in [PEER, [10, 0, 0, 77]] {
        for way in ["unnoticed", "noticed", "resume", "fork", "suspended"] {
            let case = format!("{ip:?}, {way}");
            let mut w = World::new();
            w.connect(80); // the peer's address is known
            w.run(30_000); // and the card quiet for longer than the timeout
            let deaf = |w: &mut World, ms: u64| {
                for _ in 0..ms {
                    w.now += MS;
                    w.net.poll_wire(&mut w.link, w.now);
                    w.link.sent.clear();
                }
            };
            let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
            let to = Addr::Inet { ip, port: 80 };
            assert_eq!(w.net.connect(s, &to), Err(Error::InProgress));
            deaf(&mut w, 10_000);
            // Suspended, it goes on opening, and its time with it; a copy
            // and another boot get no part of it, as of any connection.
            let parked = (way == "suspended").then(|| w.net.export(s, 0).unwrap());
            if let Some(record) = &parked {
                let (copy, mut later) = (w.net.fork(s, 0).unwrap(), Net::new());
                let (loaded, _) = later.import(record, 0).unwrap();
                assert_eq!(w.net.take_error(copy), Ok(Some(Error::ConnReset)));
                assert_eq!(later.take_error(loaded), Ok(Some(Error::ConnReset)));
                w.net.release(copy);
            }
            deaf(&mut w, 9_000);
            let sleep = w.net.poll_wire(&mut w.link, w.now).expect("a deadline");
            assert!(sleep <= 1_001 * MS, "{case}: looked at again in time");
            assert_eq!(w.net.take_error(s), Ok(None), "{case}: still trying");
            w.net.poll(s);
            w.net.end_call(|| Some(1));
            deaf(&mut w, 2_000);
            assert!(woken(&mut w.net).contains(&1), "{case}: its waiter");
            let s = match way {
                "noticed" => {
                    assert_eq!(w.net.shutdown(s, Shutdown::Read), Err(Error::NotConn));
                    s
                }
                "resume" => {
                    let mut bytes = Vec::new();
                    encode_records(&[w.net.export(s, 0).unwrap()], &mut bytes);
                    let record = decode_records(&bytes).unwrap().remove(0);
                    w.net.release(s);
                    w.net.adopt(&record, 0, 0).unwrap().0
                }
                "fork" => w.net.fork(s, 0).unwrap(),
                "suspended" => {
                    w.net.release(s);
                    w.net.adopt(&parked.unwrap(), 0, 0).unwrap().0
                }
                _ => s,
            };
            let told = w.net.take_error(s);
            assert_eq!(told, Ok(Some(Error::TimedOut)), "{case}");
            assert_eq!(w.net.take_error(s), Ok(None), "{case}: told once");
            let started = Err(Error::InProgress);
            assert_eq!(w.net.connect(s, &peer_at(81)), started, "{case}");
            w.run(20);
            let told = w.net.connect(s, &peer_at(81));
            assert_eq!(told, Err(Error::ConnRefused), "{case}: nobody listens");
        }
    }
}

#[test]
fn without_an_address_the_outside_is_unreachable() {
    let mut net = Net::new();
    let s = net.socket(Family::Inet, Type::Stream).unwrap();
    let to = Addr::Inet { ip: PEER, port: 80 };
    assert_eq!(net.connect(s, &to), Err(Error::NetUnreach));
    let mut link = QueueLink::default();
    net.attach(&mut link, WireConfig::Dhcp, 0, 1);
    assert_eq!(net.connect(s, &to), Err(Error::NetUnreach), "no lease yet");
    net.poll_wire(&mut link, MS);
    let discover = link.sent.pop_front().expect("a DHCP discover");
    assert_eq!(&discover[12..14], &[0x08, 0x00], "IPv4");
    assert_eq!(
        &discover[36..38],
        &67u16.to_be_bytes(),
        "to the DHCP server port"
    );
}

/// The frames of the peer named are told from the others, both ways, and
/// none is counted before one is named.
#[test]
fn frames_of_one_peer_are_counted_apart() {
    let mut w = World::new();
    let s = w.connect(80);
    let u = w.net.socket(Family::Inet, Type::Dgram).unwrap();
    let dns = Addr::Inet { ip: PEER, port: 53 };
    let seen = |w: &mut World, tcp: bool, udp: bool| {
        if tcp {
            assert_eq!(w.net.send(s, b"turn", None), Ok(4));
        }
        if udp {
            assert_eq!(w.net.send(u, b"query", Some(&dns)), Ok(5));
        }
        w.now += MS;
        w.net.poll_wire(&mut w.link, w.now);
        let out = w.net.frames();
        w.peer.link.inbox.extend(w.link.sent.drain(..));
        w.peer.step(w.now);
        w.now += MS;
        w.peer.step(w.now); // its echo
        w.link.inbox.extend(w.peer.link.sent.drain(..));
        w.net.poll_wire(&mut w.link, w.now);
        let back = w.net.frames();
        w.run(20);
        (out, back[1] - back[0], back[0] > 0)
    };
    assert_eq!(seen(&mut w, true, true), ([0, 0], 0, false));
    w.net.count_frames((PEER, 80));
    assert_eq!(seen(&mut w, true, false), ([1, 1], 0, true));
    assert_eq!(seen(&mut w, false, true), ([0, 1], 1, false));
    assert_eq!(seen(&mut w, true, true), ([1, 2], 1, true));
    // Another port of it is another peer.
    w.net.count_frames((PEER, 81));
    assert_eq!(seen(&mut w, true, false).0, [0, 1]);
}

#[test]
fn udp_to_a_host_outside() {
    let mut w = World::new();
    let u = w.net.socket(Family::Inet, Type::Dgram).unwrap();
    let to = Addr::Inet { ip: PEER, port: 53 };
    assert_eq!(w.net.send(u, b"query", Some(&to)), Ok(5));
    assert_eq!(w.net.poll(u) & IN, 0);
    w.run(20);
    assert_eq!(w.net.poll(u) & IN, IN);
    let mut got = Vec::new();
    let r = w
        .net
        .recv(u, 100, false, &mut |d| {
            got.extend_from_slice(d);
            true
        })
        .unwrap();
    assert_eq!((got.as_slice(), r.from), (&b"query"[..], Some(to)));
    assert_eq!(w.net.recv(u, 100, false, &mut |_| true), Err(Error::Again));
}

/// The card's table grows under open sockets, DHCP's among them and places
/// of closed ones taken again: each still gets its own answers.
#[test]
fn sockets_stay_themselves_as_their_table_grows() {
    let mut w = World::new();
    w.net.attach(&mut w.link, WireConfig::Dhcp, w.now, 1);
    for kind in [2, 5] {
        w.net.poll_wire(&mut w.link, w.now);
        let asked = w.link.sent.pop_back().expect("asks for an address");
        let xid = asked[46..50].try_into().unwrap();
        let mut reply = dhcp(kind, xid, ME, 3600);
        fix_checksums(&mut reply);
        w.link.inbox.push_back(reply);
        w.net.poll_wire(&mut w.link, w.now);
    }
    assert_eq!(w.net.wire_addr(), Some(ME));
    w.run(5);

    let to = Addr::Inet { ip: PEER, port: 53 };
    let mut open: Vec<(Handle, u32)> = Vec::new();
    for n in 0..150u32 {
        if n % 5 == 4 {
            let (closed, _) = open.remove(n as usize / 3);
            w.net.release(closed);
        }
        let u = w.net.socket(Family::Inet, Type::Dgram).unwrap();
        w.net.send(u, &n.to_be_bytes(), Some(&to)).unwrap();
        open.push((u, n));
        w.run(1);
    }
    for round in 0..2 {
        for &(u, n) in &open {
            assert_eq!(drain(&mut w.net, u).unwrap(), n.to_be_bytes(), "{round}");
            w.net.send(u, &n.to_be_bytes(), Some(&to)).unwrap();
            w.run(1);
        }
    }
    assert_eq!(w.net.wire_addr(), Some(ME));
}

/// No memory for a larger table: the socket that needed it is refused, those
/// open stay as they were, and it connects once there is memory.
#[test]
fn a_table_that_cannot_grow_refuses_one_more() {
    let mut w = World::new();
    let to = Addr::Inet { ip: PEER, port: 53 };
    let open: Vec<Handle> = (0..128u32)
        .map(|n| {
            let u = w.net.socket(Family::Inet, Type::Dgram).unwrap();
            w.net.send(u, &n.to_be_bytes(), Some(&to)).unwrap();
            w.run(1);
            u
        })
        .collect();
    let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
    let echo = Addr::Inet { ip: PEER, port: 80 };
    // More than a socket's buffers, less than the table.
    let refused = without_memory(1 << 20, || w.net.connect(s, &echo));
    assert_eq!(refused, Err(Error::NoMemory));
    assert_eq!(w.net.wire_sockets(), 128);
    for (n, &u) in (0u32..).zip(&open) {
        assert_eq!(drain(&mut w.net, u).unwrap(), n.to_be_bytes());
        w.net.send(u, b"again", Some(&to)).unwrap();
        w.run(5);
        assert_eq!(drain(&mut w.net, u).unwrap(), b"again");
    }
    assert_eq!(w.net.connect(s, &echo), Err(Error::InProgress));
    w.run(20);
    assert_eq!(w.net.connect(s, &echo), Ok(()));
}

/// A call that reaches the card, a TCP connection or a datagram out, says
/// so in the caller's ports; loopback calls, and calls without a card, do
/// not (design D22 of `add-cell-hierarchy`).
#[test]
fn calls_that_reach_the_card_mark_the_caller() {
    let mut w = World::new();
    let call = |net: &mut Net, f: &mut dyn FnMut(&mut Net)| {
        net.enter(Ports::new(3));
        f(net);
        net.leave().unwrap().out
    };
    let local = Addr::Inet {
        ip: LOOPBACK,
        port: 9,
    };
    let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
    let u = w.net.socket(Family::Inet, Type::Dgram).unwrap();
    assert!(!call(&mut w.net, &mut |n| {
        let _ = n.connect(s, &local);
        let _ = n.send(u, b"here", Some(&local));
    }));
    let tcp = Addr::Inet { ip: PEER, port: 80 };
    assert!(call(&mut w.net, &mut |n| {
        let _ = n.connect(s, &tcp);
    }));
    let dns = Addr::Inet { ip: PEER, port: 53 };
    assert!(call(&mut w.net, &mut |n| {
        let _ = n.send(u, b"query", Some(&dns));
    }));
    let mut cardless = Net::new();
    let s = cardless.socket(Family::Inet, Type::Stream).unwrap();
    assert!(!call(&mut cardless, &mut |n| {
        let _ = n.connect(s, &tcp);
    }));
}

#[test]
fn binding_takes_the_card_s_address_only() {
    let mut w = World::new();
    let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
    assert_eq!(w.net.bind(s, &Addr::Inet { ip: ME, port: 9 }), Ok(()));
    let t = w.net.socket(Family::Inet, Type::Stream).unwrap();
    assert_eq!(
        w.net.bind(
            t,
            &Addr::Inet {
                ip: [10, 0, 0, 3],
                port: 9
            }
        ),
        Err(Error::AddrNotAvail)
    );
}

#[test]
fn wire_connections_reset_on_fork() {
    let mut w = World::new();
    let s = w.connect(80);
    let child = w.net.fork(s, 3).unwrap();
    assert_eq!(drain(&mut w.net, child), Err(Error::ConnReset));
    assert_eq!(drain(&mut w.net, child).unwrap(), b"");
    assert_eq!(w.net.send(child, b"x", None), Err(Error::Pipe));
    assert_eq!(w.net.send(s, b"still", None), Ok(5), "the parent keeps it");
    w.run(20);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"still");
}

#[test]
fn wire_connections_stay_up_while_parked() {
    let mut w = World::new();
    let s = w.connect(80);
    assert_eq!(w.net.send(s, b"lost once", None), Ok(9));
    // The segment leaves, and the wire loses it.
    w.net.poll_wire(&mut w.link, w.now);
    assert!(!w.link.sent.is_empty());
    w.link.sent.clear();
    let r = w.net.export(s, 0).unwrap();
    assert!(r.parked.is_some());
    w.net.release(s);
    assert!(w.net.wire_busy(), "the card is still polled for it");
    // Suspended for 3 s: `smoltcp` retransmits, the echo comes back and
    // is acknowledged into the parked socket's buffer.
    w.run(3000);
    let peer = w.peer.sockets.get::<tcp::Socket>(w.peer.tcp);
    assert_eq!(peer.state(), tcp::State::Established);
    assert_eq!(peer.send_queue(), 0, "the peer's echo was acknowledged");
    let (s2, _) = w.net.adopt(&r, 0, 0).unwrap();
    assert_eq!(s2, s);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"lost once");
    assert_eq!(w.net.send(s, b"after", None), Ok(5));
    w.run(20);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"after");
}

#[test]
fn a_reset_while_parked_is_reported_after() {
    let mut w = World::new();
    let s = w.connect(80);
    let r = w.net.export(s, 0).unwrap();
    w.net.release(s);
    let peer = w.peer.tcp;
    w.peer.sockets.get_mut::<tcp::Socket>(peer).abort();
    w.run(20);
    let (s, _) = w.net.adopt(&r, 0, 0).unwrap();
    assert_eq!(drain(&mut w.net, s), Err(Error::ConnReset));
    assert_eq!(drain(&mut w.net, s).unwrap(), b"");
}

#[test]
fn a_reset_from_outside_is_reported_once() {
    let mut w = World::new();
    let s = w.connect(80);
    let peer = w.peer.tcp;
    w.peer.sockets.get_mut::<tcp::Socket>(peer).abort();
    w.run(20);
    assert_eq!(w.net.poll(s) & ERR, ERR);
    assert_eq!(drain(&mut w.net, s), Err(Error::ConnReset));
    assert_eq!(drain(&mut w.net, s).unwrap(), b"");
}

#[test]
fn frames_from_the_wire_wake_the_waiters_of_its_sockets() {
    let mut w = World::new();
    let s = w.connect(80);
    let loopback = w.net.socket(Family::Inet, Type::Stream).unwrap();
    w.net.end_call(|| None);
    assert_eq!(drain(&mut w.net, s), Err(Error::Again));
    w.net.end_call(|| Some(1));
    w.net.poll(loopback);
    w.net.end_call(|| Some(2));
    w.net.send(s, b"echo", None).unwrap();
    w.net.end_call(|| None);
    woken(&mut w.net);
    w.run(20);
    let woken = woken(&mut w.net);
    assert!(woken.contains(&1), "the echo arrived");
    assert!(!woken.contains(&2), "nothing for a loopback socket");
}

/// A model that thinks for 45 s before it answers: its request is
/// acknowledged at once, then nothing crosses the wire for longer than the
/// card's timeout (20 s), and the answer still arrives.
#[test]
fn a_connection_silent_for_long_still_gets_its_reply() {
    let mut w = World::new();
    let s = w.connect(80);
    w.peer.delay = 45_000 * MS;
    assert_eq!(w.net.send(s, b"question", None), Ok(8));
    w.run(45_000);
    assert_eq!(drain(&mut w.net, s), Err(Error::Again), "still thinking");
    assert_eq!(w.net.poll(s) & (ERR | HUP), 0, "and still connected");
    w.run(20);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"question");
    // Idle for ten minutes, then used again.
    w.peer.delay = 0;
    w.run(600_000);
    assert_eq!(w.net.send(s, b"again", None), Ok(5));
    w.run(20);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"again");
}

/// Bytes a peer never acknowledges are still given up after the timeout.
#[test]
fn bytes_a_peer_never_acknowledges_are_given_up() {
    let mut w = World::new();
    let s = w.connect(80);
    assert_eq!(w.net.send(s, b"lost", None), Ok(4));
    // The peer is gone: nothing reaches it any more.
    for _ in 0..19_000 {
        w.now += MS;
        w.net.poll_wire(&mut w.link, w.now);
        w.link.sent.clear();
    }
    assert_eq!(w.net.poll(s) & ERR, 0, "retransmitting");
    for _ in 0..2_000 {
        w.now += MS;
        w.net.poll_wire(&mut w.link, w.now);
        w.link.sent.clear();
    }
    assert_eq!(drain(&mut w.net, s), Err(Error::ConnReset));
}

/// A new connection to the peer, open within `ms` milliseconds.
fn reconnect(w: &mut World, ms: u64) -> Handle {
    let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
    let to = Addr::Inet { ip: PEER, port: 80 };
    assert_eq!(w.net.connect(s, &to), Err(Error::InProgress));
    w.run(ms);
    assert_eq!(w.net.connect(s, &to), Ok(()), "open within {ms} ms");
    s
}

/// An answer that came before both sides finished closing is still read,
/// then the end of file, however long the cell takes.
#[test]
fn an_answer_outlives_its_connection() {
    let mut w = World::new();
    w.peer.hangs_up = true;
    let s = w.connect(80);
    assert_eq!(w.net.send(s, b"question", None), Ok(8));
    w.run(20);
    w.net.shutdown(s, Shutdown::Write).unwrap();
    w.run(20);
    assert_eq!(w.net.poll(s) & (IN | ERR), IN);
    assert_eq!(drain(&mut w.net, s), Ok(b"question".to_vec()));
    assert_eq!(drain(&mut w.net, s), Ok(Vec::new()), "end of file");
    w.net.release(s);
    w.run(20);
    assert!(!w.net.wire_busy(), "nothing left in smoltcp");
}

#[test]
fn a_connection_reset_by_the_peer_is_replaced_at_once() {
    let mut w = World::new();
    let s = w.connect(80);
    let peer = w.peer.tcp;
    w.peer.sockets.get_mut::<tcp::Socket>(peer).abort();
    w.run(5);
    assert_eq!(drain(&mut w.net, s), Err(Error::ConnReset));
    w.net.release(s);
    let s = reconnect(&mut w, 5);
    assert_eq!(w.net.send(s, b"after the reset", None), Ok(15));
    w.run(5);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"after the reset");
}

#[test]
fn a_connection_the_peer_ends_between_requests_is_replaced_at_once() {
    let mut w = World::new();
    w.peer.hangs_up = true;
    let s = w.connect(80);
    assert_eq!(w.net.send(s, b"turn 1", None), Ok(6));
    w.run(20);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"turn 1");
    assert_eq!(drain(&mut w.net, s).unwrap(), b"", "then the peer's end");
    w.net.release(s);
    let s = reconnect(&mut w, 5);
    assert_eq!(w.net.send(s, b"turn 2", None), Ok(6));
    w.run(5);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"turn 2");
}

/// A card under a flood from the network: it always has one more frame.
struct Flood {
    taken: usize,
}

impl rhizo_hal::NetLink for Flood {
    fn mac(&self) -> [u8; 6] {
        [2, 0, 0, 0, 0, 2]
    }
    fn send(&mut self, _: &[u8]) -> bool {
        true
    }
    fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool {
        self.taken += 1;
        assert!(
            self.taken < 100_000,
            "the flood held the kernel in poll_wire"
        );
        take(&[0xff; 60]);
        true
    }
    fn flush(&mut self) {}
}

#[test]
fn a_flood_from_the_wire_lets_the_kernel_go() {
    let mut net = Net::new();
    let mut link = Flood { taken: 0 };
    let config = WireConfig::Static {
        addr: ME,
        prefix: 24,
        gateway: None,
    };
    net.attach(&mut link, config, 0, 7);
    assert_eq!(net.poll_wire(&mut link, MS), Some(0), "poll again soon");
    assert_eq!(link.taken, wire::POLL_FRAMES, "one ring of frames per poll");
}

fn tcp_rule(ip: [u8; 4], port: u16) -> Rule {
    Rule::new(Proto::Tcp, ip, 32, port, port).unwrap()
}

pub(crate) fn peer_at(port: u16) -> Addr {
    Addr::Inet { ip: PEER, port }
}

/// The port a socket shows its cell (`getsockname`).
fn shown_port(net: &Net, h: Handle) -> u16 {
    match net.local_addr(h) {
        Ok(Some(Addr::Inet { port, .. })) => port,
        other => panic!("{other:?}"),
    }
}

/// Design D6 of `add-cell-hierarchy`: a connection through the card keeps
/// its network's port for its cell (consecutive ports here), while the wire
/// shows a card port drawn at random, which the kernel's secret decides.
#[test]
fn card_ports_are_drawn_at_random_and_hidden() {
    let ports = |secret: [u64; 2]| {
        let mut w = World::new();
        w.net.set_secret(secret);
        let (mut shown, mut wire) = (Vec::new(), Vec::new());
        for _ in 0..16 {
            let s = w.connect(80);
            shown.push(shown_port(&w.net, s));
            wire.push(w.peer.client_port().expect("the peer's client"));
            w.net.release(s);
            w.run(20);
        }
        (shown, wire)
    };
    let (shown, wire) = ports([1, 2]);
    assert!(
        shown.windows(2).all(|p| p[1] == p[0] + 1),
        "the cell's ports follow one another: {shown:?}"
    );
    assert!(wire.iter().all(|p| EPHEMERAL.contains(p)));
    assert!(
        wire.windows(2).filter(|p| p[1] == p[0] + 1).count() <= 1,
        "card ports do not: {wire:?}"
    );
    assert!(shown.iter().zip(&wire).filter(|(a, b)| a == b).count() <= 1);
    assert_ne!(ports([3, 4]).1, wire, "the secret decides");
}

/// Hostile (spec `networking`, "Ports of other domains"): while one cell
/// takes 1,000 connections to the outside and ephemeral ports, another
/// cell reads with `getsockname` the very ports it reads alone.
#[test]
fn card_ports_of_other_networks_do_not_show() {
    let reader = |w: &mut World| -> Vec<u16> {
        (0..8)
            .map(|_| {
                let s = w.socket_in(2, Type::Stream);
                w.net.enter(Ports::new(2));
                w.net.bind(s, &Addr::Inet { ip: ANY, port: 0 }).unwrap();
                w.net.leave();
                shown_port(&w.net, s)
            })
            .collect()
    };
    let mut alone = World::new();
    alone.net.set_secret([5, 6]);
    let want = reader(&mut alone);
    let mut busy = World::new();
    busy.net.set_secret([5, 6]);
    busy.net.set_egress(1, Egress::Full);
    for _ in 0..1000 {
        let s = busy.socket_in(1, Type::Stream);
        busy.net.enter(Ports::new(1));
        assert_eq!(busy.net.connect(s, &peer_at(80)), Err(Error::InProgress));
        busy.net.leave();
    }
    assert_eq!(reader(&mut busy), want);
}

/// Each egress level (design D7): `None`, the default, reaches nothing; a
/// rule reaches what it names; `Full` everything; loopback never depends
/// on it, and a refused call never touches the card.
#[test]
fn egress_levels_decide_what_a_cell_reaches() {
    let mut w = World::new();
    w.net
        .set_egress(2, Egress::rules(&[tcp_rule(PEER, 80)]).unwrap());
    w.net.set_egress(3, Egress::Full);
    // Network 1 has no policy: `None`; network 4 is set to it.
    w.net.set_egress(4, Egress::None);
    for (key, tcp80, tcp81, udp53) in [
        (1, false, false, false),
        (2, true, false, false),
        (3, true, true, true),
        (4, false, false, false),
    ] {
        let try_call = |w: &mut World, ty: Type, port: u16| {
            let s = w.socket_in(key, ty);
            w.net.enter(Ports::new(key));
            let r = match ty {
                Type::Stream | Type::SeqPacket => w.net.connect(s, &peer_at(port)),
                Type::Dgram => w.net.send(s, b"q", Some(&peer_at(port))).map(|_| ()),
            };
            let ports = w.net.leave().unwrap();
            (r, ports.out, ports.denied, ty, port)
        };
        type Tried = (Result<()>, bool, Option<(Proto, [u8; 4], u16)>, Type, u16);
        let check = |(r, out, denied, ty, port): Tried, allowed: bool, what: &str| {
            if allowed {
                assert!(
                    matches!(r, Ok(()) | Err(Error::InProgress)),
                    "{key} {what}: {r:?}"
                );
                assert!(out, "{key} {what}: reached the card");
                assert_eq!(denied, None);
            } else {
                assert_eq!(r, Err(Error::Access), "{key} {what}");
                assert!(!out, "{key} {what}: never touched the card");
                let proto = if ty == Type::Stream {
                    Proto::Tcp
                } else {
                    Proto::Udp
                };
                assert_eq!(
                    denied,
                    Some((proto, PEER, port)),
                    "{key} {what}: for the audit log"
                );
            }
        };
        check(try_call(&mut w, Type::Stream, 80), tcp80, "tcp 80");
        check(try_call(&mut w, Type::Stream, 81), tcp81, "tcp 81");
        check(try_call(&mut w, Type::Dgram, 53), udp53, "udp 53");
        // Loopback, whatever the policy.
        let l = w.socket_in(key, Type::Stream);
        w.net
            .bind(
                l,
                &Addr::Inet {
                    ip: LOOPBACK,
                    port: 9,
                },
            )
            .unwrap();
        w.net.listen(l, 1).unwrap();
        let c = w.socket_in(key, Type::Stream);
        assert_eq!(
            w.net.connect(
                c,
                &Addr::Inet {
                    ip: LOOPBACK,
                    port: 9
                }
            ),
            Ok(())
        );
    }
    assert_eq!(Error::Access.errno(), 13, "EACCES");
}

/// Narrowing a policy resets the connections it no longer allows (design
/// D7): `ECONNRESET` at the next call, the peer sees its connection end,
/// and datagrams to it are refused.
#[test]
fn egress_narrowing_resets_connections() {
    let mut w = World::new();
    w.net.set_egress(3, Egress::Full);
    let s = w.socket_in(3, Type::Stream);
    assert_eq!(w.net.connect(s, &peer_at(80)), Err(Error::InProgress));
    w.run(20);
    assert_eq!(w.net.send(s, b"hi", None), Ok(2));
    w.run(20);
    assert_eq!(drain(&mut w.net, s).unwrap(), b"hi");
    w.net.set_egress(4, Egress::Full);
    w.net
        .set_egress(3, Egress::rules(&[tcp_rule(PEER, 81)]).unwrap());
    assert_eq!(drain(&mut w.net, s), Err(Error::ConnReset));
    assert_eq!(
        drain(&mut w.net, s).unwrap(),
        b"",
        "then the end of the stream"
    );
    assert_eq!(w.net.send(s, b"x", None), Err(Error::Pipe));
    w.run(20);
    assert_eq!(w.peer.client_port(), None, "the peer's connection ended");
    let u = w.socket_in(3, Type::Dgram);
    assert_eq!(w.net.send(u, b"q", Some(&peer_at(53))), Err(Error::Access));
    let other = w.socket_in(4, Type::Dgram);
    assert_eq!(
        w.net.send(other, b"q", Some(&peer_at(53))),
        Ok(1),
        "another network's policy is untouched"
    );
}

/// Many networks narrowed at once, in whatever order they got their
/// policies: each connection they no longer allow is reset, closing ones
/// too, and what the networks beside them have goes on.
#[test]
fn networks_narrowed_together_are_as_narrowed_alone() {
    let to = |port| Egress::rules(&[tcp_rule(PEER, port)]).unwrap();
    let policy = |net: u32| match net % 4 {
        0 => Some(Egress::None),
        1 => Some(to(81)),
        2 => Some(to(80)),
        _ => None, // not named: it keeps its own
    };
    let world = |narrow: &dyn Fn(&mut Net)| {
        let mut w = World::new();
        for net in [7, 3, 9, 1, 8, 2, 6, 5, 4] {
            w.net.set_egress(net, Egress::Full);
        }
        w.net.drop_network(5);
        w.net.rename_network(9, 11);
        narrow(&mut w.net);
        let allows = |net, port| w.net.allows(net, Proto::Tcp, PEER, port);
        let seen: Vec<_> = (1..12)
            .map(|n| (allows(n, 80), allows(n, 81), allows(n, 82)))
            .collect();
        (seen, w.net.policies())
    };
    let nets: Vec<u32> = (1..12).collect();
    let together = world(&|net| net.set_egresses(&nets, policy));
    let alone = world(&|net| {
        for &n in nets.iter().rev() {
            if let Some(egress) = policy(n) {
                net.set_egress(n, egress);
            }
        }
    });
    assert_eq!(together, alone);
    let of = |n: usize| together.0[n - 1];
    assert_eq!(
        (of(4), of(8)),
        ((false, false, false), (false, false, false))
    );
    assert_eq!((of(1), of(2)), ((false, true, false), (true, false, false)));
    assert_eq!((of(3), of(11)), ((true, true, true), (true, true, true)));

    let mut w = World::new();
    let open = |w: &mut World, net| {
        w.net.set_egress(net, Egress::Full);
        let s = w.socket_in(net, Type::Stream);
        assert_eq!(w.net.connect(s, &peer_at(80)), Err(Error::InProgress));
        w.run(20);
        s
    };
    let [kept, reset] = [4, 3].map(|net| open(&mut w, net));
    w.net.set_egresses(&[1, 2, 3], |_| Some(to(81)));
    assert_eq!(drain(&mut w.net, reset), Err(Error::ConnReset));
    assert_eq!(w.net.send(kept, b"hi", None), Ok(2));
}

/// Change `deny-closing-connections`: what a cell wrote before it closed a
/// connection does not leave once its policy, or the floor, denies the
/// peer; a connection still allowed ends as before, and so does one of a
/// cell that ended, which has no policy left.
#[test]
fn closing_connections_follow_the_policy() {
    let data = [7u8; 5000]; // more than the peer takes before it reads
    let sent = |change: &dyn Fn(&mut World)| {
        let mut w = World::new();
        let s = open_in(&mut w, 3, 1);
        assert_eq!(w.net.send(s, &data, None), Ok(data.len()));
        w.net.release(s);
        change(&mut w);
        let mut got = 0;
        for _ in 0..200 {
            w.run(10);
            for (_, s) in w.peer.sockets.iter_mut() {
                if let smoltcp::socket::Socket::Tcp(t) = s
                    && t.can_recv()
                {
                    let _ = t.recv(|b| {
                        got += b.len();
                        (b.len(), ())
                    });
                }
            }
        }
        got
    };
    let peer = tcp_rule(PEER, 80);
    assert_eq!(sent(&|_| {}), data.len());
    assert_eq!(sent(&|w| w.net.set_egress(4, Egress::None)), data.len());
    let together = |w: &mut World| w.net.set_egresses(&[1, 3], |_| Some(Egress::None));
    assert_eq!(sent(&together), 0, "narrowed with another");
    assert_eq!(sent(&|w| w.net.drop_network(3)), data.len());
    assert_eq!(sent(&|w| w.net.set_egress(3, Egress::None)), 0, "policy");
    let floor = |w: &mut World| w.net.set_floor(&[peer], &[lan()]).unwrap();
    assert_eq!(sent(&floor), 0, "floor");
    let ended = |w: &mut World| {
        w.net.drop_network(3);
        w.net.set_floor(&[], &[lan()]).unwrap();
    };
    assert_eq!(sent(&ended), data.len(), "a floor that does not hold it");
    let denied = |w: &mut World| {
        w.net.drop_network(3);
        w.net.set_floor(&[peer], &[lan()]).unwrap();
    };
    assert_eq!(sent(&denied), 0, "the floor holds an ended cell's too");
    let opened = |w: &mut World| {
        let rule = peer.opening().unwrap();
        w.net.set_egress(3, Egress::rules(&[rule]).unwrap());
        w.net.set_floor(&[peer], &[lan()]).unwrap();
    };
    assert_eq!(sent(&opened), data.len(), "opened for a cell that lives");
}

/// Datagrams from the outside reach a socket only from sources its policy
/// allows (spec `networking`, "Stranger's datagram"): the endpoint's
/// answers come, a stranger's are dropped, whatever order they arrive in.
#[test]
fn egress_drops_datagrams_from_strangers() {
    let mut w = World::new();
    let dns = Rule::new(Proto::Udp, PEER, 32, 53, 53).unwrap();
    w.net.set_egress(2, Egress::rules(&[dns]).unwrap());
    let u = w.socket_in(2, Type::Dgram);
    w.net.enter(Ports::new(2));
    assert_eq!(w.net.send(u, b"query", Some(&peer_at(53))), Ok(5));
    w.net.leave();
    let card = w.net.card_of(u);
    assert_ne!(card, 0);
    w.run(20);
    // The stranger's come after the answer, then before the next.
    w.peer.send_from(54, ME, card, b"evil");
    w.run(20);
    let mut got = Vec::new();
    let take = |net: &mut Net, got: &mut Vec<Vec<u8>>| {
        net.recv(u, 100, false, &mut |d| {
            got.push(d.to_vec());
            true
        })
    };
    assert!(take(&mut w.net, &mut got).is_ok());
    assert_eq!(take(&mut w.net, &mut got), Err(Error::Again));
    assert_eq!(got, [b"query".to_vec()]);
    w.peer.send_from(55, ME, card, b"evil");
    w.run(20);
    assert_eq!(w.net.poll(u) & IN, 0, "dropped as it came");
    w.net.set_egress(2, Egress::Full);
    w.peer.send_from(56, ME, card, b"now");
    w.run(20);
    assert!(
        take(&mut w.net, &mut got).is_ok(),
        "allowed once the policy is"
    );
    assert_eq!(got.last().map(Vec::as_slice), Some(&b"now"[..]));
}

/// A connected UDP socket takes datagrams from its peer only, from the card
/// as over loopback.
#[test]
fn a_connected_udp_socket_takes_only_its_peer_from_the_card() {
    let mut w = World::new();
    w.net.set_egress(2, Egress::Full);
    let u = w.socket_in(2, Type::Dgram);
    w.net.enter(Ports::new(2));
    assert_eq!(w.net.connect(u, &peer_at(53)), Ok(()));
    assert_eq!(w.net.send(u, b"query", None), Ok(5));
    w.net.leave();
    let card = w.net.card_of(u);
    w.run(20);
    w.peer.send_from(54, ME, card, b"evil");
    w.run(20);
    let mut got = Vec::new();
    let mut take = |net: &mut Net| {
        net.recv(u, 100, false, &mut |d| {
            got.push(d.to_vec());
            true
        })
        .map(|r| r.from)
    };
    assert_eq!(take(&mut w.net), Ok(Some(peer_at(53))));
    assert_eq!(take(&mut w.net), Err(Error::Again));
    w.peer.send_from(55, ME, card, b"evil");
    w.run(20);
    assert_eq!(w.net.poll(u) & IN, 0, "dropped as it came");
    assert_eq!(got, [b"query".to_vec()]);
}

/// The deny floor (design D7, spec "Host services behind the gateway"): the
/// card's gateway, the host, is out of reach even of `Full`, except the
/// exact endpoints carved out of it; the floor's own rules hold too, and a
/// floor that grows resets what it now denies. The kernel's own sockets
/// (network 0) are not a cell's: they reach it.
#[test]
fn floor_holds_the_host_and_carves_the_model() {
    let mut w = World::with_gateway(Some(PEER));
    w.net.set_egress(3, Egress::Full);
    let connect = |w: &mut World, port: u16| {
        let s = w.socket_in(3, Type::Stream);
        (s, w.net.connect(s, &peer_at(port)))
    };
    assert_eq!(connect(&mut w, 80).1, Err(Error::Access), "the host");
    w.net.set_floor(&[], &[tcp_rule(PEER, 80)]).unwrap();
    let (model, r) = connect(&mut w, 80);
    assert_eq!(r, Err(Error::InProgress), "the model endpoint");
    assert_eq!(connect(&mut w, 81).1, Err(Error::Access), "another port");
    let u = w.socket_in(3, Type::Dgram);
    assert_eq!(
        w.net.send(u, b"q", Some(&peer_at(80))),
        Err(Error::Access),
        "UDP"
    );
    let kernel = w.net.socket(Family::Inet, Type::Stream).unwrap();
    assert_eq!(w.net.connect(kernel, &peer_at(81)), Err(Error::InProgress));
    w.run(20);
    w.net.set_floor(&[], &[]).unwrap();
    assert_eq!(
        drain(&mut w.net, model),
        Err(Error::ConnReset),
        "no longer carved"
    );
    // The floor's own rules, past the gateway.
    let mut w = World::new();
    w.net.set_egress(3, Egress::Full);
    let net = Rule::new(Proto::Any, [10, 0, 0, 0], 24, 0, u16::MAX).unwrap();
    w.net.set_floor(&[net], &[]).unwrap();
    assert_eq!(connect(&mut w, 80).1, Err(Error::Access));
    let max = rhizo_cap::limits::FLOOR_MAX;
    assert_eq!(
        w.net.set_floor(&vec![net; max + 1], &[]),
        Err(Error::Invalid)
    );
    assert_eq!(w.net.set_floor(&vec![net; max], &[]), Ok(()));
}

/// A datagram to the broadcast address, to the card's subnet's or to a
/// multicast group reaches the host as one to its own address would: the
/// floor holds these too.
#[test]
fn floor_holds_what_the_host_hears_too() {
    let mut w = World::with_gateway(Some(PEER));
    w.net.set_egress(3, Egress::Full);
    let u = w.socket_in(3, Type::Dgram);
    for ip in [[255; 4], [10, 0, 0, 255], [224, 0, 0, 251]] {
        let to = Addr::Inet { ip, port: 53 };
        assert_eq!(w.net.send(u, b"q", Some(&to)), Err(Error::Access), "{ip:?}");
    }
    let other = Addr::Inet {
        ip: [10, 0, 0, 7],
        port: 53,
    };
    assert_eq!(w.net.send(u, b"q", Some(&other)), Ok(1), "a neighbour");
}

/// By default no policy reaches a private address, whatever the card's own
/// network is; the host opens an exact endpoint or a range, and a range
/// opens neither the card's hosts nor what the host denies in it (change
/// `wider-deny-floor`). Connections and datagrams alike.
#[test]
fn floor_holds_private_addresses_until_opened() {
    let mut w = World::with_gateway(Some(PEER));
    let reach = |w: &mut World, ip: [u8; 4], port: u16| {
        w.net.set_egress(3, Egress::Full);
        let to = Addr::Inet { ip, port };
        let (s, u) = (w.socket_in(3, Type::Stream), w.socket_in(3, Type::Dgram));
        let tcp = w.net.connect(s, &to) != Err(Error::Access);
        let udp = w.net.send(u, b"q", Some(&to)) != Err(Error::Access);
        (tcp, udp)
    };
    let (open, shut) = ((true, true), (false, false));
    w.net.set_floor(&[], &[]).unwrap();
    for ip in [
        [0, 0, 0, 1],
        [0, 255, 255, 255],
        [240, 0, 0, 0],
        [255, 255, 255, 254],
        [10, 0, 0, 0],
        [10, 255, 255, 255],
        [172, 16, 0, 0],
        [172, 31, 255, 255],
        [192, 168, 0, 0],
        [192, 168, 255, 255],
        [100, 64, 0, 0],
        [100, 127, 255, 255],
        [169, 254, 0, 0],
        [169, 254, 169, 254],
        [169, 254, 255, 255],
    ] {
        assert_eq!(reach(&mut w, ip, 80), shut, "{ip:?}");
    }
    for ip in [
        [1, 0, 0, 0],
        [223, 255, 255, 255],
        [9, 255, 255, 255],
        [11, 0, 0, 0],
        [172, 15, 255, 255],
        [172, 32, 0, 0],
        [192, 167, 255, 255],
        [192, 169, 0, 0],
        [100, 63, 255, 255],
        [100, 128, 0, 0],
        [169, 253, 255, 255],
        [169, 255, 0, 0],
    ] {
        assert_eq!(reach(&mut w, ip, 80), open, "{ip:?}");
    }
    // An exact endpoint.
    let db = [192, 168, 1, 5];
    w.net.set_floor(&[], &[tcp_rule(db, 5432)]).unwrap();
    assert_eq!(reach(&mut w, db, 5432), (true, false), "TCP alone");
    assert_eq!(reach(&mut w, db, 5433), shut);
    assert_eq!(reach(&mut w, [192, 168, 1, 6], 5432), shut);
    // A range, with a host of it denied by name.
    let ten = Rule::new(Proto::Any, [10, 0, 0, 0], 8, 0, u16::MAX).unwrap();
    let mine = Rule::new(Proto::Any, [10, 9, 9, 9], 32, 0, u16::MAX).unwrap();
    w.net.set_floor(&[mine], &[ten]).unwrap();
    assert_eq!(reach(&mut w, [10, 1, 2, 3], 80), open);
    assert_eq!(reach(&mut w, [10, 0, 0, 7], 80), open, "a neighbour");
    for (ip, what) in [
        ([10, 9, 9, 9], "denied by name"),
        (PEER, "the gateway"),
        (ME, "the card"),
        ([10, 0, 0, 255], "its broadcast"),
    ] {
        assert_eq!(reach(&mut w, ip, 80), shut, "{what}");
    }
    w.net
        .set_floor(&[mine], &[ten, tcp_rule(PEER, 80)])
        .unwrap();
    assert_eq!(reach(&mut w, PEER, 80), (true, false), "named exactly");
}

/// A rule of one network's policy opens the floor for it alone (change
/// `floor-openings-per-cell`), the card's gateway and what the host denies
/// by name included; when the policy or the network goes, so does it.
#[test]
fn an_opening_is_for_its_network() {
    let mut w = World::with_gateway(Some(PEER));
    let model = tcp_rule(PEER, 80);
    let open = Egress::rules(&[model.opening().unwrap()]).unwrap();
    let shut = Egress::rules(&[model]).unwrap();
    w.net.set_floor(&[model], &[]).unwrap();
    w.net.set_egress(3, open.clone());
    w.net.set_egress(4, Egress::Full);
    w.net.set_egress(5, shut.clone());
    let connect = |w: &mut World, net: u32, port: u16| {
        let s = w.socket_in(net, Type::Stream);
        (s, w.net.connect(s, &peer_at(port)))
    };
    let (s, r) = connect(&mut w, 3, 80);
    assert_eq!(r, Err(Error::InProgress));
    assert_eq!(connect(&mut w, 3, 81).1, Err(Error::Access), "another port");
    for net in [4, 5] {
        assert_eq!(connect(&mut w, net, 80).1, Err(Error::Access), "{net}");
    }
    w.run(20);
    assert_eq!(w.net.connect(s, &peer_at(80)), Ok(()));
    w.net.set_floor(&[], &[]).unwrap();
    assert_eq!(drain(&mut w.net, s), Err(Error::Again), "still open");
    w.net.set_egress(3, shut);
    assert_eq!(drain(&mut w.net, s), Err(Error::ConnReset), "mark taken");
    assert_eq!(connect(&mut w, 3, 80).1, Err(Error::Access));
    w.net.set_egress(3, open);
    assert_eq!(connect(&mut w, 3, 80).1, Err(Error::InProgress));
    w.net.drop_network(3);
    assert_eq!(
        connect(&mut w, 4, 80).1,
        Err(Error::Access),
        "its cell ended"
    );
}

/// The index rules (design D5 of `add-cell-modules`): carved out of the
/// floor for builder networks only, within their own policy; another
/// network allowed everywhere, a builder's renamed network (resumed) and a
/// dropped one never reach them.
#[test]
fn index_rules_reach_builders_only() {
    let mut w = World::with_gateway(Some(PEER));
    let proxy = tcp_rule(PEER, 8080);
    w.net.set_index(&[proxy]).unwrap();
    for net in [3, 4] {
        w.net.set_egress(net, Egress::Full);
    }
    w.net.set_builder(3);
    let connect = |w: &mut World, net: u32, port: u16| {
        let s = w.socket_in(net, Type::Stream);
        w.net.connect(s, &peer_at(port))
    };
    assert_eq!(
        connect(&mut w, 3, 8080),
        Err(Error::InProgress),
        "a builder"
    );
    assert_eq!(
        connect(&mut w, 3, 80),
        Err(Error::Access),
        "the rest of the host"
    );
    assert_eq!(
        connect(&mut w, 4, 8080),
        Err(Error::Access),
        "an agent with Full"
    );
    w.net
        .set_egress(5, Egress::rules(&[tcp_rule(PEER, 9)]).unwrap());
    w.net.set_builder(5);
    assert_eq!(
        connect(&mut w, 5, 8080),
        Err(Error::Access),
        "its policy still holds"
    );
    w.net.rename_network(3, 6);
    w.net.set_egress(6, Egress::Full);
    assert_eq!(
        connect(&mut w, 6, 8080),
        Err(Error::Access),
        "resumed: no builder"
    );
    w.net.set_builder(4);
    w.net.drop_network(4);
    w.net.set_egress(4, Egress::Full);
    assert_eq!(
        connect(&mut w, 4, 8080),
        Err(Error::Access),
        "dropped: no builder"
    );
    // A connection a builder opened does not outlive its being one.
    w.net.set_builder(7);
    w.net.set_egress(7, Egress::Full);
    let open = w.socket_in(7, Type::Stream);
    assert_eq!(w.net.connect(open, &peer_at(8080)), Err(Error::InProgress));
    let r = w.net.export(open, 7).unwrap();
    w.net.release(open);
    let (open, _) = w.net.adopt(&r, 7, 8).unwrap();
    w.net.rename_network(7, 8);
    assert_eq!(drain(&mut w.net, open), Err(Error::ConnReset), "resumed");
    let max = rhizo_cap::limits::FLOOR_MAX;
    assert_eq!(w.net.set_index(&vec![proxy; max + 1]), Err(Error::Invalid));
}

/// Change `keep-datagram-peer`: the peer in a snapshot's record gives no
/// right to it. What is sent there after the resume passes the policy in
/// force then, whether the record is the cell's own or forged.
#[test]
fn a_resumed_peer_is_under_the_policy_of_now() {
    let mut w = World::new();
    w.net.set_egress(2, Egress::Full);
    let u = w.socket_in(2, Type::Dgram);
    w.net.enter(Ports::new(2));
    assert_eq!(w.net.connect(u, &peer_at(53)), Ok(()));
    let record = w.net.export(u, 0).unwrap();
    w.net.release(u);
    let sent = |w: &mut World| {
        let (h, _) = w.net.adopt(&record, 0, 2).unwrap();
        assert_eq!(w.net.peer_addr(h), Ok(peer_at(53)));
        let sent = w.net.send(h, b"query", None);
        w.run(20);
        let got = w.net.recv(h, 9, false, &mut |_| true).map(|r| r.from);
        w.net.release(h);
        (sent, got)
    };
    assert_eq!(sent(&mut w), (Ok(5), Ok(Some(peer_at(53)))));
    let other = Rule::new(Proto::Udp, PEER, 32, 54, 54).unwrap();
    w.net.set_egress(2, Egress::rules(&[other]).unwrap());
    assert_eq!(sent(&mut w), (Err(Error::Access), Err(Error::Again)));
    w.net.leave();
}

/// Change `keep-datagram-peer`: a socket whose connection was refused is as
/// good after a resume, in this boot or another, or in a copy, as it was:
/// the refusal is told once, if it was not yet, and it connects again.
#[test]
fn a_refused_socket_connects_again_after_a_resume() {
    for (told, noticed) in [(false, false), (false, true), (true, true)] {
        for way in ["resume", "another boot", "fork"] {
            let case = format!("told {told}, noticed {noticed}, {way}");
            let mut w = World::new();
            let s = w.net.socket(Family::Inet, Type::Stream).unwrap();
            let bound = Addr::Inet {
                ip: ANY,
                port: 4000,
            };
            w.net.bind(s, &bound).unwrap();
            assert_eq!(w.net.connect(s, &peer_at(81)), Err(Error::InProgress));
            w.run(20);
            if noticed {
                assert_eq!(w.net.shutdown(s, Shutdown::Read), Err(Error::NotConn));
            }
            if told {
                assert_eq!(w.net.take_error(s), Ok(Some(Error::ConnRefused)));
            }
            let again = if way == "fork" {
                w.net.fork(s, 5).unwrap()
            } else {
                let mut bytes = Vec::new();
                encode_records(&[w.net.export(s, 0).unwrap()], &mut bytes);
                let mut record = decode_records(&bytes).unwrap().remove(0);
                w.net.release(s);
                if way == "another boot" {
                    w.net.unpark(0);
                    record.parked = None;
                }
                w.net.adopt(&record, 0, 0).unwrap().0
            };
            let error = (!told).then_some(Error::ConnRefused);
            assert_eq!(w.net.take_error(again), Ok(error), "{case}");
            if way == "fork" {
                w.net.set_egress(5, Egress::Full);
            }
            let started = Err(Error::InProgress);
            assert_eq!(w.net.connect(again, &peer_at(80)), started, "{case}");
            let port = match w.net.local_addr(again) {
                Ok(Some(Addr::Inet { port, .. })) => port,
                _ => 0,
            };
            assert_eq!(port, 4000, "{case}");
            w.run(20);
            assert_eq!(w.net.connect(again, &peer_at(80)), Ok(()), "{case}");
        }
    }
}

/// Change `keep-datagram-peer`: a datagram socket whose address is not
/// there after a resume (another card address), or is taken in the network
/// of a copy, comes back open without one, and can be saved again.
#[test]
fn a_datagram_socket_that_loses_its_address_stays_open() {
    let saved = |net: &mut Net, h| {
        let mut bytes = Vec::new();
        encode_records(&[net.export(h, 0).unwrap()], &mut bytes);
        decode_records(&bytes).map(|mut r| r.remove(0))
    };
    let mut w = World::new();
    let mut elsewhere = Net::new();
    let bound = Addr::Inet { ip: ME, port: 4000 };
    for peer in [None, Some(peer_at(53))] {
        let u = w.net.socket(Family::Inet, Type::Dgram).unwrap();
        w.net.bind(u, &bound).unwrap();
        if let Some(peer) = &peer {
            w.net.connect(u, peer).unwrap();
        }
        let record = saved(&mut w.net, u).unwrap();
        let (moved, _) = elsewhere.import(&record, 0).unwrap();
        w.net.enter(Ports::new(5));
        let taker = w.socket_in(5, Type::Dgram);
        w.net.bind(taker, &bound).unwrap();
        let copy = w.net.fork(u, 5).unwrap();
        for (net, h) in [(&mut elsewhere, moved), (&mut w.net, copy)] {
            assert_eq!(saved(net, h).as_ref().map(|r| &r.local), Ok(&None));
            assert_eq!(net.local_addr(h), Ok(None), "{peer:?}");
            assert_eq!(net.peer_addr(h).ok(), peer, "{peer:?}");
            assert_eq!(net.poll(h) & (events::ERR | events::HUP), 0, "{peer:?}");
            assert_eq!(net.take_error(h), Ok(None), "{peer:?}");
        }
        w.net.leave();
        for h in [u, taker, copy] {
            w.net.release(h);
        }
    }
}

/// A snapshot whose records are refused loses the whole cell: whatever a
/// socket went through, what is saved of it is read back.
#[test]
fn every_state_of_a_socket_is_saved_readably() {
    let mut w = World::new();
    let (dgram, stream) = (Type::Dgram, Type::Stream);
    let mut all = vec![];
    for (family, ty) in [
        (Family::Inet, stream),
        (Family::Inet, dgram),
        (Family::Unix, stream),
    ] {
        let name = |k: u16| match family {
            Family::Inet => inet_at(k),
            Family::Unix => Addr::Unix {
                name: u64::from(k),
                path: b"/s".to_vec(),
            },
        };
        let base = if ty == dgram { 6000 } else { 5000 };
        all.push(("open", w.net.socket(family, ty).unwrap()));
        let bound = w.net.socket(family, ty).unwrap();
        w.net.bind(bound, &name(base)).unwrap();
        all.push(("bound", bound));
        let client = w.net.socket(family, ty).unwrap();
        if family == Family::Inet {
            let outside = w.net.socket(family, ty).unwrap();
            let here = Addr::Inet { ip: ME, port: base };
            w.net.bind(outside, &here).unwrap();
            all.push(("bound to the card", outside));
        }
        if ty == stream {
            let l = w.net.socket(family, ty).unwrap();
            w.net.bind(l, &name(base + 1)).unwrap();
            w.net.listen(l, 4).unwrap();
            let lost = w.net.socket(family, ty).unwrap();
            w.net.connect(lost, &name(base + 1)).unwrap();
            let end = w.net.accept(l).unwrap();
            w.net.send(lost, b"unread", None).unwrap();
            w.net.release(end);
            all.push(("reset", lost));
            all.push(("listening", l));
        }
        w.net.connect(client, &name(base + 1)).unwrap();
        all.push(("connected", client));
    }
    for (what, port, told) in [
        ("connected outside", 80, false),
        ("refused", 81, false),
        ("refused and told", 81, true),
    ] {
        let s = w.net.socket(Family::Inet, stream).unwrap();
        assert_eq!(w.net.connect(s, &peer_at(port)), Err(Error::InProgress));
        w.run(20);
        if told {
            assert_eq!(w.net.take_error(s), Ok(Some(Error::ConnRefused)));
        }
        all.push((what, s));
    }
    let last = w.net.socket(Family::Inet, stream).unwrap();
    assert_eq!(w.net.connect(last, &peer_at(80)), Err(Error::InProgress));
    all.push(("connecting", last));
    all.push(("inbox", w.net.inbox(1).unwrap()));
    for (what, h) in all {
        let kind = w.net.kind(h).unwrap();
        let record = w.net.export(h, 0).unwrap();
        // Read as it is in this boot; and again after another boot made
        // of it what it could.
        let mut later = Net::new();
        let (back, _) = later.import(&record, 0).unwrap();
        for r in [record, later.export(back, 0).unwrap()] {
            let mut bytes = Vec::new();
            encode_records(core::slice::from_ref(&r), &mut bytes);
            assert_eq!(decode_records(&bytes), Ok(vec![r]), "{what} {kind:?}");
        }
    }
}

fn inet_at(port: u16) -> Addr {
    Addr::Inet {
        ip: [127, 0, 0, 1],
        port,
    }
}
