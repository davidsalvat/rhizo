//! Connections to cells' published ports, for the host (protocol version
//! 15, change `publish-ports`): the requests `connect` and `bytes`, and what
//! goes back in the room the control kernel gives each cell (design D6).
//!
//! A connection's number is the identifier of its `connect`, given by the
//! host's server, which gives no other request that number while the
//! connection is open. The kernel does not rely on it: it refuses a
//! `connect` under a number in use, whose connection goes on untouched, and
//! 0, its own.

use super::{Body, Error, FRAMES, Outcome, Server, send};
use crate::cell::{Host, Inbound, Refusal};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_control::{End, Message, Piece};

/// A cell the control loop looks for something to send of, while cells run.
pub(super) enum Watched {
    /// Its output has watchers.
    Output(u32),
    /// Its ports have connections.
    Ports(u32),
}

impl Watched {
    pub(super) fn has_news(&self, host: &Host, inbound: &Inbound) -> bool {
        match *self {
            Self::Output(cell) => host.has_output(cell),
            Self::Ports(cell) => inbound.is_ready(cell),
        }
    }
}

impl Server {
    /// The cells with connections, to look at beside those watched.
    pub(super) fn with_ports(&self) -> Vec<Watched> {
        let cells = self.inbound.cells();
        cells.into_iter().map(Watched::Ports).collect()
    }

    /// Opens connection `number` to `port` of host cell `cell`.
    pub(super) fn connect(&mut self, number: u32, cell: u32, port: u16) -> Outcome {
        let failed = |why: &str| Err((Error::Failed, String::from(why)));
        if self.vsock.is_none() {
            return failed("published ports need the control channel over vsock");
        }
        if cell == u32::MAX {
            return failed(&self.probe_report());
        }
        if number == 0 {
            return Err((Error::Invalid, String::from("0 numbers no connection")));
        }
        let kernel = self.live(cell)?;
        match self.inbound.connect(&mut self.host, number, kernel, port) {
            Ok(()) => Ok(Body::None),
            Err(Refusal::NumberInUse) => Err((
                Error::Invalid,
                format!("connection {number} is open already"),
            )),
            Err(Refusal::NotRunning) => Err((Error::NotRunning, String::new())),
            Err(Refusal::NoRoom) => Err((
                Error::NoMemory,
                String::from("the cell has no room for a connection"),
            )),
            Err(Refusal::TooMany) => failed("too many connections are open"),
            Err(Refusal::Net(rhizo_net::Error::ConnRefused)) => {
                Err((Error::Failed, format!("nobody accepts on port {port}")))
            }
            Err(Refusal::Net(e)) => Err((Error::Failed, format!("port {port}: {e:?}"))),
        }
    }

    /// Takes `piece`, sent on connection `number`.
    pub(super) fn bytes(&mut self, number: u32, piece: &Piece) {
        if self.inbound.receive(&mut self.host, number, piece) {
            let reset = Piece {
                taken: 0, // counts no more
                end: End::Reset,
                data: Vec::new(),
            };
            send(number, &Message::Bytes(reset));
        }
    }

    /// Kernel cell `cell` ended, by itself (`whole`) or cut short, and with
    /// it its connections: the host is told as by a reply, not in the room
    /// for what cells send, since each connection ends once.
    pub(super) fn ports_ended(&mut self, cell: u32, whole: bool) {
        for (number, piece) in self.inbound.ended(&mut self.host, cell, whole) {
            send(number, &Message::Bytes(piece));
        }
    }

    /// Resets the connections host cell `id` still has.
    pub(super) fn cut_ports(&mut self, id: u32) {
        let cell = self.kernel_of(id);
        self.ports_ended(cell, false);
    }
}

/// Probe: what `flush` found of each cell with connections.
#[derive(Default)]
pub(super) struct Probe {
    since: u64,
    last: u64,
    turns: u64,
    /// Bytes queued for the host at each turn, and the most.
    queued: (u64, u64),
    /// Kernel cells `flush` sent of in this turn, in order.
    pub(super) order: Vec<(u32, u64)>,
    cells: alloc::collections::BTreeMap<u32, Seen>,
}

