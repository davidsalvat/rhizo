//! The relay's routes and watches, as plain data (design D2 and D3 of
//! `end-watches`): the server of `rhizo up` gives it each client's frames,
//! each frame of the kernel and each client that went, and does what it
//! returns. A client that goes has its watches ended with `unwatch`, and
//! output the kernel sent to a watch whose client went is kept for the
//! next `output` the kernel accepts on that cell, when no client that
//! watched it live took it.

use rhizo_control::{
    Body, Decoder, Error, Frame, Item, MAX_OUTPUT, Message, Request, encode_frame_as,
};
use std::collections::{HashMap, HashSet, VecDeque};

/// A client of the relay.
pub type Client = u64;

/// What the relay does with a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    /// These bytes go to this client.
    Client(Client, Vec<u8>),
    /// Output of a watched cell goes to this client: if it cannot be
    /// written, the client is gone and the output is given back with
    /// [`Watches::missed`].
    Watch(Client, Chunk, Vec<u8>),
    /// This frame goes to the kernel.
    Kernel(Vec<u8>),
}

/// What output written to a watch was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chunk {
    /// The kernel's copy, for one of its watches, of a chunk of this
    /// cell's output.
    Copy(u32),
    /// Output of this cell the relay held, given to a new watch.
    Held(u32),
}

/// Most output held for one cell: the newest, as the kernel keeps.
pub const HELD_PER_CELL: usize = 1 << 20;
/// Most output held in all: past it, the buffer of the cell held into
/// least recently is dropped whole.
pub const HELD: usize = 16 << 20;

/// Where the kernel's frames for one request go back.
struct Route {
    client: Client,
    /// The client's identifier for the request.
    id: u32,
    /// The version the client spoke.
    version: u8,
    /// An `output` request, or a start that watches its cells: how many
    /// cells are still to end (a start's is set by its reply).
    ends: Option<usize>,
    /// The cell an `output` or a `kill` names, to forget held output.
    cell: Option<(u32, bool)>,
    /// The cells it watches, once the kernel accepted the watch.
    cells: Vec<u32>,
    accepted: bool,
    /// Its client went.
    gone: bool,
}

/// What a request gets when the connection to the kernel ended before its
/// reply, or in the middle of its output.
pub const LOST: &str = "the connection to the kernel ended: what was asked may have been done or \
                    not, and output may be lost; look before asking again";

impl Route {
    /// The client gets `error` and nothing more, unless it went before.
    fn fail(&mut self, error: Error, why: &str) -> Option<Out> {
        if std::mem::replace(&mut self.gone, true) {
            return None;
        }
        let refusal = Message::Failed {
            ns: 0,
            error,
            message: why.into(),
        };
        let bytes = refusal.encode_as(self.version, self.id);
        Some(Out::Client(self.client, bytes))
    }
}

#[derive(Default)]
struct Held {
    bytes: VecDeque<u8>,
    /// When output was last held into it.
    touched: u64,
}

/// The kernel sends each chunk of a cell's output to its watches one after
/// the other, in the order it accepted them, which is the relay's order
/// too: the copies of one chunk.
struct Round {
    /// The place in the cell's watches of the last copy read.
    at: usize,
    /// The copies written to live clients, less those that failed.
    live: usize,
    /// The copy for the last watch was read.
    done: bool,
}

/// The relay's state.
pub struct Watches {
    routes: HashMap<u32, Route>,
    /// Each cell's accepted watches, in the order the kernel accepted them.
    watches: HashMap<u32, Vec<u32>>,
    held: HashMap<u32, Held>,
    /// Each cell's chunk whose copies are being read.
    rounds: HashMap<u32, Round>,
    total: usize,
    ticks: u64,
    /// Cells seen ending, whose `kill` forgets them.
    ended: HashSet<u32>,
    /// The `unwatch`es sent, by identifier, and the route each ends.
    unwatches: HashMap<u32, u32>,
    /// The numbers of the open connections to published ports, identifiers
    /// of the relay's too (design D4 of `publish-ports`).
    numbers: HashSet<u32>,
    next: u32,
    /// The clients connected: a request of any other is of one gone.
    clients: HashSet<Client>,
}

/// How many cells' ends a request streams: one for `output`, those of its
/// reply for a watching `run` or `fork` (`None`: it streams nothing).
fn streams(request: &Request) -> Option<usize> {
    match request {
        Request::Output(_) => Some(1),
        Request::Run(run) if run.watch => Some(0),
        Request::Fork { watch: true, .. } => Some(0),
        Request::Scoped { request, .. } => streams(request),
        _ => None,
    }
}

