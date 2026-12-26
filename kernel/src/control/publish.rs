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
use crate::cell::{Host, Inbound, Refusal, now_ns};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_control::{End, Item, Message, Piece};
use rhizo_virtio::vsock::Ahead;

/// A cell the control loop looks for something to send of, while cells run.
pub(super) enum Watched {
    /// Its output has watchers.
    Output(u32),
    /// Its ports have connections.
    Ports(u32),
}

impl Watched {
    pub(super) fn has_news(&self, host: &Host, inbound: &Inbound, ahead: &mut Ahead) -> bool {
        match *self {
            Self::Output(cell) => host.has_output(cell),
            Self::Ports(cell) => inbound.is_ready(cell) && ports_room(ahead) > 0,
        }
    }
}

/// Most bytes of cells' connections that wait in the queue to the host, and
/// the least room there for more of them (design D6). All that waits goes
/// ahead of a connection's next bytes, and one whose client read all it had
/// gets a window of 256 KiB per round trip.
const PORTS_QUEUED: usize = 256 << 10;
const PORTS_MIN: usize = 64 << 10;

/// Room in the queue to the host for bytes of cells' connections, of which
/// `ahead` wait there; 0 while there is too little.
pub(super) fn ports_room(ahead: &mut Ahead) -> usize {
    match PORTS_QUEUED.saturating_sub(ahead.waiting(crate::vsock::left())) {
        room if room < PORTS_MIN => 0,
        room => room,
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
            Err(Refusal::Full) => Err((Error::Full, String::new())),
            Err(Refusal::Net(rhizo_net::Error::ConnRefused)) => {
                Err((Error::Failed, format!("nobody accepts on port {port}")))
            }
            Err(Refusal::Net(e)) => Err((Error::Failed, format!("port {port}: {e:?}"))),
        }
    }

    /// For each item read, the kernel cell its bytes are for (0: none) and
    /// its part, by the frames' sizes, of the time reading bytes took.
    pub(super) fn shares_of_read(&mut self) -> Vec<(u32, u64)> {
        let size = |item: &Item| match item {
            Item::Frame(f) if item.is_bytes() => (FRAMES + f.payload.len()) as u64,
            _ => 0,
        };
        let all: u64 = self.items.iter().map(size).sum();
        let unpaid = match all {
            0 => 0, // the frame is still to come
            _ => core::mem::take(&mut self.unpaid),
        };
        let share = |item: &Item| match item {
            Item::Frame(f) if item.is_bytes() => {
                let cell = self.inbound.cell(f.id).unwrap_or(0);
                (cell, unpaid * size(item) / all)
            }
            _ => (0, 0),
        };
        self.items.iter().map(share).collect()
    }

    /// Charges each cell once what reading and handling its bytes `took`;
    /// returns how long handling them all and this took.
    pub(super) fn charge_read(&mut self, mut took: Vec<(u32, u64)>) -> u64 {
        let from = now_ns();
        took.sort_unstable_by_key(|t| t.0);
        for of in took.chunk_by(|a, b| a.0 == b.0) {
            if of[0].0 != 0 {
                let ns = of.iter().map(|t| t.1).sum();
                self.host.charge_moved(of[0].0, ns);
            }
        }
        now_ns() - from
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

/// Sends the host what the connections of `cell` have, in frames of at most
/// `part` bytes together, one at least and no more after `end`; returns how
/// many they take.
pub(super) fn send_part(
    inbound: &mut Inbound,
    ahead: &mut Ahead,
    host: &mut Host,
    cell: u32,
    part: usize,
    end: u64,
) -> usize {
    let mut left = part;
    while left > FRAMES
        && let Some((number, piece)) = inbound.next(host, cell, left - FRAMES)
    {
        let n = FRAMES + piece.data.len();
        left -= n;
        send(number, &Message::Bytes(piece));
        ahead.add(n, crate::vsock::end());
        if now_ns() >= end {
            break;
        }
    }
    part - left
}
