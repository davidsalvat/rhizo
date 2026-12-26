//! Connections from the host to servers in cells (change `publish-ports`,
//! design D1, D5, D7 and D8): the kernel connects inside the cell's own
//! loopback network, as a client there would, and holds that end. What the
//! frames of the control protocol say of a connection is checked here;
//! which cell's bytes go first is the control kernel's to decide.

use super::*;
use rhizo_control::{End, MAX_PIECE, Piece};
use rhizo_net::{Addr, Family, Handle, Ports, SOCKET_BYTES, STREAM_BUF, Shutdown, Type, events};

/// Most connections one cell, and all of them, have open.
const PER_CELL: usize = 64;
const PER_HOST: usize = 256;
/// Most connections of ended cells that still hold bytes for the host: at
/// most [`STREAM_BUF`] each, which no cell's memory counts.
const LEFT_MAX: usize = 16;
/// Bytes on their way to the host that it has not taken: no more are sent.
/// The other way, the cell's queue is the bound.
const WINDOW: usize = STREAM_BUF;
/// The host is told what the cell read once it is this much, with no bytes
/// to go with it.
const TELL: u32 = (WINDOW / 4) as u32;

/// Why a connection was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A connection has this number, which goes on untouched.
    NumberInUse,
    /// The cell, or all cells together, have as many as they may.
    TooMany,
    /// The cell is not live.
    NotRunning,
    /// The cell's memory, or the kernel's, has no room for it.
    NoRoom,
    /// The cell's network refused it: nobody listens on the port, or too
    /// many wait there already.
    Net(rhizo_net::Error),
}

#[derive(Debug)]
struct Connection {
    /// Given by the host: the identifier of the request that opened it.
    number: u32,
    /// The cell: live, suspended or, while bytes it left are here, ended.
    cell: u32,
    /// The kernel's end; `None` once the cell closed its own and all it
    /// sent went to the host.
    socket: Option<Handle>,
    /// Bytes received from the host, and how many it was told the cell
    /// read; wrapping, as the counts below.
    received: u32,
    told: u32,
    /// Bytes sent to the host, and how many it said were taken.
    sent: u32,
    taken: u32,
    /// The host, and the cell, said that no more comes from them.
    host_done: bool,
    cell_done: bool,
    /// The cell ended.
    left: bool,
    /// The kernel had no memory for its last piece.
    starved: bool,
}

impl Connection {
    /// Bytes the host may be sent now.
    fn window(&self) -> usize {
        WINDOW.saturating_sub(self.sent.wrapping_sub(self.taken) as usize)
    }

    /// Bytes the cell read of those received, as far as is known.
    fn read(&self, net: &Net) -> u32 {
        let unread = self.socket.and_then(|h| net.unread(h));
        unread.map_or(self.told, |n| self.received.wrapping_sub(n as u32))
    }

    /// Whether the cell closed its end and the host knows, so that the
    /// kernel's end has nothing left to do.
    fn is_over(&self, net: &Net) -> bool {
        self.cell_done && self.socket.is_some_and(|h| net.unread(h).is_none())
    }

    /// Whether [`Inbound::next`] has something to do for it.
    fn is_ready(&self, net: &Net) -> bool {
        self.socket.is_some_and(|h| {
            (!self.cell_done && self.window() > 0 && net.poll(h) & events::IN != 0)
                || self.read(net).wrapping_sub(self.told) >= TELL
                || self.is_over(net)
        })
    }

    /// What the host is to have now, at most `room` bytes of data with it.
    fn take(&mut self, net: &mut Net, room: usize) -> Option<Piece> {
        let h = self.socket?;
        let (mut end, mut data) = (End::Open, Vec::new());
        let ready = net.poll(h);
        if self.cell_done && ready & events::ERR != 0 {
            // It closed for good with bytes of the host's unread.
            end = End::Reset;
        } else if !self.cell_done && self.window() > 0 && ready & events::IN != 0 {
            let most = self.window().min(room).min(MAX_PIECE);
            // Without the memory, a later turn does.
            self.starved = data.try_reserve_exact(most).is_err();
            if self.starved {
                return None;
            }
            let got = net.recv(h, most, false, &mut |bytes| {
                data.extend_from_slice(bytes);
                true
            });
            match got {
                Ok(r) if r.len == 0 => {
                    self.cell_done = true;
                    end = End::Shut;
                }
                Ok(r) => self.sent = self.sent.wrapping_add(r.len as u32),
                Err(rhizo_net::Error::Again) => {}
                Err(_) => end = End::Reset,
            }
        }
        let read = self.read(net);
        if end == End::Open && data.is_empty() && read.wrapping_sub(self.told) < TELL {
            return None;
        }
        self.told = read;
        Some(Piece {
            taken: read,
            end,
            data,
        })
    }

    /// Lets go of the kernel's end with `how`, giving the cell its memory
    /// back.
    fn close(&mut self, host: &mut Host, how: fn(&mut Net, Handle)) {
        if let Some(h) = self.socket.take() {
            with_net_noted(|net| how(net, h));
            host.credit(self.cell, SOCKET_BYTES);
        }
    }
}