/// The cell an `output` (`true`) or a `kill` (`false`) names.
fn cell_of(request: &Request) -> Option<(u32, bool)> {
    match request {
        Request::Output(cell) => Some((*cell, true)),
        Request::Kill(cell) => Some((*cell, false)),
        Request::Scoped { request, .. } => cell_of(request),
        _ => None,
    }
}

impl Watches {
    /// A relay to the kernel: every version the host speaks knows
    /// `unwatch`.
    pub fn new() -> Self {
        Watches {
            routes: HashMap::new(),
            watches: HashMap::new(),
            held: HashMap::new(),
            rounds: HashMap::new(),
            total: 0,
            ticks: 0,
            ended: HashSet::new(),
            unwatches: HashMap::new(),
            numbers: HashSet::new(),
            next: 1,
            clients: HashSet::new(),
        }
    }

    /// `client` connected.
    pub fn client(&mut self, client: Client) {
        self.clients.insert(client);
    }

    /// Whether `client` is connected.
    pub fn has(&self, client: Client) -> bool {
        self.clients.contains(&client)
    }

    /// A number for a connection to a published port, given to nothing else
    /// until it is [freed](Self::free).
    pub fn number(&mut self) -> u32 {
        let number = self.id();
        self.numbers.insert(number);
        number
    }

    pub fn free(&mut self, number: u32) {
        self.numbers.remove(&number);
    }

    /// A client's request: the frame to send to the kernel, under an
    /// identifier of the relay's, given too, or the refusal to write back. A
    /// client never sends `unwatch`: the identifiers it knows are its own.
    /// Nor `connect` or `bytes`, which would write into another's connection
    /// (design D3 of `publish-ports`).
    pub fn request(&mut self, client: Client, frame: &Frame) -> Result<(u32, Vec<u8>), Vec<u8>> {
        let request = Request::decode(frame).ok();
        let why = match request.as_ref().map(|r| match r {
            Request::Scoped { request, .. } => request.as_ref(),
            r => r,
        }) {
            Some(Request::Unwatch { .. }) => Some("unwatch is the relay's"),
            Some(Request::Connect { .. } | Request::Bytes { .. }) => {
                Some("published ports are the server's")
            }
            _ => None,
        };
        if let Some(why) = why {
            let refusal = Message::Failed {
                ns: 0,
                error: Error::Invalid,
                message: why.into(),
            };
            return Err(refusal.encode_as(frame.version, frame.id));
        }
        let id = self.id();
        self.routes.insert(
            id,
            Route {
                client,
                id: frame.id,
                version: frame.version,
                ends: request.as_ref().and_then(streams),
                cell: request.as_ref().and_then(cell_of),
                cells: Vec::new(),
                accepted: false,
                // Read after it went: its watch ends once accepted.
                gone: !self.clients.contains(&client),
            },
        );
        let bytes = encode_frame_as(frame.version, frame.kind, id, &frame.payload);
        Ok((id, bytes))
    }

    /// `client` went: its watches end. Once only, whoever saw it first.
    pub fn gone(&mut self, client: Client) -> Vec<Out> {
        self.clients.remove(&client);
        let mut ids: Vec<u32> = self
            .routes
            .iter()
            .filter(|(_, r)| r.client == client && !r.gone)
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable();
        let mut out = Vec::new();
        for id in ids {
            let route = self.routes.get_mut(&id).expect("listed above");
            route.gone = true;
            // One not yet accepted is ended when its reply comes.
            if route.accepted {
                out.push(self.unwatch(id));
            }
        }
        out
    }

