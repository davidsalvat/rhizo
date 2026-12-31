//! The network card (design D2 and D5 of `add-virtio-net`): `smoltcp` on a
//! [`NetLink`] for every address outside the loopback network.
//!
//! A TCP connection to the outside is a `smoltcp` socket in state
//! [`State::Wire`]; a UDP socket that sent to the outside also has a
//! `smoltcp` socket on its port. [`Net::poll_wire`] moves frames between the
//! card and `smoltcp` and wakes the wait queues of the sockets on the wire.
//!
//! Address translation (design D6 of `add-cell-hierarchy`): a socket keeps
//! the port of its cell's loopback network, which `getsockname` shows with
//! the card's address, while its `smoltcp` socket takes a card port drawn
//! at random among the free ones ([`Net::card_port`]): no cell learns from
//! the ports it gets, or from `EADDRINUSE`, what other cells opened.

use super::*;
use alloc::vec;
use core::sync::atomic::{AtomicBool, Ordering};
use rhizo_hal::NetLink;
use smoltcp::iface::{Config as IfaceConfig, Interface, PollResult};
use smoltcp::iface::{SocketHandle, SocketSet, SocketStorage};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{AnySocket, Socket, dhcpv4, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{
    EthernetAddress, EthernetFrame, EthernetProtocol, HardwareAddress, IpAddress, IpCidr,
    IpEndpoint, IpProtocol, Ipv4Address, Ipv4Packet, TcpPacket,
};

/// Bytes of a TCP connection's buffers to and from the wire, each way.
pub(crate) const TCP_BUF: usize = 64 << 10;
/// Datagrams and bytes a UDP socket buffers to and from the wire.
const UDP_PACKETS: usize = 16;
const UDP_BYTES: usize = 64 << 10;
/// Kernel memory a socket on the card takes: its buffers both ways.
const CARD_BYTES: u64 = 2 * (UDP_BYTES + UDP_PACKETS * size_of::<udp::PacketMetadata>()) as u64;
const _: () = assert!(TCP_BUF <= UDP_BYTES && CARD_BYTES <= SOCKET_BYTES);
/// A connection that gets no answer gives up after this long (by default):
/// while it connects, or while bytes it sent wait for their
/// acknowledgment. An open connection with nothing to acknowledge waits for
/// its peer for as long as it takes (design D1 of `fix-tcp-long-wait`):
/// `smoltcp` would count its timeout from the peer's last segment even then.
const TIMEOUT: Duration = Duration::from_secs(20);
/// A closed connection whose peer does not close is aborted after this
/// long (as Linux's FIN_WAIT_2 timeout does).
const LINGER: Duration = Duration::from_secs(60);
/// How long the reset of a connection may wait for its peer's hardware
/// address, which the card may have to ask for again.
const RESET_WAIT: Duration = Duration::from_secs(2);
/// Card ports of connections that ended, kept from new ones: the last so
/// many.
const LEFT_PORTS: usize = 1024;
/// Card ports a connection tries before it waits for its peer (change
/// `try-another-port`).
const TRIES: u8 = 3;
/// Longest time the card goes unpolled while cells use it and nothing else
/// runs (design D4 of `add-virtio-net`).
const BUSY_NS: u64 = 20_000;
/// The same while its connections only wait for their peers to close.
const CLOSING_NS: u64 = 100_000_000;
/// Most connections still closing whose cells ended, in the whole kernel:
/// past it, the domain with the most of them loses its oldest.
pub(crate) const ORPHANS_MAX: usize = 256;
/// Most connections still closing in the whole kernel once it is short:
/// what a cell closes no longer counts in its memory limit but takes memory
/// still, then at most 2 MiB of the kernel's own reserve.
pub(crate) const CLOSING_SHORT: usize = 16;
/// Most connections still closing that go at once then, 8 MiB: the sockets'
/// lock is let go before more do.
pub(crate) const TRIMMED: usize = 64;
/// Sockets the card's table grows by doubling to; the next growth is to
/// [`PLACES_MAX`], the last. `smoltcp` looks for a free place from the
/// first for each socket moved to a larger table, so moving `n` looks at
/// `n * n / 2`, with the sockets' lock held.
const PLACES_DOUBLED: usize = 128;
/// Most sockets on the card: the cells', the connections of ended cells,
/// DHCP's.
const PLACES_MAX: usize = SOCKETS_MAX + ORPHANS_MAX + 1;
/// Domains told apart when closing connections give way.
const DOMAINS_SEEN: usize = 256;
/// Whether more than [`CLOSING_SHORT`] connections are closing, for whoever
/// needs memory: the kernel has one [`Net`], and asks on every socket call.
pub static MANY_CLOSING: AtomicBool = AtomicBool::new(false);
/// Frames one [`Net::poll_wire`] takes from the card at most: a ring of the
/// virtio-net driver (`rhizo_virtio::QUEUE_SIZE`). Without it a flood from
/// the network kept the polling CPU in `smoltcp` for as long as it lasted
/// (finding S22 of `docs/security.md`).
pub(crate) const POLL_FRAMES: usize = 64;

/// How the card gets its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireConfig {
    /// DHCPv4.
    Dhcp,
    /// A static address, its prefix length and the gateway.
    Static {
        addr: [u8; 4],
        prefix: u8,
        gateway: Option<[u8; 4]>,
    },
}