/// The open connections from the host to the cells of one [`Host`]. Whoever
/// holds both [cuts](Self::cut_all) them before it lets go of this.
#[derive(Debug, Default)]
pub struct Inbound {
    /// Those served longest ago first.
    open: Vec<Connection>,
}

impl Inbound {
    pub const fn new() -> Self {
        Self { open: Vec::new() }
    }

    /// The cells that have one that may still send.
    pub fn cells(&self) -> Vec<u32> {
        self.cells_where(|c| c.socket.is_some())
    }

    /// The cells [`next`](Self::next) has something of.
    pub fn ready(&self) -> Vec<u32> {
        if self.open.is_empty() {
            return Vec::new();
        }
        looking(|net| self.cells_where(|c| c.is_ready(net)))
    }

    /// Whether [`next`](Self::next) has something of cell `cell`, now: what
    /// waits for memory only cells that run may give back is not, so that a
    /// host that stops for this lets them run.
    pub fn is_ready(&self, cell: u32) -> bool {
        let ready = |c: &Connection, net: &Net| c.cell == cell && !c.starved && c.is_ready(net);
        looking(|net| self.open.iter().any(|c| ready(c, net)))
    }

    /// Probe: for each cell with connections, how many, whether one is
    /// ready, whether one has bytes behind a shut window, the bytes untold
    /// on the wire and the bytes in its queues.
    pub fn probe(&self) -> Vec<(u32, [u64; 5])> {
        if self.open.is_empty() {
            return Vec::new();
        }
        let mut seen: Vec<(u32, [u64; 5])> = Vec::new();
        looking(|net| {
            for c in &self.open {
                let Some(h) = c.socket else { continue };
                let i = match seen.iter().position(|s| s.0 == c.cell) {
                    Some(i) => i,
                    None => {
                        seen.push((c.cell, [0; 5]));
                        seen.len() - 1
                    }
                };
                let s = &mut seen[i].1;
                let waiting = net.waiting(h) as u64;
                s[0] += 1;
                s[1] |= u64::from(c.is_ready(net));
                s[2] |= u64::from(waiting > 0 && c.window() == 0);
                s[3] += u64::from(c.sent.wrapping_sub(c.taken));
                s[4] += waiting;
            }
        });
        seen
    }

    fn cells_where(&self, f: impl Fn(&Connection) -> bool) -> Vec<u32> {
        let mut cells: Vec<u32> = self.open.iter().filter(|c| f(c)).map(|c| c.cell).collect();
        cells.sort_unstable();
        cells.dedup();
        cells
    }

    /// Opens connection `number` to `port` of live cell `cell`, whose memory
    /// counts the kernel's end as one more socket of its own. The cell may
    /// hold a secret from then on (design D22 of `add-cell-hierarchy`): what
    /// comes in may be one.
    pub fn connect(
        &mut self,
        host: &mut Host,
        number: u32,
        cell: u32,
        port: u16,
    ) -> Result<(), Refusal> {
        if self.open.iter().any(|c| c.number == number) {
            return Err(Refusal::NumberInUse);
        }
        // Those the cell closed and the host did not too: one cell never
        // has the places of the others.
        let own = |c: &&Connection| c.cell == cell;
        if self.open.len() >= PER_HOST || self.open.iter().filter(own).count() >= PER_CELL {
            return Err(Refusal::TooMany);
        }
        if self.open.try_reserve(1).is_err() {
            return Err(Refusal::NoRoom);
        }
        closing_gives_way(0);
        let (domain, limited) = host
            .with_live(cell, |l| {
                l.frames.charge(SOCKET_BYTES).then(|| {
                    l.cell.exposed = true;
                    let limited = l.frames.limit() < Quota::NONE.frames();
                    (l.cell.domain, limited)
                })
            })
            .ok_or(Refusal::NotRunning)?
            .ok_or(Refusal::NoRoom)?;
        // A cell with a limit has that memory set aside; the kernel must
        // have it for another.
        if !limited && !cells_may_take(SOCKET_BYTES) {
            host.credit(cell, SOCKET_BYTES);
            return Err(Refusal::NoRoom);
        }
        let to = Addr::Inet {
            ip: [127, 0, 0, 1],
            port,
        };
        let connected = with_net_noted(|net| {
            net.enter(Ports {
                domain,
                reserved: limited,
                ..Ports::new(cell)
            });
            let h = net.socket(Family::Inet, Type::Stream).and_then(|h| {
                let done = net.connect(h, &to);
                done.map(|()| h).inspect_err(|_| net.release(h))
            });
            net.leave();
            net.end_call(|| None); // no cell waits for what the kernel looked at
            h
        });
        match connected {
            Ok(h) => {
                self.open.push(Connection {
                    number,
                    cell,
                    socket: Some(h),
                    received: 0,
                    told: 0,
                    sent: 0,
                    taken: 0,
                    host_done: false,
                    cell_done: false,
                    left: false,
                    starved: false,
                });
                Ok(())
            }
            Err(e) => {
                host.credit(cell, SOCKET_BYTES);
                Err(Refusal::Net(e))
            }
        }
    }