    /// A frame of the kernel.
    pub fn kernel(&mut self, frame: &Frame) -> Vec<Out> {
        if let Some(route) = self.unwatches.remove(&frame.id) {
            // The kernel took the watch out before anything after this.
            self.drop_route(route);
            return Vec::new();
        }
        // Once: it copies what the frame carries.
        let message = Message::decode(frame);
        if !self.routes.contains_key(&frame.id) && matches!(message, Ok(Message::Output { .. })) {
            // Of a start whose reply was lost, which nobody watches now.
            let route = Route {
                client: 0,
                id: 0,
                version: frame.version,
                ends: Some(0),
                cell: None,
                cells: Vec::new(),
                accepted: false,
                gone: true,
            };
            self.routes.insert(frame.id, route);
        }
        let Some(route) = self.routes.get(&frame.id) else {
            return Vec::new();
        };
        let to_client = |r: &Route| {
            (!r.gone).then(|| {
                let bytes = encode_frame_as(frame.version, frame.kind, r.id, &frame.payload);
                match message {
                    Ok(Message::Output { cell, .. }) => {
                        Out::Watch(r.client, Chunk::Copy(cell), bytes)
                    }
                    _ => Out::Client(r.client, bytes),
                }
            })
        };
        let mut out: Vec<Out> = to_client(route).into_iter().collect();
        match (message, route.ends) {
            (Ok(Message::Done { .. }), None) => {
                if let Some((cell, false)) = route.cell
                    && self.ended.remove(&cell)
                {
                    self.forget(cell);
                }
                self.routes.remove(&frame.id);
            }
            (Ok(Message::Done { body, .. }), Some(_)) if !route.accepted => {
                let cells = match (route.cell, body) {
                    (Some((cell, true)), _) => vec![cell],
                    (_, Body::Cell(cell)) => vec![cell],
                    (_, Body::Cells(cells)) => cells,
                    _ => Vec::new(),
                };
                let route = self.routes.get_mut(&frame.id).expect("found above");
                route.accepted = true;
                route.ends = Some(cells.len());
                route.cells = cells.clone();
                if cells.is_empty() {
                    self.routes.remove(&frame.id);
                    return out;
                }
                for &cell in &cells {
                    self.watches.entry(cell).or_default().push(frame.id);
                }
                let gone = route.gone;
                let (client, id, version) = (route.client, route.id, route.version);
                if gone {
                    out.push(self.unwatch(frame.id));
                } else if let Some((cell, true)) = self.routes[&frame.id].cell
                    && let Some(held) = self.held.remove(&cell)
                {
                    // Rule 3: right after the `Done`, before anything else.
                    self.total -= held.bytes.len();
                    let held = Vec::from(held.bytes);
                    out.extend(held.chunks(MAX_OUTPUT).map(|data| {
                        let data = data.to_vec();
                        let bytes = Message::Output { cell, data }.encode_as(version, id);
                        Out::Watch(client, Chunk::Held(cell), bytes)
                    }));
                }
            }
            (Ok(Message::Output { cell, data }), Some(_)) => {
                // Rules 1 and 2: once all copies are read, the chunk is
                // held if no live client took it.
                let gone = route.gone;
                if gone && self.learn(frame.id, cell) {
                    out.push(self.unwatch(frame.id));
                }
                let order = self.watches.get(&cell).map_or(&[][..], Vec::as_slice);
                let at = order.iter().position(|&r| r == frame.id).unwrap_or(0);
                let last = at + 1 >= order.len();
                let round = self.rounds.entry(cell).or_insert(Round {
                    at,
                    live: 0,
                    done: true,
                });
                if round.done || at <= round.at {
                    *round = Round {
                        at,
                        live: 0,
                        done: false,
                    };
                }
                round.at = at;
                round.done = last;
                round.live += usize::from(!gone);
                if last && round.live == 0 {
                    self.hold(cell, &data);
                }
            }
            (Ok(Message::Ended { cell, .. }), Some(ends)) => {
                // An end on a gone route is not held: the kernel sends it
                // again to the next watcher.
                self.ended.insert(cell);
                if let Some(order) = self.watches.get_mut(&cell) {
                    order.retain(|&r| r != frame.id);
                }
                if let Some(route) = self.routes.get_mut(&frame.id) {
                    route.cells.retain(|&c| c != cell);
                }
                let left = ends.saturating_sub(1);
                if left == 0 {
                    self.drop_route(frame.id);
                } else if let Some(route) = self.routes.get_mut(&frame.id) {
                    route.ends = Some(left);
                }
            }
            (Ok(Message::Done { .. }), Some(_)) => {}
            (message, _) => {
                if let (
                    Ok(Message::Failed {
                        error: Error::NoCell,
                        ..
                    }),
                    Some((cell, _)),
                ) = (message, route.cell)
                {
                    self.ended.remove(&cell);
                    self.forget(cell);
                }
                self.drop_route(frame.id);
            }
        }
        out
    }

    /// Request `id` gets no reply, or no more output, for the reason `why`:
    /// its client gets the error in its place, and a watch the kernel
    /// accepted ends.
    pub fn failed(&mut self, id: u32, error: Error, why: &str) -> Vec<Out> {
        let route = self.routes.get_mut(&id);
        let mut out: Vec<Out> = route.and_then(|r| r.fail(error, why)).into_iter().collect();
        match self.routes.get(&id) {
            Some(route) if route.accepted => out.push(self.unwatch(id)),
            _ => {
                let route = self.unwatches.remove(&id).unwrap_or(id);
                self.drop_route(route);
            }
        }
        out
    }