/// `smoltcp` on the card.
pub(crate) struct Wire {
    iface: Interface,
    sockets: SocketSet<'static>,
    /// Sockets `sockets` holds without taking memory for one more.
    places: usize,
    dhcp: Option<SocketHandle>,
    addr: Option<[u8; 4]>,
    /// Times the address was set or lost.
    moves: u64,
    /// The first and last address of the card's network.
    lan: Option<(u32, u32)>,
    /// The host as the guest sees it: the gateway and the name servers
    /// (always in the deny floor, design D7 of `add-cell-hierarchy`).
    gateway: Option<[u8; 4]>,
    dns: [Option<[u8; 4]>; 3],
    /// Connections closed by the cells, oldest first, dropped from
    /// `smoltcp` once done.
    closing: Vec<Closing>,
    /// The ports of the last connections that ended, in a ring, 0 where
    /// there is none, and where the next goes. Their peers may keep them
    /// still, for a while once closed, or open if they were not told: one
    /// would take a new connection from the same port for the old one, and
    /// leave it without the answer it waits for.
    left: (Vec<u16>, usize),
    /// [`TIMEOUT`], or shorter in tests.
    timeout: Duration,
    /// Connections started since the last poll: their timeouts run from the
    /// next one.
    started: bool,
    /// When the first of the connections still opening is given up.
    opens_by: Option<Instant>,
    /// The address and port whose frames are counted, and those the last
    /// poll took or sent: that peer's, and all.
    counted: Option<([u8; 4], u16)>,
    frames: [u32; 2],
}

/// Keeps `port` from new connections, in place of the oldest kept.
fn leave(left: &mut (Vec<u16>, usize), port: u16) {
    left.0[left.1] = port;
    left.1 = (left.1 + 1) % LEFT_PORTS;
}

/// A connection the cells are done with.
struct Closing {
    handle: SocketHandle,
    /// Its card port, 0 if its peer had reset it: `smoltcp` forgets it as
    /// the connection ends.
    port: u16,
    /// When it is aborted (a peer that never closes its side).
    give_up: Option<Instant>,
    /// The network it was of, and the domain that opened it.
    net: u32,
    domain: u32,
    /// Its cell ended or was suspended: no quota counts it any more,
    /// [`ORPHANS_MAX`] does.
    orphan: bool,
}

impl Closing {
    fn new(handle: SocketHandle, port: u16, net: u32, domain: u32) -> Self {
        Self {
            handle,
            port,
            give_up: None,
            net,
            domain,
            orphan: false,
        }
    }
}

impl core::fmt::Debug for Wire {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Wire")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

/// The card as `smoltcp` sees it, handing over at most [`POLL_FRAMES`].
pub(crate) struct Phy<'a> {
    link: &'a mut dyn NetLink,
    frame: Vec<u8>,
    left: usize,
    /// The resets `smoltcp` answers received segments with, noted while a
    /// connection is opening.
    resets: Option<Vec<Reset>>,
    counts: Counts,
}

/// Frames counted while a peer's are ([`Net::count_frames`]): that peer's,
/// and all.
#[derive(Default)]
pub(crate) struct Counts {
    of: Option<([u8; 4], u16)>,
    frames: [u32; 2],
}

impl Counts {
    /// Counts `frame`, whose peer is at `peer` in an IPv4 header (its source
    /// if it was received) and at `port` in the ports after it.
    fn see(&mut self, frame: &[u8], peer: usize, port: usize) {
        if self.of.is_none() {
            return;
        }
        let ours = tcp_end(frame, peer, port) == self.of;
        self.frames = [self.frames[0] + u32::from(ours), self.frames[1] + 1];
    }
}

/// The address at `ip` in the IPv4 header of `frame`, and the port at `port`
/// in its TCP header.
fn tcp_end(frame: &[u8], ip: usize, port: usize) -> Option<([u8; 4], u16)> {
    let packet = frame.get(14..)?;
    if *packet.get(9)? != 6 {
        return None;
    }
    let port = usize::from(packet[0] & 15) * 4 + port;
    let addr = packet.get(ip..ip + 4)?.try_into().ok()?;
    let port = packet.get(port..port + 2)?.try_into().ok()?;
    Some((addr, u16::from_be_bytes(port)))
}

/// A TCP reset we sent: from our port, to an address and port.
type Reset = (u16, [u8; 4], u16);

impl<'a> Phy<'a> {
    pub(crate) fn new(link: &'a mut dyn NetLink) -> Self {
        Self {
            link,
            frame: Vec::new(),
            left: POLL_FRAMES,
            resets: None,
            counts: Counts::default(),
        }
    }
}

/// The one place that tells the card, for all that uses it: nothing sends or
/// takes a frame but through this.
impl Drop for Phy<'_> {
    fn drop(&mut self) {
        self.link.flush();
    }
}

pub(crate) struct Rx<'a>(&'a [u8]);
/// With where to note a reset, if the frame answers one received.
pub(crate) struct Tx<'a>(
    &'a mut dyn NetLink,
    Option<&'a mut Vec<Reset>>,
    &'a mut Counts,
);

impl RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}

/// What `frame`, one of ours, resets, if it does.
fn reset_in(frame: &[u8]) -> Option<Reset> {
    let ip = EthernetFrame::new_checked(frame).ok()?;
    if ip.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(ip.payload()).ok()?;
    if ip.next_header() != IpProtocol::Tcp {
        return None;
    }
    let tcp = TcpPacket::new_checked(ip.payload()).ok()?;
    tcp.rst()
        .then(|| (tcp.src_port(), ip.dst_addr().octets(), tcp.dst_port()))
}

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0u8; len];
        let r = f(&mut frame);
        self.0.send(&frame);
        self.2.see(&frame, 16, 2);
        if let Some(resets) = self.1 {
            resets.extend(reset_in(&frame));
        }
        r
    }
}

impl Device for Phy<'_> {
    type RxToken<'b>
        = Rx<'b>
    where
        Self: 'b;
    type TxToken<'b>
        = Tx<'b>
    where
        Self: 'b;

    fn receive(&mut self, _: Instant) -> Option<(Rx<'_>, Tx<'_>)> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let frame = &mut self.frame;
        frame.clear();
        if !self.link.recv(&mut |f| frame.extend_from_slice(f)) {
            return None;
        }
        self.counts.see(&self.frame, 12, 0);
        let answer = Tx(&mut *self.link, self.resets.as_mut(), &mut self.counts);
        Some((Rx(&self.frame), answer))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(&mut *self.link, None, &mut self.counts))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps
    }
}