    /// The host sent `piece` on connection `number`. One that names no
    /// connection (its last frames crossed) does nothing. Returns whether
    /// the host is to be told of a reset, once at most: it sent more than
    /// the cell has room for, sent after its own end, said it took more than
    /// it got, or the cell closed.
    #[must_use]
    pub fn receive(&mut self, host: &mut Host, number: u32, piece: &Piece) -> bool {
        let Some(i) = self.open.iter().position(|c| c.number == number) else {
            return false;
        };
        let c = &mut self.open[i];
        let on_way = c.sent.wrapping_sub(c.taken);
        let kept = piece.end != End::Reset
            && c.sent.wrapping_sub(piece.taken) <= on_way
            && with_net_noted(|net| {
                c.taken = piece.taken;
                if !piece.data.is_empty() {
                    let sent = match c.socket {
                        Some(h) if !c.host_done => net.send(h, &piece.data, None),
                        _ => return false,
                    };
                    if sent != Ok(piece.data.len()) {
                        return false;
                    }
                    c.received = c.received.wrapping_add(piece.data.len() as u32);
                }
                if piece.end == End::Shut && !c.host_done {
                    c.host_done = true;
                    if let Some(h) = c.socket {
                        // Refused only once the cell's end is gone.
                        let _ = net.shutdown(h, Shutdown::Write);
                    }
                }
                true
            });
        if !kept {
            self.open.remove(i).close(host, Net::abort);
            return piece.end != End::Reset;
        }
        if c.host_done && c.cell_done {
            self.open.remove(i).close(host, Net::release);
        }
        false
    }

    /// The next piece for the host from cell `cell`, with at most `room`
    /// bytes of data (one at least), and the number of its connection. The
    /// cell's connections take turns.
    pub fn next(&mut self, host: &mut Host, cell: u32, room: usize) -> Option<(u32, Piece)> {
        let mut i = 0;
        while i < self.open.len() {
            if self.open[i].cell != cell || self.open[i].socket.is_none() {
                i += 1;
                continue;
            }
            let mut c = self.open.remove(i);
            let (piece, over) = with_net_noted(|net| {
                let piece = c.take(net, room);
                net.end_call(|| None);
                (piece, c.is_over(net))
            });
            let reset = piece.as_ref().is_some_and(|p| p.end == End::Reset);
            let ended = reset || c.host_done && c.cell_done;
            if ended || over {
                c.close(host, Net::release);
            }
            let number = c.number;
            match (ended, &piece) {
                (true, _) => {}
                (false, Some(_)) => self.open.push(c),
                (false, None) => {
                    self.open.insert(i, c);
                    i += 1;
                }
            }
            if let Some(piece) = piece {
                return Some((number, piece));
            }
        }
        None
    }

    /// Suspended cell `old` was resumed as `new`: its connections go on. Its
    /// memory still counts them, as it did meanwhile.
    pub fn resumed(&mut self, old: u32, new: u32) {
        for c in self.open.iter_mut().filter(|c| c.cell == old) {
            c.cell = new;
        }
    }

    /// Cell `cell` ended, by itself (`whole`) or cut short; returns the last
    /// piece of each connection that ends with it, and its number. The rest
    /// still hold bytes it sent, for [`next`](Self::next).
    pub fn ended(&mut self, host: &mut Host, cell: u32, whole: bool) -> Vec<(u32, Piece)> {
        let mut told = Vec::new();
        let mut holding = 0;
        // The ones served last keep their bytes, whatever cell they are of.
        for i in (0..self.open.len()).rev() {
            let c = &mut self.open[i];
            c.left |= c.cell == cell;
            let (Some(h), true) = (c.socket, c.left) else {
                continue;
            };
            let peeked = with_net(|net| {
                let one = net.recv(h, 1, true, &mut |_| true);
                net.end_call(|| None);
                one.map(|r| r.len)
            });
            let end = match peeked {
                _ if c.cell == cell && !whole => End::Reset,
                Ok(1..) if holding < LEFT_MAX => {
                    holding += 1;
                    continue;
                }
                Ok(0) => End::Shut,
                _ => End::Reset,
            };
            if !(end == End::Shut && c.cell_done) {
                let piece = Piece {
                    taken: c.told,
                    end,
                    data: Vec::new(),
                };
                told.push((c.number, piece));
            }
            c.cell_done = true;
            c.close(
                host,
                if end == End::Reset {
                    Net::abort
                } else {
                    Net::release
                },
            );
            if end == End::Reset || c.host_done {
                self.open.remove(i);
            }
        }
        told
    }

    /// Resets every connection, on the cells' side: the host they came from
    /// is gone.
    pub fn cut_all(&mut self, host: &mut Host) {
        for mut c in core::mem::take(&mut self.open) {
            c.close(host, Net::abort);
        }
    }
}

/// Runs `f`, which only looks at the sockets: no cell waits for them.
fn looking<R>(f: impl FnOnce(&Net) -> R) -> R {
    with_net(|net| {
        let r = f(net);
        net.end_call(|| None);
        r
    })
}