    /// The connection to the kernel ended: every request still open is
    /// answered with an error, as its reply or its output may be lost. A
    /// watch stays, its client gone, for what the kernel still sends to it.
    pub fn lost(&mut self) -> Vec<Out> {
        self.unwatches.clear();
        let mut ids: Vec<u32> = self.routes.keys().copied().collect();
        ids.sort_unstable();
        let mut out = Vec::new();
        for id in ids {
            let route = self.routes.get_mut(&id).expect("listed above");
            out.extend(route.fail(Error::Failed, LOST));
            if let Some((cell, true)) = route.cell {
                // The kernel may have accepted it.
                self.learn(id, cell);
            } else if !route.accepted {
                // Its reply will not come. If it was a start that watches,
                // its first output enters it again (`kernel`).
                self.routes.remove(&id);
            }
        }
        out
    }

    /// Connected to the kernel again: the watches [`lost`](Self::lost) left
    /// end there too.
    pub fn back(&mut self) -> Vec<Out> {
        let left = self.routes.iter().filter(|(_, r)| r.gone && r.accepted);
        let mut ids: Vec<u32> = left.map(|(&id, _)| id).collect();
        ids.sort_unstable();
        ids.into_iter().map(|id| self.unwatch(id)).collect()
    }

    /// Watch `id`, whose reply may be lost, has `cell` among its cells;
    /// returns whether that is new.
    fn learn(&mut self, id: u32, cell: u32) -> bool {
        let Some(route) = self.routes.get_mut(&id) else {
            return false;
        };
        let new = !route.cells.contains(&cell);
        if new {
            route.accepted = true;
            route.cells.push(cell);
            route.ends = Some(route.cells.len());
            self.watches.entry(cell).or_default().push(id);
        }
        new
    }

    /// Output that could not be written ([`Out::Watch`]), its client
    /// gone (and given to [`Watches::gone`] first): a copy is held if
    /// it was the last of its chunk and no live client took one, output
    /// held before if no live watch is left on the cell.
    pub fn missed(&mut self, chunk: Chunk, bytes: &[u8]) {
        let mut decoder = Decoder::any_version();
        let frame = bytes.iter().find_map(|&b| match decoder.push(b) {
            Some(Item::Frame(f)) => Some(f),
            _ => None,
        });
        let Some(Ok(Message::Output { data, .. })) = frame.as_ref().map(Message::decode) else {
            return;
        };
        match chunk {
            Chunk::Copy(cell) => {
                let Some(round) = self.rounds.get_mut(&cell) else {
                    return;
                };
                round.live = round.live.saturating_sub(1);
                if round.done && round.live == 0 {
                    self.hold(cell, &data);
                }
            }
            Chunk::Held(cell) => {
                let live = |r: &u32| self.routes.get(r).is_some_and(|r| !r.gone);
                if !self.watches.get(&cell).is_some_and(|o| o.iter().any(live)) {
                    self.hold(cell, &data);
                }
            }
        }
    }

    /// An identifier nothing open has: the count wraps, and a watch or a
    /// connection may outlast it.
    fn id(&mut self) -> u32 {
        loop {
            let id = self.next;
            self.next = self.next.wrapping_add(1).max(1);
            let used = self.routes.contains_key(&id)
                || self.unwatches.contains_key(&id)
                || self.numbers.contains(&id);
            if !used {
                return id;
            }
        }
    }

    /// The `unwatch` of route `id`.
    fn unwatch(&mut self, id: u32) -> Out {
        // Unscoped: the relay's own request (design D1).
        let request = Request::Unwatch {
            id,
            cells: self.routes[&id].cells.clone(),
        };
        let sent = self.id();
        self.unwatches.insert(sent, id);
        Out::Kernel(request.encode(sent))
    }

    fn hold(&mut self, cell: u32, data: &[u8]) {
        self.ticks += 1;
        let held = self.held.entry(cell).or_default();
        held.touched = self.ticks;
        held.bytes.extend(data);
        self.total += data.len();
        let over = held.bytes.len().saturating_sub(HELD_PER_CELL);
        held.bytes.drain(..over);
        self.total -= over;
        while self.total > HELD {
            let oldest = self
                .held
                .iter()
                .min_by_key(|(_, h)| h.touched)
                .map(|(&c, _)| c)
                .expect("bytes are held");
            self.forget(oldest);
        }
    }

    /// Drops the output held for `cell`, a cell the kernel forgot.
    fn forget(&mut self, cell: u32) {
        if let Some(held) = self.held.remove(&cell) {
            self.total -= held.bytes.len();
        }
    }

    fn drop_route(&mut self, id: u32) {
        if let Some(route) = self.routes.remove(&id) {
            for cell in route.cells {
                if let Some(order) = self.watches.get_mut(&cell) {
                    order.retain(|&r| r != id);
                    if order.is_empty() {
                        self.watches.remove(&cell);
                        self.rounds.remove(&cell);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