/// `n` times `value`, if there is memory for them.
fn filled<T: Clone>(value: T, n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
    v.resize(n, value);
    Ok(v)
}

fn instant(now_ns: u64) -> Instant {
    Instant::from_micros((now_ns / 1000) as i64)
}

fn v4(ip: [u8; 4]) -> Ipv4Address {
    Ipv4Address::new(ip[0], ip[1], ip[2], ip[3])
}

fn endpoint(e: IpEndpoint) -> Addr {
    let IpAddress::Ipv4(ip) = e.addr;
    Addr::Inet {
        ip: ip.octets(),
        port: e.port,
    }
}

/// What a TCP connection to the outside is, as its socket's calls see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    Connecting,
    /// Established or past it (closing in some direction).
    Open,
    /// Closed without the cell closing it: refused, reset or timed out.
    Failed,
}

impl Wire {
    pub(crate) fn tcp(&mut self, handle: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut::<tcp::Socket>(handle)
    }

    /// Whether the host hears what is sent to `ip`: the gateway, a name
    /// server, a multicast group, or the broadcast address, everyone's or
    /// the card's network's; or it is the card's own address.
    pub(crate) fn is_host(&self, ip: [u8; 4]) -> bool {
        self.gateway == Some(ip)
            || self.dns.contains(&Some(ip))
            || ip == [255; 4]
            || (224..240).contains(&ip[0])
            || self.addr == Some(ip)
            || self
                .lan
                .is_some_and(|(_, last)| last == u32::from_be_bytes(ip))
    }

    /// Whether `ip` is on the card's own network.
    pub(crate) fn on_lan(&self, ip: [u8; 4]) -> bool {
        self.lan
            .is_some_and(|(first, last)| (first..=last).contains(&u32::from_be_bytes(ip)))
    }

    /// Drops `n` of the closing connections `of` picks, buffers and all,
    /// each of the domain with the most of them then, among some
    /// [`DOMAINS_SEEN`] domains: the oldest whose peer has all it was sent
    /// and only has to close its own side, or else the oldest. The peer is
    /// reset when it next sends. Three passes over `closing`, and no memory:
    /// it is called when there is none.
    fn drop_closing(&mut self, of: impl Fn(&Closing) -> bool, n: usize) {
        use tcp::State::{Closed, FinWait2, TimeWait};
        // For each domain, how many it has and how many of them go, where
        // its number leads or in the next free place near; one that finds
        // none waits for the others to give way first.
        let mut held = [(0u32, 0usize, 0usize); DOMAINS_SEEN];
        let place = |held: &[(u32, usize, usize)], domain: u32| {
            (0..8)
                .map(|i| (domain as usize + i) % DOMAINS_SEEN)
                .find(|&i| held[i].1 == 0 || held[i].0 == domain)
        };
        for c in self.closing.iter().filter(|c| of(c)) {
            if let Some(i) = place(&held, c.domain) {
                held[i] = (c.domain, held[i].1 + 1, 0);
            }
        }
        for _ in 0..n {
            if let Some((_, has, go)) = held.iter_mut().max_by_key(|(_, has, go)| has - go)
                && *has > *go
            {
                *go += 1;
            }
        }
        for only_sent in [true, false] {
            let (sockets, left) = (&mut self.sockets, &mut self.left);
            self.closing.retain(|c| {
                if !of(c) {
                    return true;
                }
                let Some((_, _, go)) = place(&held, c.domain).map(|i| &mut held[i]) else {
                    return true;
                };
                let state = sockets.get::<tcp::Socket>(c.handle).state();
                let sent = matches!(state, Closed | FinWait2 | TimeWait);
                if *go == 0 || (only_sent && !sent) {
                    return true;
                }
                *go -= 1;
                sockets.remove(c.handle);
                leave(left, c.port);
                false
            });
        }
        self.note_closing();
    }

    /// Keeps at most `most` of the closing connections `of` picks.
    fn keep_closing(&mut self, of: impl Fn(&Closing) -> bool, most: usize) {
        while let n @ 1.. = {
            let picked = self.closing.iter().filter(|c| of(c)).count();
            picked.saturating_sub(most)
        } {
            self.drop_closing(&of, n);
        }
    }

    /// Keeps [`MANY_CLOSING`], after a change to `closing`.
    fn note_closing(&self) {
        MANY_CLOSING.store(self.closing.len() > CLOSING_SHORT, Ordering::Relaxed);
    }

    /// How many sockets `sockets` should have places for before one more is
    /// added, if it has no place left.
    fn more_places(&self) -> Option<usize> {
        let n = self.sockets.iter().count();
        (n >= self.places).then_some(match n {
            0..PLACES_DOUBLED => (2 * n).max(8),
            _ => PLACES_MAX.max(n + 1),
        })
    }

    /// Adds `socket`: its place is made here, since `smoltcp` would make it
    /// with memory it cannot be refused.
    fn add(&mut self, socket: impl AnySocket<'static>) -> Result<SocketHandle> {
        if let Some(places) = self.more_places() {
            let mut storage: Vec<SocketStorage<'static>> = Vec::new();
            let made = storage.try_reserve_exact(places);
            made.map_err(|_| Error::NoMemory)?;
            let mut sockets = SocketSet::new(storage);
            // All its places are taken, so each socket keeps its handle.
            let mut taken = Vec::new();
            let made = taken.try_reserve_exact(self.places);
            made.map_err(|_| Error::NoMemory)?;
            taken.extend(self.sockets.iter().map(|(h, _)| h));
            for h in taken {
                sockets.add(self.sockets.remove(h));
            }
            (self.sockets, self.places) = (sockets, places);
        }
        Ok(self.sockets.add(socket))
    }