#[derive(Default)]
struct Seen {
    conns: u64,
    cpu: u64,
    /// Turns it was ready and sent first, sent after another cell, sent
    /// nothing with room, sent nothing without room.
    first: u64,
    after: u64,
    passed: u64,
    no_room: u64,
    /// Turns with bytes behind a shut window, and with nothing.
    shut: u64,
    empty: u64,
    /// Time before turns that found it ready, shut, empty.
    ns: [u64; 3],
    bytes: u64,
    untold: u64,
    waiting: u64,
}

impl Server {
    pub(super) fn flush(&mut self) {
        let seen = self.inbound.probe();
        let queued = crate::vsock::queued().unwrap_or(0) as u64;
        let now = crate::cell::now_ns();
        self.probe.order.clear();
        crate::cell::trace(2, queued >> 10);
        self.flush_really();
        let sent: u64 = self.probe.order.iter().map(|o| o.1).sum();
        crate::cell::trace(3, sent >> 10);
        let p = &mut self.probe;
        let dt = now - p.last;
        p.last = now;
        p.turns += 1;
        p.queued = (p.queued.0 + queued, p.queued.1.max(queued));
        for (cell, [conns, ready, shut, untold, waiting]) in seen {
            let at = p.order.iter().position(|o| o.0 == cell);
            let s = p.cells.entry(cell).or_default();
            s.conns = conns;
            s.untold += untold;
            s.waiting += waiting;
            let state = if ready == 1 {
                match at {
                    Some(i) => {
                        s.bytes += p.order[i].1;
                        *if i == 0 { &mut s.first } else { &mut s.after } += 1;
                    }
                    None if queued + super::ROOM_MIN as u64 > super::OUTPUT_QUEUED as u64 => {
                        s.no_room += 1
                    }
                    None => s.passed += 1,
                }
                0
            } else if shut == 1 {
                s.shut += 1;
                1
            } else {
                s.empty += 1;
                2
            };
            s.ns[state] += dt;
        }
    }

    /// The counts since the last report, which start again.
    fn probe_report(&mut self) -> String {
        let now = crate::cell::now_ns();
        let p = core::mem::take(&mut self.probe);
        let ms = |ns: u64| ns / 1_000_000;
        let n = p.turns.max(1);
        let mut out = format!(
            "{} ms, {} turns, queued {} KiB mean {} KiB most",
            ms(now - p.since),
            p.turns,
            p.queued.0 / n >> 10,
            p.queued.1 >> 10
        );
        self.probe.since = now;
        self.probe.last = now;
        for (cell, s) in p.cells {
            let cpu = self.host.cpu_ns(cell).unwrap_or(0);
            let seen = (s.first + s.after + s.passed + s.no_room + s.shut + s.empty).max(1);
            out += &format!(
                "\n  PROBE cell {cell} conns {}: first {} after {} passed {} no-room {} shut {} \
                 empty {}; ms ready {} shut {} empty {}; {} KiB sent, untold {} KiB mean, \
                 waiting {} KiB mean, cpu {} ms",
                s.conns,
                s.first,
                s.after,
                s.passed,
                s.no_room,
                s.shut,
                s.empty,
                ms(s.ns[0]),
                ms(s.ns[1]),
                ms(s.ns[2]),
                s.bytes >> 10,
                s.untold / seen >> 10,
                s.waiting / seen >> 10,
                ms(cpu.saturating_sub(s.cpu)),
            );
        }
        let trace = crate::cell::TRACE.with(core::mem::take);
        let mut last = trace.first().map_or(0, |t| t.0);
        out += "\n  PROBE trace";
        for (at, what, n) in trace {
            let us = (at - last) / 1000;
            last = at;
            out += &format!(" {us}{}{n}", ["r", "w", "f", "s", "q"][what as usize]);
        }
        crate::cell::TRACE.with(|t| t.reserve_exact(700));
        for cell in self.inbound.cells() {
            let cpu = self.host.cpu_ns(cell).unwrap_or(0);
            self.probe.cells.entry(cell).or_default().cpu = cpu;
        }
        out
    }
}

/// Sends the host what the connections of `cell` have, in frames of at most
/// `part` bytes together; returns how many they take.
pub(super) fn send_part(inbound: &mut Inbound, host: &mut Host, cell: u32, part: usize) -> usize {
    let mut left = part;
    while left > FRAMES
        && let Some((number, piece)) = inbound.next(host, cell, left - FRAMES)
    {
        left -= FRAMES + piece.data.len();
        send(number, &Message::Bytes(piece));
    }
    part - left
}
