//! The relay's routes and watches, as plain data (design D2 and D3 of
//! `end-watches`): the server of `rhizo up` gives it each client's frames,
//! each frame of the kernel and each client that went, and does what it
//! returns. A client that goes has its watches ended with `unwatch`, and
//! output the kernel sent to a watch whose client went is kept for the
//! next `output` the kernel accepts on that cell, when no client that
//! watched it live saw it.

use rhizo_control::{Body, Error, Frame, Message, Request, VERSION, encode_frame_as};
use std::collections::{HashMap, HashSet, VecDeque};

/// A client of the relay.
pub type Client = u64;

/// What the relay does with a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    /// These bytes go to this client.
    Client(Client, Vec<u8>),
    /// Output of a watched cell goes to this client, for this route: if
    /// it cannot be written, the client is gone and the output is given
    /// back with [`Watches::missed`].
    Watch(Client, u32, Vec<u8>),
    /// This frame goes to the kernel.
    Kernel(Vec<u8>),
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
    /// The subtree a scoped request was limited to.
    scope: Option<u32>,
    /// The cells it watches, once the kernel accepted the watch.
    cells: Vec<u32>,
    accepted: bool,
    /// Its client went.
    gone: bool,
}

#[derive(Default)]
struct Held {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    /// When output was last held into it.
    touched: u64,
}

/// The relay's state.
pub struct Watches {
    routes: HashMap<u32, Route>,
    /// Each cell's accepted watches, in the order the kernel accepted them.
    watches: HashMap<u32, Vec<u32>>,
    held: HashMap<u32, Held>,
    total: usize,
    ticks: u64,
    /// Cells seen ending, whose `kill` forgets them.
    ended: HashSet<u32>,
    /// The `unwatch`es sent, by identifier, and the route each ends.
    unwatches: HashMap<u32, u32>,
    next: u32,
    /// The kernel knows `unwatch` (it speaks [`VERSION`]).
    unwatch: bool,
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
    /// A relay to a kernel of protocol `version`.
    pub fn new(version: u8) -> Self {
        Watches {
            routes: HashMap::new(),
            watches: HashMap::new(),
            held: HashMap::new(),
            total: 0,
            ticks: 0,
            ended: HashSet::new(),
            unwatches: HashMap::new(),
            next: 1,
            unwatch: version == VERSION,
        }
    }

    /// A client's request: the frame to send to the kernel, under an
    /// identifier of the relay's, or the refusal to write back. A client
    /// never sends `unwatch`: the identifiers it knows are its own.
    pub fn request(&mut self, client: Client, frame: &Frame) -> Result<Vec<u8>, Vec<u8>> {
        let request = Request::decode(frame).ok();
        if let Some(Request::Unwatch { .. }) = request.as_ref().map(|r| match r {
            Request::Scoped { request, .. } => request.as_ref(),
            r => r,
        }) {
            let refusal = Message::Failed {
                ns: 0,
                error: Error::Invalid,
                message: b"unwatch is the relay's".to_vec(),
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
                scope: match request {
                    Some(Request::Scoped { root, .. }) => Some(root),
                    _ => None,
                },
                cells: Vec::new(),
                accepted: false,
                gone: false,
            },
        );
        Ok(encode_frame_as(
            frame.version,
            frame.kind,
            id,
            &frame.payload,
        ))
    }

    /// `client` went: its watches end.
    pub fn gone(&mut self, client: Client) -> Vec<Out> {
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
                out.extend(self.unwatch(id));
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
        let Some(route) = self.routes.get(&frame.id) else {
            return Vec::new();
        };
        let to_client = |r: &Route| {
            (!r.gone).then(|| {
                let bytes = encode_frame_as(frame.version, frame.kind, r.id, &frame.payload);
                match r.accepted {
                    true => Out::Watch(r.client, frame.id, bytes),
                    false => Out::Client(r.client, bytes),
                }
            })
        };
        let mut out: Vec<Out> = to_client(route).into_iter().collect();
        match (Message::decode(frame), route.ends) {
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
                    out.extend(self.unwatch(frame.id));
                } else if let Some((cell, true)) = self.routes[&frame.id].cell
                    && let Some(held) = self.held.remove(&cell)
                {
                    // Rule 3: right after the `Done`, before anything else.
                    self.total -= held.bytes;
                    out.extend(held.chunks.into_iter().map(|data| {
                        let bytes = Message::Output { cell, data }.encode_as(version, id);
                        Out::Watch(client, frame.id, bytes)
                    }));
                }
            }
            (Ok(Message::Output { cell, data }), Some(_)) => {
                if route.gone && self.holds(frame.id, cell) {
                    self.hold(cell, data);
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

    /// Output written for route `id` that its client, gone, did not take
    /// ([`Out::Watch`]): held as if it had come on a gone route.
    pub fn missed(&mut self, id: u32, bytes: &[u8]) {
        let mut decoder = rhizo_control::Decoder::any_version();
        let frame = bytes.iter().find_map(|&b| match decoder.push(b) {
            Some(rhizo_control::Item::Frame(f)) => Some(f),
            _ => None,
        });
        if let Some(Ok(Message::Output { cell, data })) = frame.as_ref().map(Message::decode)
            && self.holds(id, cell)
        {
            self.hold(cell, data);
        }
    }

    fn id(&mut self) -> u32 {
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        id
    }

    /// The `unwatch` of route `id`, if the kernel knows it.
    fn unwatch(&mut self, id: u32) -> Option<Out> {
        if !self.unwatch {
            return None;
        }
        let route = &self.routes[&id];
        let mut request = Request::Unwatch {
            id,
            cells: route.cells.clone(),
        };
        if let Some(root) = route.scope {
            request = Request::Scoped {
                root,
                request: Box::new(request),
            };
        }
        let sent = self.id();
        self.unwatches.insert(sent, id);
        Some(Out::Kernel(request.encode(sent)))
    }

    /// Rule 1 and 2: output on gone route `id` is held only when no live
    /// route accepted on `cell` saw it, and only from the gone route
    /// accepted first.
    fn holds(&self, id: u32, cell: u32) -> bool {
        let Some(order) = self.watches.get(&cell) else {
            return false;
        };
        let gone = |r: &u32| self.routes.get(r).is_some_and(|r| r.gone);
        !order.iter().any(|r| !gone(r)) && order.iter().find(|r| gone(r)) == Some(&id)
    }

    fn hold(&mut self, cell: u32, data: Vec<u8>) {
        self.ticks += 1;
        let held = self.held.entry(cell).or_default();
        held.touched = self.ticks;
        held.bytes += data.len();
        self.total += data.len();
        held.chunks.push_back(data);
        while held.bytes > HELD_PER_CELL {
            let mut first = held.chunks.pop_front().expect("bytes are in chunks");
            let over = held.bytes - HELD_PER_CELL;
            if first.len() > over {
                first.drain(..over);
                held.bytes -= over;
                self.total -= over;
                held.chunks.push_front(first);
            } else {
                held.bytes -= first.len();
                self.total -= first.len();
            }
        }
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
            self.total -= held.bytes;
        }
    }

    fn drop_route(&mut self, id: u32) {
        if let Some(route) = self.routes.remove(&id) {
            for cell in route.cells {
                if let Some(order) = self.watches.get_mut(&cell) {
                    order.retain(|&r| r != id);
                    if order.is_empty() {
                        self.watches.remove(&cell);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