    fn set_address(&mut self, cidr: Option<([u8; 4], u8)>, gateway: Option<[u8; 4]>) {
        self.iface.update_ip_addrs(|addrs| {
            addrs.clear();
            if let Some((ip, prefix)) = cidr {
                let _ = addrs.push(IpCidr::new(IpAddress::Ipv4(v4(ip)), prefix));
            }
        });
        self.iface.routes_mut().remove_default_ipv4_route();
        if let Some(gw) = gateway {
            let _ = self.iface.routes_mut().add_default_ipv4_route(v4(gw));
        }
        self.addr = cidr.map(|(ip, _)| ip);
        self.moves += 1;
        self.lan = cidr.map(|(ip, prefix)| {
            let hosts = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
            let ip = u32::from_be_bytes(ip);
            (ip & !hosts, ip | hosts)
        });
        self.gateway = gateway;
    }
}

impl Net {
    /// Puts the card behind `link` on the network, with an address as
    /// `config` says. `seed` makes `smoltcp`'s sequence numbers differ
    /// between boots (the caller's randomness, never read here).
    pub fn attach(&mut self, link: &mut dyn NetLink, config: WireConfig, now_ns: u64, seed: u64) {
        let mut iface_config =
            IfaceConfig::new(HardwareAddress::Ethernet(EthernetAddress(link.mac())));
        iface_config.random_seed = seed;
        let mut phy = Phy::new(link);
        let iface = Interface::new(iface_config, &mut phy, instant(now_ns));
        let mut wire = Wire {
            iface,
            sockets: SocketSet::new(Vec::new()),
            dhcp: None,
            addr: None,
            moves: 0,
            lan: None,
            gateway: None,
            dns: [None; 3],
            places: 0,
            closing: Vec::new(),
            left: (vec![0; LEFT_PORTS], 0),
            timeout: TIMEOUT,
            started: false,
            opens_by: None,
            counted: None,
            frames: [0; 2],
        };
        match config {
            WireConfig::Dhcp => wire.dhcp = Some(wire.sockets.add(dhcpv4::Socket::new())),
            WireConfig::Static {
                addr,
                prefix,
                gateway,
            } => wire.set_address(Some((addr, prefix)), gateway),
        }
        self.wire = Some(wire);
    }

    /// Sets how long connections started or written to from now on wait
    /// for an answer before they give up ([`TIMEOUT`] by default): in-kernel
    /// tests shorten it to outlast it quickly (design D3 of
    /// `fix-tcp-long-wait`).
    pub fn set_wire_timeout(&mut self, ns: u64) {
        if let Some(wire) = self.wire.as_mut() {
            wire.timeout = Duration::from_micros(ns / 1000);
        }
    }

    /// The card's address, once it has one.
    pub fn wire_addr(&self) -> Option<[u8; 4]> {
        self.wire.as_ref().and_then(|w| w.addr)
    }

    /// Whether the card still waits for an address: it asked for one, or
    /// lost the one it had.
    pub fn wire_waits(&self) -> bool {
        self.wire.as_ref().is_some_and(|w| w.addr.is_none())
    }

    /// Times the card's address was set or lost: a connection made before
    /// the last one may be reset, even if the card has its address again.
    pub fn wire_moves(&self) -> u64 {
        self.wire.as_ref().map_or(0, |w| w.moves)
    }

    /// Loses the card's lease at the next poll, which asks for another
    /// (in-kernel tests); `false` if its address is not from a lease.
    pub fn lose_lease(&mut self) -> bool {
        let Some(wire) = self.wire.as_mut() else {
            return false;
        };
        let Some(h) = wire.dhcp else { return false };
        wire.sockets.get_mut::<dhcpv4::Socket>(h).reset();
        true
    }

    /// Whether cells have sockets on the wire (the card should then be
    /// polled often, design D4).
    pub fn wire_busy(&self) -> bool {
        self.wire_sockets() > 0
    }

    /// Longest time, in nanoseconds, the card may go unpolled while nothing
    /// else runs; `None` without sockets on it. Connections that only wait
    /// for their peer to close too, which it may never do, have nobody
    /// waiting for them: they are polled seldom.
    pub fn wire_rest(&self) -> Option<u64> {
        let w = self.wire.as_ref().filter(|_| self.wire_busy())?;
        let sent = |c: &Closing| w.sockets.get::<tcp::Socket>(c.handle).send_queue() == 0;
        let quiet = w.closing.len() == self.wire_sockets() && w.closing.iter().all(sent);
        Some(if quiet { CLOSING_NS } else { BUSY_NS })
    }

    /// The sockets and connections the card has, those still closing too.
    pub fn wire_sockets(&self) -> usize {
        let sockets = |w: &Wire| w.sockets.iter().count() - usize::from(w.dhcp.is_some());
        self.wire.as_ref().map_or(0, sockets)
    }

    /// The card's TCP connections open in both directions.
    pub fn wire_connected(&self) -> usize {
        let open =
            |s: &Socket<'_>| matches!(s, Socket::Tcp(s) if s.state() == tcp::State::Established);
        let count = |w: &Wire| w.sockets.iter().filter(|(_, s)| open(s)).count();
        self.wire.as_ref().map_or(0, count)
    }

    /// Gives up the connections nobody answered for the timeout, which runs
    /// from the first poll at or after their start. `smoltcp`'s own does
    /// not say why it closed a connection, nor, when no machine has the
    /// address, that it did: their cells would wait for ever.
    fn give_up_opening(&mut self, now: Instant) {
        let Some(wire) = self.wire.as_mut() else {
            return;
        };
        (wire.started, wire.opens_by) = (false, None);
        for s in self.sockets.iter_mut().flatten() {
            let State::Wire {
                handle,
                until,
                timed_out,
                ..
            } = &mut s.state
            else {
                continue;
            };
            let socket = wire.sockets.get_mut::<tcp::Socket>(*handle);
            if !matches!(
                socket.state(),
                tcp::State::SynSent | tcp::State::SynReceived
            ) {
                continue;
            }
            let by = *until.get_or_insert(now + wire.timeout);
            if now >= by {
                socket.abort();
                *timed_out = true;
                self.changes += 1;
                self.woken.append(&mut s.waiters);
            } else {
                wire.opens_by = Some(wire.opens_by.map_or(by, |b| b.min(by)));
            }
        }
    }

    /// Counts the frames to and from TCP port `at` from now on: in
    /// [`frames`](Self::frames), those of each poll.
    pub fn count_frames(&mut self, at: ([u8; 4], u16)) {
        if let Some(wire) = self.wire.as_mut() {
            wire.counted = Some(at);
        }
    }

    /// The frames the last poll took from the card and gave it: those of the
    /// peer [`count_frames`](Self::count_frames) names, and all.
    pub fn frames(&self) -> [u32; 2] {
        self.wire.as_ref().map_or([0; 2], |w| w.frames)
    }

    /// Moves frames between the card and `smoltcp` (at most
    /// [`POLL_FRAMES`] received), runs its timers and counts what changed.
    /// Returns when it wants to run again (nanoseconds from now; 0 when it
    /// took all it may and more may wait), if it knows.
    pub fn poll_wire(&mut self, link: &mut dyn NetLink, now_ns: u64) -> Option<u64> {
        self.wire.as_ref()?;
        let starved = self.refill(now_ns);
        let wire = self.wire.as_mut()?;
        let now = instant(now_ns);
        if wire.started || wire.opens_by.is_some_and(|by| now >= by) {
            self.give_up_opening(now);
        }
        let wire = self.wire.as_mut()?;
        let mut phy = Phy::new(link);
        phy.resets = wire.opens_by.map(|_| Vec::new());
        phy.counts.of = wire.counted;
        let changed = wire.iface.poll(now, &mut phy, &mut wire.sockets);
        let more = phy.left == 0;
        let resets = phy.resets.take();
        wire.frames = phy.counts.frames;
        drop(phy);
        if changed == PollResult::SocketStateChanged {
            self.changes += 1;
            // Every socket on the wire may have changed; connections that
            // opened are marked, so a later close is a reset, not a refusal,
            // and those with nothing left to acknowledge stop timing out.
            for s in self.sockets.iter_mut().flatten() {
                if matches!(s.state, State::Wire { .. }) || s.udp.is_some() {
                    self.woken.append(&mut s.waiters);
                }
                if let State::Wire {
                    handle, ever_open, ..
                } = &mut s.state
                {
                    let socket = wire.sockets.get_mut::<tcp::Socket>(*handle);
                    let state = socket.state();
                    let open = !matches!(
                        state,
                        tcp::State::SynSent | tcp::State::SynReceived | tcp::State::Closed
                    );
                    *ever_open |= open;
                    if open && socket.send_queue() == 0 {
                        socket.set_timeout(None);
                    }
                }
            }
        }
        if let Some(h) = wire.dhcp {
            let lease = match wire.sockets.get_mut::<dhcpv4::Socket>(h).poll() {
                Some(dhcpv4::Event::Configured(c)) => {
                    wire.dns = [None; 3];
                    for (d, s) in wire.dns.iter_mut().zip(&c.dns_servers) {
                        *d = Some(s.octets());
                    }
                    Some(Some((
                        c.address.address().octets(),
                        c.address.prefix_len(),
                        c.router,
                    )))
                }
                Some(dhcpv4::Event::Deconfigured) => Some(None),
                None => None,
            };
            match lease {
                Some(Some((ip, prefix, router))) => {
                    wire.set_address(Some((ip, prefix)), router.map(|r| r.octets()));
                    self.changes += 1;
                    self.reset_moved();
                    // Its network, gateway and name servers are in the floor.
                    self.enforce(None);
                }
                Some(None) => {
                    wire.set_address(None, None);
                    wire.dns = [None; 3];
                    self.changes += 1;
                    self.reset_moved();
                }
                None => {}
            }
        }
        // Datagrams from sources their socket does not take are
        // dropped as they arrive, so they never show as readable.
        if changed == PollResult::SocketStateChanged && self.has_policies() {
            for h in 0..self.sockets.len() as Handle {
                self.drop_denied(h);
            }
        }
        let wire = self.wire.as_mut()?;
        let Wire {
            sockets,
            closing,
            left,
            ..
        } = wire;
        closing.retain_mut(|c| {
            let give_up = c.give_up.get_or_insert(now + LINGER);
            let socket = sockets.get_mut::<tcp::Socket>(c.handle);
            let done = match socket.state() {
                tcp::State::TimeWait => true,
                // Its peer is known until it was told.
                tcp::State::Closed => {
                    *give_up = (*give_up).min(now + RESET_WAIT);
                    socket.remote_endpoint().is_none() || now >= *give_up
                }
                _ => {
                    if now >= *give_up {
                        socket.abort();
                        *give_up = now + RESET_WAIT;
                    }
                    false
                }
            };
            if done {
                sockets.remove(c.handle);
                leave(left, c.port);
            }
            !done
        });
        wire.note_closing();
        for reset in resets.into_iter().flatten() {
            self.another_port(reset);
        }
        let wire = self.wire.as_mut()?;
        if more {
            return Some(0);
        }
        let delay = wire
            .iface
            .poll_delay(now, &wire.sockets)
            .map(|d| d.total_micros() * 1000);
        // A starved bucket is looked at again when it has a frame, and a
        // connection still opening when it is given up.
        let opens = wire.opens_by.map(|by| (by - now).total_micros() * 1000);
        [delay, starved, opens].into_iter().flatten().min()
    }

    /// Starts the connection we just reset while it was opening again, from
    /// another card port: the reset answered an acknowledgement of nothing
    /// we sent, so its peer has a connection from that port still (of a
    /// boot before, or of another machine behind one address).
    #[cold]
    fn another_port(&mut self, (card, ip, port): Reset) {
        let to = Some(Addr::Inet { ip, port });
        let found = self.sockets.iter().position(|s| {
            s.as_ref()
                .is_some_and(|s| s.card == card && s.ty == Type::Stream && s.remote == to)
        });
        let Some(h) = found else { return };
        let net = self.sockets[h].as_ref().map_or(0, |s| s.net);
        let (Some(mine), true) = (self.wire_addr(), self.allows(net, Proto::Tcp, ip, port)) else {
            return;
        };
        let Ok(next) = self.card_port() else { return };
        let (Some(wire), Some(s)) = (self.wire.as_mut(), self.sockets[h].as_mut()) else {
            return;
        };
        let State::Wire { handle, ports, .. } = &mut s.state else {
            return;
        };
        let socket = wire.sockets.get_mut::<tcp::Socket>(*handle);
        if socket.state() != tcp::State::SynSent || *ports >= TRIES {
            return;
        }
        // The same socket: its buffers, options and deadline stay.
        socket.abort();
        let started = socket.connect(wire.iface.context(), (v4(ip), port), (v4(mine), next));
        debug_assert!(started.is_ok(), "{started:?}");
        *ports += 1;
        s.card = next;
        leave(&mut wire.left, card);
    }

    /// Turns Nagle's algorithm off (`no_delay`) or on for wire socket `handle`.
    pub(crate) fn wire_no_delay(&mut self, handle: SocketHandle, no_delay: bool) {
        if let Some(wire) = self.wire.as_mut() {
            wire.sockets
                .get_mut::<tcp::Socket>(handle)
                .set_nagle_enabled(!no_delay);
        }
    }

    /// A free port of the card, drawn at random (design D6): the card has
    /// 28,232 and the kernel at most [`SOCKETS_MAX`] sockets plus those
    /// still closing, so a few draws find one; a draw that finds it taken
    /// is drawn again, unseen.
    pub(crate) fn card_port(&mut self) -> Result<u16> {
        let span = u64::from(EPHEMERAL.end() - EPHEMERAL.start()) + 1;
        for _ in 0..64 {
            // A domain of its own under the secret, apart from parked keys.
            let draw = siphash24(self.secret, (1 << 63) | self.card_draws);
            self.card_draws += 1;
            let port = EPHEMERAL.start() + (draw % span) as u16;
            let closing = self.wire.as_ref().is_some_and(|w| {
                w.closing.iter().any(|c| c.port == port) || w.left.0.contains(&port)
            });
            if !closing && self.sockets.iter().flatten().all(|s| s.card != port) {
                return Ok(port);
            }
        }
        Err(Error::AddrInUse)
    }

    /// Starts a TCP connection from `h` to `ip:port` outside: `InProgress`.
    pub(crate) fn wire_connect(&mut self, h: Handle, ip: [u8; 4], port: u16) -> Result<()> {
        let Some(mine) = self.wire_addr() else {
            return Err(Error::NetUnreach);
        };
        let (local, unbound) = match self.get(h)?.local {
            Some(Addr::Inet { ip, port }) => (port, ip == ANY),
            _ => (self.ephemeral(h, Type::Stream)?, true),
        };
        let card = self.card_port()?;
        let domain = self.caller.map_or(0, |c| c.domain);
        let wire = self.wire.as_mut().ok_or(Error::NetUnreach)?;
        // Room for every open connection among those closing, this one too:
        // closing, which cannot fail, takes no memory.
        let open = wire.sockets.iter().count() - wire.closing.len();
        let room = wire.closing.try_reserve(open + 1);
        room.map_err(|_| Error::NoMemory)?;
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(filled(0u8, TCP_BUF)?),
            tcp::SocketBuffer::new(filled(0u8, TCP_BUF)?),
        );
        socket.set_timeout(Some(wire.timeout));
        let opts = self.sockets[h as usize]
            .as_ref()
            .map(|s| s.opts)
            .unwrap_or_default();
        socket.set_nagle_enabled(!opts.no_delay);
        if socket
            .connect(wire.iface.context(), (v4(ip), port), (v4(mine), card))
            .is_err()
        {
            return Err(Error::Invalid);
        }
        let handle = wire.add(socket)?;
        let s = self.get_mut(h)?;
        s.local = Some(Addr::Inet {
            ip: mine,
            port: local,
        });
        s.remote = Some(Addr::Inet { ip, port });
        s.card = card;
        s.state = State::Wire {
            handle,
            ever_open: false,
            until: None,
            timed_out: false,
            ports: 1,
            report: true,
            domain,
        };
        (s.refused, s.unbound) = (None, unbound);
        if let Some(wire) = self.wire.as_mut() {
            wire.started = true;
        }
        self.touch(h);
        Err(Error::InProgress)
    }

    /// The kernel memory the card would take for `h` to connect or send to
    /// `to` (where it is connected if none): 0 if it has it already or stays
    /// on loopback.
    pub fn card_bytes(&self, h: Handle, to: Option<&Addr>) -> u64 {
        let (Ok(s), Some(wire)) = (self.get(h), self.wire.as_ref()) else {
            return 0;
        };
        let made = match s.ty {
            Type::Dgram => s.udp.is_some(),
            _ => !matches!(s.state, State::Open),
        };
        match to.or(s.remote.as_ref()) {
            Some(&Addr::Inet { ip, .. }) if !made && ip != ANY && !is_loopback(ip) => {
                let places = wire.more_places().unwrap_or(0);
                CARD_BYTES + (places * size_of::<SocketStorage<'_>>()) as u64
            }
            _ => 0,
        }
    }

    /// Where TCP connection `handle` stands.
    pub(crate) fn wire_progress(&self, handle: SocketHandle) -> Progress {
        let Some(wire) = self.wire.as_ref() else {
            return Progress::Failed;
        };
        let s = wire.sockets.get::<tcp::Socket>(handle);
        match s.state() {
            tcp::State::SynSent | tcp::State::SynReceived => Progress::Connecting,
            // What came before the end is still read.
            tcp::State::Closed if s.can_recv() => Progress::Open,
            tcp::State::Closed | tcp::State::Listen => Progress::Failed,
            _ => Progress::Open,
        }
    }

    /// Sends what fits of `data` on connection `handle`.
    pub(crate) fn wire_send(&mut self, handle: SocketHandle, data: &[u8]) -> Result<usize> {
        let wire = self.wire.as_mut().ok_or(Error::Pipe)?;
        let timeout = wire.timeout;
        let s = wire.tcp(handle);
        if !s.may_send() {
            return Err(Error::Pipe);
        }
        if !s.can_send() {
            return Err(Error::Again);
        }
        // Until these bytes are acknowledged, a silent peer is given up.
        s.set_timeout(Some(timeout));
        s.send_slice(data).map_err(|_| Error::Pipe)
    }

    /// Hands `take` up to `len` received bytes of connection `handle`.
    pub(crate) fn wire_recv(
        &mut self,
        handle: SocketHandle,
        len: usize,
        peek: bool,
        take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<usize> {
        let wire = self.wire.as_mut().ok_or(Error::NotConn)?;
        let s = wire.tcp(handle);
        if !s.can_recv() {
            return if s.may_recv() {
                Err(Error::Again)
            } else {
                Ok(0)
            };
        }
        if peek {
            let data = s.peek(len).map_err(|_| Error::NotConn)?;
            return Ok(if take(data) { data.len() } else { 0 });
        }
        // The buffer is a ring: its bytes come in at most two pieces.
        let mut done = 0;
        for _ in 0..2 {
            if done == len || !s.can_recv() {
                break;
            }
            let got = s
                .recv(|buf| {
                    let n = buf.len().min(len - done);
                    let n = if take(&buf[..n]) { n } else { 0 };
                    (n, n)
                })
                .map_err(|_| Error::NotConn)?;
            if got == 0 {
                break;
            }
            done += got;
        }
        Ok(done)
    }

    /// The `poll` events of connection `handle`.
    pub(crate) fn wire_poll(&self, handle: SocketHandle) -> u32 {
        let Some(wire) = self.wire.as_ref() else {
            return ERR | HUP;
        };
        let s = wire.sockets.get::<tcp::Socket>(handle);
        let mut ev = 0;
        if s.can_recv() || !s.may_recv() {
            ev |= IN;
        }
        if !s.may_recv() {
            ev |= RDHUP;
        }
        if s.can_send() {
            ev |= OUT;
        }
        if !s.may_recv() && !s.may_send() {
            ev |= HUP;
        }
        ev
    }

    /// Sends a FIN on connection `handle` (`shutdown` for writing).
    pub(crate) fn wire_shutdown(&mut self, handle: SocketHandle) {
        if let Some(wire) = self.wire.as_mut() {
            wire.tcp(handle).close();
        }
    }

    /// Connection `handle` is no longer allowed: reset (RST), then left to
    /// `smoltcp`'s closing ones.
    pub(crate) fn wire_abort(&mut self, handle: SocketHandle, net: u32, domain: u32) {
        if let Some(wire) = self.wire.as_mut() {
            let s = wire.tcp(handle);
            let port = s.local_endpoint().map_or(0, |e| e.port);
            s.abort();
            wire.closing.push(Closing::new(handle, port, net, domain));
            wire.note_closing();
        }
    }

    /// Resets socket `h`, on connection `handle`, and tells its waiters.
    pub(crate) fn wire_reset(&mut self, h: Handle, handle: SocketHandle, net: u32, domain: u32) {
        self.wire_abort(handle, net, domain);
        if let Ok(s) = self.get_mut(h) {
            s.state = State::Reset { pending: true };
            s.refused = None;
            s.eof = true;
        }
        self.touch(h);
    }

    /// Resets the connections made from an address the card no longer has:
    /// `smoltcp` would close them at its next poll and tell nobody, and who
    /// waits on them would wait for ever.
    fn reset_moved(&mut self) {
        let addr = self.wire_addr().map(|ip| IpAddress::Ipv4(v4(ip)));
        for h in 0..self.sockets.len() as Handle {
            let (Ok(s), Some(wire)) = (self.get(h), self.wire.as_ref()) else {
                continue;
            };
            let State::Wire { handle, domain, .. } = s.state else {
                continue;
            };
            let from = wire.sockets.get::<tcp::Socket>(handle).local_endpoint();
            if from.is_some_and(|e| Some(e.addr) != addr) {
                self.wire_reset(h, handle, s.net, domain);
            }
        }
    }

    /// Aborts the connections still closing that [`enforce`](Self::enforce)
    /// denies: what they had left to send is not sent. A cell that ended
    /// has no policy any more, so a change of the floor (`None`) holds its
    /// closing connections to the floor alone.
    pub(crate) fn deny_closing(&mut self, nets: Option<&[u32]>) {
        for at in 0..self.wire.as_ref().map_or(0, |w| w.closing.len()) {
            let Some(wire) = &self.wire else { return };
            let (of, handle) = (wire.closing[at].net, wire.closing[at].handle);
            let to = wire.sockets.get::<tcp::Socket>(handle).remote_endpoint();
            let Some(IpEndpoint { addr, port }) = to else {
                continue;
            };
            let IpAddress::Ipv4(ip) = addr;
            let denied = match nets {
                Some(nets) => {
                    nets.binary_search(&of).is_ok()
                        && !self.allows(of, Proto::Tcp, ip.octets(), port)
                }
                None => {
                    self.floored(of, Proto::Tcp, ip.octets(), port)
                        && !self.allows(of, Proto::Tcp, ip.octets(), port)
                }
            };
            if denied && let Some(wire) = &mut self.wire {
                wire.tcp(handle).abort();
            }
        }
    }

    /// The cells are done with connection `handle`: it closes, and leaves
    /// `smoltcp` once closed or after [`LINGER`].
    pub(crate) fn wire_close(&mut self, handle: SocketHandle, net: u32, domain: u32) {
        if let Some(wire) = self.wire.as_mut() {
            let s = wire.tcp(handle);
            let port = s.local_endpoint().map_or(0, |e| e.port);
            s.set_timeout(None);
            s.close();
            wire.closing.push(Closing::new(handle, port, net, domain));
            wire.note_closing();
        }
    }

    /// Keeps at most `left` of the calling cell's connections still closing:
    /// they count against its sockets, and give way to those it opens.
    pub fn limit_closing(&mut self, left: usize) {
        self.limit_closing_of(self.caller.map_or(0, |c| c.key), left);
    }

    /// [`limit_closing`](Self::limit_closing) for the cell of network `net`.
    pub fn limit_closing_of(&mut self, net: u32, left: usize) {
        if let Some(wire) = self.wire.as_mut().filter(|w| w.closing.len() > left) {
            wire.keep_closing(|c| !c.orphan && c.net == net, left);
        }
    }

    /// The cell of network `net` ended or was suspended: its connections
    /// still closing go on, so that its last bytes arrive, within
    /// [`ORPHANS_MAX`].
    pub fn wire_orphan(&mut self, net: u32) {
        let Some(wire) = self.wire.as_mut() else {
            return;
        };
        let mut left = false;
        for c in wire.closing.iter_mut().filter(|c| c.net == net) {
            (c.orphan, left) = (true, true);
        }
        if left {
            wire.keep_closing(|c| c.orphan, ORPHANS_MAX);
        }
    }

    /// The kernel is short of memory that cells were promised: up to
    /// [`TRIMMED`] connections still closing go, and [`CLOSING_SHORT`] stay.
    pub fn trim_closing(&mut self) {
        if let Some(wire) = self.wire.as_mut() {
            let over = wire.closing.len().saturating_sub(CLOSING_SHORT);
            wire.drop_closing(|_| true, over.min(TRIMMED));
        }
    }

    /// Sends a datagram from `h` to `ip:dport` outside, from its card port;
    /// dropped if `smoltcp` has no room, as UDP would.
    pub(crate) fn wire_send_to(
        &mut self,
        h: Handle,
        data: &[u8],
        ip: [u8; 4],
        dport: u16,
    ) -> Result<()> {
        let handle = self.wire_udp(h)?;
        let wire = self.wire.as_mut().ok_or(Error::NetUnreach)?;
        let _ = wire
            .sockets
            .get_mut::<udp::Socket>(handle)
            .send_slice(data, (v4(ip), dport));
        Ok(())
    }

    /// The `smoltcp` UDP socket of `h`, made the first time on a random
    /// card port: datagrams from outside reach `h` by that port.
    fn wire_udp(&mut self, h: Handle) -> Result<SocketHandle> {
        if self.wire_addr().is_none() {
            return Err(Error::NetUnreach);
        }
        if let Some(handle) = self.get(h)?.udp {
            return Ok(handle);
        }
        let port = self.card_port()?;
        let wire = self.wire.as_mut().ok_or(Error::NetUnreach)?;
        let buffer = || -> Result<_> {
            let packets = filled(udp::PacketMetadata::EMPTY, UDP_PACKETS)?;
            Ok(udp::PacketBuffer::new(packets, filled(0u8, UDP_BYTES)?))
        };
        let mut socket = udp::Socket::new(buffer()?, buffer()?);
        socket.bind(port).map_err(|_| Error::AddrInUse)?;
        let handle = wire.add(socket)?;
        let s = self.get_mut(h)?;
        s.udp = Some(handle);
        s.card = port;
        Ok(handle)
    }

    /// Drops the datagrams waiting on `h`'s card port whose source its
    /// network may not hear from (design D7: no command and control by
    /// UDP) or that is not the peer it is connected to, up to the first
    /// other.
    pub(crate) fn drop_denied(&mut self, h: Handle) {
        let Some((udp, net)) = self.get(h).ok().and_then(|s| Some((s.udp?, s.net))) else {
            return;
        };
        loop {
            let Some(wire) = self.wire.as_mut() else {
                return;
            };
            let Ok((_, meta)) = wire.sockets.get_mut::<udp::Socket>(udp).peek() else {
                return;
            };
            let (IpAddress::Ipv4(ip), port) = (meta.endpoint.addr, meta.endpoint.port);
            let from = endpoint(meta.endpoint);
            let peer = self.get(h).ok().and_then(|s| s.remote.as_ref());
            if peer.is_none_or(|only| *only == from)
                && self.allows(net, Proto::Udp, ip.octets(), port)
            {
                return;
            }
            if let Some(wire) = self.wire.as_mut() {
                let _ = wire.sockets.get_mut::<udp::Socket>(udp).recv();
            }
        }
    }

    /// The next datagram from the wire for UDP socket `handle`.
    pub(crate) fn wire_recv_from(
        &mut self,
        handle: SocketHandle,
        len: usize,
        peek: bool,
        take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Option<Received> {
        let wire = self.wire.as_mut()?;
        let s = wire.sockets.get_mut::<udp::Socket>(handle);
        let (data, meta) = if peek {
            let (data, meta) = s.peek().ok()?;
            (data, *meta)
        } else {
            s.recv().ok()?
        };
        let n = len.min(data.len());
        if !take(&data[..n]) {
            return Some(Received {
                len: 0,
                full: 0,
                from: None,
            });
        }
        Some(Received {
            len: n,
            full: data.len(),
            from: Some(endpoint(meta.endpoint)),
        })
    }

    /// Whether UDP socket `handle` has a datagram from the wire.
    pub(crate) fn wire_udp_ready(&self, handle: SocketHandle) -> bool {
        self.wire
            .as_ref()
            .is_some_and(|w| w.sockets.get::<udp::Socket>(handle).can_recv())
    }

    /// Whether connection `handle` has bytes received and not read.
    pub(crate) fn wire_can_recv(&self, handle: SocketHandle) -> bool {
        self.wire
            .as_ref()
            .is_some_and(|w| w.sockets.get::<tcp::Socket>(handle).can_recv())
    }

    /// Drops UDP socket `handle` from `smoltcp`.
    pub(crate) fn wire_drop(&mut self, handle: SocketHandle) {
        if let Some(wire) = self.wire.as_mut() {
            wire.sockets.remove(handle);
        }
    }
}
