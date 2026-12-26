//! The control kernel (spec `control-plane`, change `add-control-plane`):
//! after booting it serves the host's requests on the serial line, the
//! console's own, or, once the host connects to its virtio socket device,
//! on that stream (change `control-over-vsock`), instead of running tests
//! or benchmarks. It only does what
//! it is asked: which programs, with which files and when to suspend, fork
//! or kill them is the host's business (`rhizo`, design D1).
//!
//! A cell keeps its identifier for its whole life here, and identifiers
//! count up by one for each cell the host starts, forks or loads: the
//! kernel's own cell identifiers, which a resume also takes, stay behind
//! this table (change `fix-cli-nits`).
//!
//! Snapshots leave and enter as bytes (change `snapshots-on-disk`): a
//! save sends a suspended cell's or a template's exported snapshot to the
//! host over TCP through the network card, and a load fetches one the same
//! way, then validates it as the untrusted input it is
//! (`Snapshot::from_bytes`).
//!
//! Protocol version 4 places the cells the host makes in the cell tree and
//! operates on it (`tree`, design D14 of `add-cell-hierarchy`), and sends
//! the host the kernel's audit records as they come (design D18): the
//! cells the host made and that ended, its moves, policies and limits, its
//! grants and revocations, its scoped requests, and every refusal. The
//! host grants, lists and revokes handles, and binds the labels of a
//! loaded snapshot's cell handles (`grants`, task 2.7). A subtree whose
//! cells are all suspended is saved as one bundle with the channels
//! between its members, and a bundle is loaded whole (design D13, task
//! 2.7a).

mod accel;
mod budgets;
mod grants;
mod publish;
mod signals;
mod tree;
mod usage;
mod volumes;

use crate::arch::timer::{self, Counter};
use crate::audit::{self, Kind};
use crate::cell::{self, Captured, Ending, Host, Resume, now_ns};
use crate::memory;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap as cap;
use rhizo_cell::quota::Quota;
use rhizo_control::part::PART_ENTRIES;
use rhizo_control::{
    Body, CpuProfile, Decoder, Error, Item, MAX_OUTPUT, Message, ModuleInfo, Placement, Request,
    Run, State, Stats, VERSION,
};
use rhizo_hal::CycleCounter;
use rhizo_mm::FRAME_SIZE;
use rhizo_sched::{ASKS_NS, PASS_NS, Pace, Turn};
use rhizo_snapshot::bundle::BundleError;
use rhizo_snapshot::{FormatError, Snapshot};
use rhizo_virtio::vsock::{Ahead, TX_MAX};

/// How often the boot CPU looks at the control channel while it has
/// nothing to run: often right after a request, less when the host is quiet
/// (design D4).
const LOOK_FAST_NS: u64 = 50_000;
const LOOK_SLOW_NS: u64 = 2_000_000;
/// How long after a request the kernel keeps looking often.
const FAST_FOR_NS: u64 = 200_000_000;
/// Output of watched cells goes to the host at least this often.
const OUTPUT_EVERY_NS: u64 = 10_000_000;
/// Most output kept for a cell nobody watches (as a cell's own capture).
const KEPT_OUTPUT: usize = 1 << 20;
/// Most bytes that wait for the host in its queue while more output of cells
/// goes in, and while more audit records do. The rest of the 4 MiB that end
/// the connection is for replies: what cells cause never ends it (design D1
/// of `keep-room-for-the-operator`).
const OUTPUT_QUEUED: usize = TX_MAX / 2;
const RECORDS_QUEUED: usize = TX_MAX / 8 * 5;
/// Least a watcher is sent at a time if its cell printed as much, the headers
/// of its frames counted: when the queue has no room for that much for
/// everyone, cells take turns.
const PART_MIN: usize = 4 << 10;
/// Least room in the queue for more output: a part for all watchers of any
/// cell, and one for the connections to its ports.
const ROOM_MIN: usize = (WATCHERS + 1) * PART_MIN;
/// More than the header and fixed fields of an `output` frame and a whole
/// `ended` frame take.
const FRAMES: usize = 64;
/// Longest the kernel waits for its frames to leave (`link::finish`): its
/// last ones before the power off, and a save's record before the save.
const FINISH_NS: u64 = 1_000_000_000;
/// As [`FINISH_NS`], for a save after one whose record did not leave: no
/// cell runs on this CPU meanwhile, so while the host reads nothing it
/// stops for the longer time once, however many saves wait.
const STUCK_NS: u64 = 10_000_000;
/// Most cells one fork makes.
const MAX_FORK: u32 = 1024;
/// Most watchers a cell has before an `output` is refused (design D4 of
/// `end-watches`): an operator's, and a scoped client's, which can never
/// take the operator's last places.
const WATCHERS: usize = 16;
pub(super) const SCOPED_WATCHERS: usize = 8;

/// Where a cell is.
enum Place {
    /// Running as this kernel cell.
    Live(u32),
    Suspended(Snapshot),
    /// A template, as this kernel template.
    Template(u32),
    Ended(State),
}

/// A cell the host started, and what it printed that the host has not had.
struct Entry {
    id: u32,
    image: Vec<u8>,
    place: Place,
    /// The kernel cell it was last (to match it when it ends).
    cell: u32,
    /// The root of the domain its row counts for once it ended (design D6
    /// of `bound-waiting-loads`): itself for a root the host makes, else
    /// what its parent's row says. A cell promoted keeps it.
    root: u32,
    out: Vec<u8>,
    /// Bytes it printed before `out` and after it that nobody will have, and
    /// that no watcher was told of (change `say-lost-output`).
    cut: u64,
    lost: u64,
    /// Requests streaming its output.
    watchers: Vec<u32>,
    /// What a loaded cell takes when it is resumed.
    pending: Option<Pending>,
    /// The export id of its last tracked save, 0 if none (design D2 of
    /// `diff-save`): what a diff save of it must name. Kept here, not in
    /// the cell, whose clean marks only need one bit (`Cell::tracked`).
    tracked: u64,
    /// Its CPU time under the numbers it had before its last suspend, while
    /// it is counted (design D2 of `show-cell-usage`).
    counted: Option<cell::Kept>,
    /// The signal that ended it, for its watchers (design D9 of
    /// `add-signals`).
    signal: Option<u8>,
}

impl Entry {
    /// The host cell a loaded cell, not yet resumed, waits for as its
    /// parent, if its placement names one.
    fn waits_for(&self) -> Option<u32> {
        let pending = self.pending.as_ref()?;
        let suspended = matches!(self.place, Place::Suspended(_));
        let placement = pending.placement.as_ref().filter(|_| suspended)?;
        (placement.parent != 0).then_some(placement.parent)
    }
}

/// What a cell loaded from bytes takes when it is resumed: its placement
/// (`None`: a root), the number its snapshot held (which it never takes
/// again), and the labels of its recorded cell handles the host binds to
/// cells of this kernel (`load --bind`, by the host's identifiers), and
/// the accelerator handles its model sessions take under their labels
/// (`load --bind-accel`).
struct Pending {
    placement: Option<Placement>,
    skip: u32,
    bind: Vec<rhizo_control::Bind>,
    bind_accel: Vec<rhizo_control::AccelGrant>,
    /// The volumes bound to the labels recorded (`load --bind-volume`).
    bind_volume: Vec<rhizo_control::VolumeBind>,
}

struct Server {
    host: Host,
    cells: Vec<Entry>,
    /// The identifier of the next cell the host starts or forks.
    next: u32,
    /// The cells that ended, first the one that did first.
    ended: Vec<u32>,
    /// Every module child up to this kernel cell is in the table.
    adopted: u32,
    /// The cell whose turn it is to have its output sent, when there was no
    /// room for all.
    turn: u32,
    /// Some ended since [`end_waiting`](Self::end_waiting) and since
    /// [`forget`](Self::forget) looked.
    news: (bool, bool),
    decoder: Decoder,
    /// Frames and refusals read, not yet handled.
    items: Vec<Item>,
    /// The vsock connection frames go over, by its number (else the
    /// serial line).
    vsock: Option<u32>,
    /// The requests that wait for the store's disk, in their order.
    stored: VecDeque<volumes::Waiting>,
    /// The accelerators the host registered (version 6).
    accels: Vec<accel::Device>,
    /// The size and CRC-32C of the file the request in progress fetched,
    /// for its record (design D4 of `record-saves-in-the-kernel`).
    fetched: Option<(usize, u32)>,
    /// The root of the scope around the request in progress, for the record
    /// of a save (design D1 of `record-saves-in-the-kernel`).
    scope: Option<u32>,
    /// The last save was refused because its record did not leave.
    stuck: bool,
    /// Connections to cells' published ports (module `publish`).
    inbound: cell::Inbound,
    /// What reading cells' bytes took and no cell was charged yet: those of
    /// a frame that did not come whole.
    unpaid: u64,
    /// What waits in the queue to the host of their bytes.
    ahead: Ahead,
    /// When cells' bytes may move again.
    pace: Pace,
    /// What requests and transfers took against the cells' slices.
    asks: Turn,
    /// The save or load whose bytes move in parts, cells running between
    /// them (task 2.2 of `speed-up-snapshot-transfers`).
    moving: Option<Moving>,
    /// The transfer the request at hand opened, and what a save's cut
    /// records.
    opened: Option<(cell::Stream, Option<Cut>)>,
    /// The bytes of the load at hand: its request is asked again with
    /// them at its end.
    arrived: Option<Vec<u8>>,
    /// Saves and loads asked while one moves, not started: they hold
    /// nothing yet.
    waiting: Vec<Waiting>,
    /// Counts that stopped, freed in parts.
    old_counts: Option<rhizo_sched::Counts>,
}

/// Transfers that may wait while one moves, all clients together.
const WAITING_MAX: usize = 4;

/// A save or load in progress.
struct Moving {
    id: u32,
    /// When it was asked.
    since: u64,
    stream: cell::Stream,
    /// A save's reply and what its cut records; else the load's request.
    then: Result<(Body, Cut), Request>,
}

impl Moving {
    /// The volumes attached for the cells it loads.
    fn names(&self, server: &Server) -> Vec<Vec<u8>> {
        let load = self.then.as_ref().err();
        load.map_or(Vec::new(), |request| server.names(request))
    }
}

/// What the record of a cut save names.
struct Cut {
    target: u32,
    cell: u32,
    n: usize,
    crc: u32,
}

/// A save or load asked while another moves; `scope` is the root of the
/// scope that asked (`None`: the operator).
struct Waiting {
    id: u32,
    scope: Option<u32>,
    request: Request,
}

/// The control channel: the serial line until the host connects to the
/// vsock stream, and that stream from then on (design D2 of
/// `control-over-vsock`). While the host has no connection to it, records
/// and output wait where they are, and replies are lost with the connection
/// that asked (design D2 of `keep-room-for-the-operator`).
mod link {
    use crate::arch::console::control as serial;
    use crate::vsock;

    /// The host's vsock connection, if it is connected (the device is
    /// polled).
    pub fn connection() -> Option<u32> {
        vsock::poll()
    }

    /// Gives `take` the bytes the host sent on the channel `on` (a vsock
    /// connection, else the serial line) and that wait, until it returns
    /// `false`; none once the channel changed, so a new connection's bytes
    /// wait for its greeting and a fresh decoder (`Server::read`).
    pub fn read(on: Option<u32>, take: &mut dyn FnMut(u8) -> bool) {
        match (vsock::poll(), on) {
            (Some(_), Some(on)) => vsock::read(on, take),
            (None, None) => while serial::read_byte().is_some_and(&mut *take) {},
            _ => {}
        }
    }

    /// Sends `bytes` (a frame) to the host as they are.
    pub fn write(bytes: &[u8]) {
        if !vsock::write(bytes) {
            serial::write(bytes);
        }
    }

    /// Sends what is still queued for the host, waiting at most `ns`
    /// nanoseconds: a frame queued on the vsock
    /// connection, or in the device, would be lost with the VM. Returns
    /// whether all of it left on the channel `on` (a vsock connection, else
    /// the serial line, which holds nothing back).
    pub fn finish(on: Option<u32>, ns: u64) -> bool {
        vsock::finish(crate::cell::now_ns() + ns)
            && vsock::connection() == on
            && vsock::queued().is_some()
    }
}

/// A request's outcome.
type Outcome = Result<Body, (Error, String)>;

fn refuse<T>(error: Error) -> Result<T, (Error, String)> {
    Err((error, String::new()))
}

fn send(id: u32, message: &Message) {
    link::write(&message.encode(id));
}

/// Serves requests until the host asks for the power off.
pub fn serve() {
    let mut server = Server {
        host: Host::new(),
        cells: Vec::new(),
        next: 1,
        ended: Vec::new(),
        adopted: 0,
        turn: 0,
        news: (false, false),
        decoder: Decoder::new(),
        items: Vec::new(),
        vsock: None,
        stored: VecDeque::new(),
        accels: Vec::new(),
        fetched: None,
        scope: None,
        stuck: false,
        inbound: cell::Inbound::new(),
        unpaid: 0,
        ahead: Ahead::default(),
        pace: Pace::new(),
        asks: Turn::new(),
        moving: None,
        opened: None,
        arrived: None,
        waiting: Vec::new(),
        old_counts: None,
    };
    // Cells may talk to the host's network as soon as they start, as their
    // egress policies and the deny floor allow (design D7 of
    // `add-cell-hierarchy`): the host's own addresses are in the floor
    // until `rhizo up` carves endpoints out of it (`floor`).
    server.host.wire_address(10_000_000_000);
    // The file sets the kernel ships are published at start (design D21 of
    // `add-cell-hierarchy`): every domain maps their programs on the same
    // frames, and none learns which another used first.
    let _ = (cell::cpython_files(), cell::dynamic_files());
    crate::vsock::init();
    send(0, &Message::Hello { version: VERSION });
    let mut fast_until = 0;
    loop {
        // Whether cells' bytes may move now, either way.
        let moves = server.pace.is_due() || !server.host.wants_cpu();
        // Reading them has half of a pass, so that the other way has its
        // half.
        let mut reads = if moves { PASS_NS / 2 } else { 0 };
        let (mut moved, mut busy) = (0, false);
        // A transfer in parts has half of the requests' time too.
        let most = ASKS_NS >> u32::from(server.moving.is_some() || !server.waiting.is_empty());
        let start = now_ns();
        // Requests one by one, while they may (design D3 of
        // `requests-leave-the-cpu`), then what else the loop does.
        while now_ns() - start < most {
            let from = now_ns();
            let mut bytes = server.read(reads);
            server.unpaid += bytes;
            reads = reads.saturating_sub(bytes);
            if server.items.is_empty() {
                moved += bytes;
                break;
            }
            busy = true;
            let mut asked = false;
            let mut took = server.shares_of_read();
            for (at, item) in core::mem::take(&mut server.items).into_iter().enumerate() {
                let from = item.is_bytes().then(now_ns);
                asked |= from.is_none();
                let over = server.handle(item);
                if let Some(from) = from {
                    took[at].1 += now_ns() - from;
                }
                if over {
                    // The reply to the power off goes out before the VM does.
                    link::finish(server.vsock, FINISH_NS);
                    accel::report();
                    crate::stack::report();
                    return;
                }
            }
            bytes += server.charge_read(took);
            if asked {
                server.asks.moved((now_ns() - from).saturating_sub(bytes));
            }
            moved += bytes;
        }
        server.reap();
        server
            .host
            .free_counts(&mut server.old_counts, cell::PART_NS);
        server.expire();
        let transfer = server.part() | server.go_on();
        if moves {
            moved += server.flush(PASS_NS.saturating_sub(moved).max(PASS_NS / 2));
            server.pace.moved(moved);
        }
        // A record that waits still needs its cell's row.
        if server.audit() {
            server.forget();
        }
        let now = now_ns();
        if busy || transfer {
            fast_until = now + FAST_FOR_NS;
        }
        let every = if now < fast_until {
            LOOK_FAST_NS
        } else {
            LOOK_SLOW_NS
        };
        // Watched cells' output goes out as soon as they wait for something
        // (an agent's reply, then its read of the next line), else every
        // `OUTPUT_EVERY_NS` (design D3 of `add-interactive-chat`).
        let mut watched = server.with_ports();
        // Whether output or an end waited for room in the queue.
        let mut left = false;
        for e in server.cells.iter().filter(|e| !e.watchers.is_empty()) {
            match e.place {
                Place::Live(cell) => watched.push(publish::Watched::Output(cell)),
                Place::Ended(_) => left = true,
                _ => {}
            }
            left |= e.waits();
        }
        let flush_at = now + OUTPUT_EVERY_NS;
        let Server {
            host,
            decoder,
            items,
            vsock,
            inbound,
            ahead,
            pace,
            asks,
            moving,
            stored,
            ..
        } = &mut server;
        let mut end = None;
        let (on, stores) = (*vsock, !stored.is_empty());
        host.look_every(Some(every));
        host.run_paced(pace, asks, |h, moves, asks| {
            // One that moves does so here while cells run on the other CPUs,
            // ahead of what may end the run: cells' output does at the end
            // of a slice, and the next run would begin with another slice.
            if let Some(m) = moving {
                end = h.part_meanwhile(&mut m.stream, asks);
            }
            let may = h.may_ask(asks);
            let link = &mut |take: &mut dyn FnMut(u8) -> bool| link::read(on, take);
            let waits = cell::frame_waits(decoder, items, link, moves, may);
            if !waits && decoder.in_bytes() {
                // Nothing is read meanwhile, but what waits to go out goes.
                crate::vsock::finish(0);
            }
            waits
                || crate::vsock::connection() != on
                || h.has_finished()
                || (moves
                    && room(OUTPUT_QUEUED) >= ROOM_MIN
                    && (((left || !watched.is_empty()) && now_ns() >= flush_at)
                        || watched.iter().any(|w| w.has_news(h, inbound, ahead))))
                || (room(RECORDS_QUEUED) > 0 && audit::pending())
                || cell::deadline_due()
                || (transfer && h.moves_alone(asks))
                || end.is_some()
                || (transfer && moving.is_none() && may)
                || (stores && cell::volume_news(false))
        });
        if let Some(end) = end {
            server.ended(end);
            fast_until = now_ns() + FAST_FOR_NS;
        }
    }
}

impl Server {
    /// Reads what the host sent up to its next request, cells' bytes for
    /// `most` ns ([`cell::read_frames`]); returns the time those took. Reads
    /// nothing while requests may not be answered, but for the rest of
    /// bytes. A new vsock
    /// connection, even one that replaced another between two looks, is
    /// greeted, and frames go there from then on.
    fn read(&mut self, most: u64) -> u64 {
        let vsock = link::connection();
        if vsock != self.vsock {
            self.vsock = vsock;
            self.decoder = Decoder::new();
            self.inbound.cut_all(&mut self.host);
            self.unpaid = 0;
            self.forget_stored();
            // Their replies would be lost with the connection that asked.
            self.waiting.clear();
            if let Some(m) = self.moving.take() {
                let names = m.names(self);
                self.release_all(&names);
                cut(m, String::from("its connection ended"));
            }
            if vsock.is_some() {
                send(0, &Message::Hello { version: VERSION });
            }
        }
        let asks = self.host.may_ask(&self.asks);
        let link = &mut |take: &mut dyn FnMut(u8) -> bool| link::read(self.vsock, take);
        cell::read_frames(&mut self.decoder, &mut self.items, link, most, asks)
    }

    /// Answers one frame; returns whether the host asked for the power off.
    fn handle(&mut self, item: Item) -> bool {
        let (id, request) = match item {
            Item::Text(_) => return false,
            Item::Bad { id, error } => {
                failed(id, 0, error, String::new());
                return false;
            }
            Item::Frame(frame) => (frame.id, Request::decode(&frame)),
        };
        self.respond(id, request)
    }

    /// Answers request `id`; returns whether it is the power off.
    fn respond(&mut self, id: u32, request: Result<Request, Error>) -> bool {
        let t0 = Counter.cycles();
        self.reap();
        // No reply, whatever becomes of it.
        if let Ok(Request::Bytes { connection, piece }) = &request {
            self.bytes(*connection, piece);
            return false;
        }
        // Behind those that wait, not past them.
        if let Some(scope) = request.as_ref().ok().and_then(transfer_of)
            && (self.moving.is_some() || !self.waiting.is_empty())
        {
            if let Ok(request) = request {
                self.wait(id, scope, request);
            }
            return false;
        }
        self.start(id, request, t0)
    }

    /// [`respond`](Self::respond) past the transfers' queue: request `id`,
    /// which came at cycle `t0`, begins unless it waits for the store.
    fn start(&mut self, id: u32, request: Result<Request, Error>, t0: u64) -> bool {
        let request = match request {
            Ok(request) => match self.take(id, request, t0) {
                Some(request) => request,
                None => return false,
            },
            Err(error) => Err((error, String::new())),
        };
        self.begin(id, request, t0)
    }

    /// Request `id`, which came at cycle `t0`, with all it needs of the
    /// store: a transfer opened if it is one.
    fn begin(&mut self, id: u32, request: Result<Request, (Error, String)>, t0: u64) -> bool {
        let shutdown = request == Ok(Request::Shutdown);
        // A load is asked again once its bytes came.
        let again = request.as_ref().ok().filter(|r| is_load(r)).cloned();
        let names = request.as_ref().map_or(Vec::new(), |r| self.names(r));
        let outcome = request.and_then(|request| self.execute(id, request));
        let ns = timer::cycles_to_ns(Counter.cycles() - t0).unwrap_or(0);
        if let Some((stream, cut)) = self.opened.take() {
            let then = match (outcome, cut, again) {
                (Ok(body), Some(cut), _) => Ok((body, cut)),
                (Ok(_), None, Some(again)) => Err(again),
                (outcome, ..) => {
                    // Not reached: a request that opens a transfer ends there.
                    stream.cut();
                    self.release_all(&names);
                    reply(id, ns, outcome);
                    return shutdown;
                }
            };
            self.moving = Some(Moving {
                id,
                since: now_ns().saturating_sub(ns),
                stream,
                then,
            });
            return shutdown;
        }
        self.release_all(&names);
        reply(id, ns, outcome);
        shutdown
    }

    /// Moves the transfer in progress for what is left of the requests'
    /// time, or [`ASKS_NS`] if no cell wants the CPU; else starts the next
    /// that waits, one a turn. One in progress moves here only if it
    /// [`moves_alone`](Host::moves_alone). Returns whether one moves or waits.
    fn part(&mut self) -> bool {
        if self.moving.is_none() && self.waiting.is_empty() {
            return false;
        }
        let ns = match self.host.any_ready() {
            true => self.asks.left_ns(),
            false => ASKS_NS,
        };
        if ns == 0 || self.moving.is_some() && !self.host.moves_alone(&self.asks) {
            return true;
        }
        let from = now_ns();
        match &mut self.moving {
            Some(m) => {
                if let Some(end) = self.host.part(&mut m.stream, from + ns) {
                    self.ended(end);
                }
            }
            None => {
                // The operator's first; in the order they came.
                let at = self.waiting.iter().position(|w| w.scope.is_none());
                let w = self.waiting.remove(at.unwrap_or(0));
                self.start(w.id, Ok(w.request), Counter.cycles());
            }
        }
        self.asks.moved(now_ns() - from);
        self.moving.is_some() || !self.waiting.is_empty()
    }

    /// Replies to the transfer in progress, whose bytes all moved or which
    /// failed (`end`): a load is asked again with its bytes, its authority
    /// and its placement checked anew; nothing is kept if it is refused.
    fn ended(&mut self, end: Result<(), cell::Transfer>) {
        let m = self.moving.take().expect("in progress");
        let names = m.names(self);
        let Moving {
            id,
            since,
            stream,
            then,
        } = m;
        let outcome = match (then, end) {
            (Ok((body, _)), Ok(())) => Ok(body),
            (Ok((_, cut)), Err(e)) => {
                record_cut(&cut, stream.sent());
                Err(transfer(e))
            }
            (Err(request), Ok(())) => {
                self.arrived = Some(stream.bytes());
                let outcome = self.execute(id, request);
                self.arrived = None;
                outcome
            }
            (Err(_), Err(e)) => Err(transfer(e)),
        };
        self.release_all(&names);
        reply(id, now_ns() - since, outcome);
    }

    /// Puts a save or load asked while another moves in the queue: one of
    /// a scope at most, [`WAITING_MAX`] in all, refused past that. Scoped
    /// ones never take the operator's last place.
    fn wait(&mut self, id: u32, scope: Option<u32>, request: Request) {
        let most = WAITING_MAX - usize::from(scope.is_some());
        let why = if scope.is_some() && self.waiting.iter().any(|w| w.scope == scope) {
            "a transfer of this scope waits already"
        } else if self.waiting.len() >= most {
            "transfers wait already: ask again later"
        } else {
            self.waiting.push(Waiting { id, scope, request });
            return;
        };
        failed(id, 0, Error::Full, String::from(why));
    }

    fn entry(&mut self, id: u32) -> Result<&mut Entry, (Error, String)> {
        let i = self.index(id)?;
        Ok(&mut self.cells[i])
    }

    /// Where host cell `id` is in the table, kept in the order of the
    /// identifiers, which only grow.
    fn index(&self, id: u32) -> Result<usize, (Error, String)> {
        self.cells
            .binary_search_by_key(&id, |e| e.id)
            .map_err(|_| (Error::NoCell, String::new()))
    }

    fn live(&mut self, id: u32) -> Result<u32, (Error, String)> {
        let why = match &self.entry(id)?.place {
            Place::Live(cell) => return Ok(*cell),
            Place::Suspended(_) => String::from("it is suspended"),
            Place::Template(_) => String::from("it is a template"),
            Place::Ended(State::Exited(status)) => format!("it exited with status {status}"),
            Place::Ended(State::Fault) => String::from("it faulted"),
            Place::Ended(_) => String::from("it was killed"),
        };
        Err((Error::NotRunning, why))
    }

    /// Does `request` and audits it: a refusal by the tree, or what the
    /// host administered (design D18). A scoped request is audited by
    /// `scoped`, and the request it carries when that executes it.
    fn execute(&mut self, id: u32, request: Request) -> Outcome {
        if matches!(request, Request::Scoped { .. }) {
            return self.apply(id, request);
        }
        let (name, target) = about(&request);
        let admin = administered(&request);
        let outcome = self.apply(id, request);
        let fetched = self.fetched.take();
        match &outcome {
            Err((error, why))
                if matches!(error, Error::Denied | Error::Invalid)
                    || (*error == Error::Failed && why.starts_with(tree::TOO_COMPLEX)) =>
            {
                audit::caused(
                    Kind::Tree,
                    self.kernel_of(target),
                    0,
                    match target {
                        0 => format!("{name}: {why}"),
                        _ => format!("{name} cell {target}: {why}"),
                    }
                    .as_bytes(),
                )
            }
            // Audited at its end, when it is asked again.
            Ok(_) if self.opened.is_some() => {}
            Ok(body) => {
                if let Some((kind, detail)) = admin {
                    let (cell, detail) = match body {
                        Body::Cell(c) => (*c, detail),
                        Body::Cells(c) if c.len() > 1 => (
                            c[0],
                            format!("{detail}: cells {} to {}", c[0], c[c.len() - 1]),
                        ),
                        Body::Cells(c) => (c.first().copied().unwrap_or(0), detail),
                        _ => (target, detail),
                    };
                    // First: a label, which the host chose, cannot pass for it.
                    let detail = match fetched {
                        Some((n, crc)) => format!("{n} bytes, crc {crc:08x}: {detail}"),
                        None => detail,
                    };
                    let (cell, detail) = (self.kernel_of(cell), detail.as_bytes());
                    let record = |text| audit::record(kind, cell, 0, text);
                    match kind {
                        // Every rule of the floor shows, and all a load gave.
                        _ if kind == Kind::Floor || fetched.is_some() => {
                            rhizo_control::audit::pieces(detail).for_each(record)
                        }
                        _ => record(detail),
                    }
                }
            }
            Err(_) => {}
        }
        outcome
    }

    /// The row of host cell `id`: they are in the order of their numbers.
    fn at(&self, id: u32) -> Option<&Entry> {
        let i = self.cells.binary_search_by_key(&id, |e| e.id).ok()?;
        self.cells.get(i)
    }

    /// The kernel cell of host cell `id` (0 if none).
    fn kernel_of(&self, id: u32) -> u32 {
        self.at(id).map_or(0, |e| e.cell)
    }

    /// The host cell that kernel cell `cell` is or was (0 if none).
    fn host_of(&self, cell: u32) -> u32 {
        if cell == 0 {
            return 0;
        }
        self.cells
            .iter()
            .rev()
            .find(|e| e.cell == cell)
            .map_or(0, |e| e.id)
    }

    /// Sends the host the audit records waiting, its identifiers in place
    /// of the kernel's, with the root of each cell's domain where the
    /// record did not name it, while the queue has room for them. Returns
    /// whether none waits any more.
    fn audit(&self) -> bool {
        loop {
            if room(RECORDS_QUEUED) == 0 {
                return !audit::pending();
            }
            let Some(mut r) = audit::take() else {
                return true;
            };
            if r.domain == 0 {
                r.domain = self.host.tree().root_of(r.cell).unwrap_or(0);
            }
            (r.cell, r.domain) = (self.host_of(r.cell), self.host_of(r.domain));
            send(0, &Message::Audit(r));
        }
    }

    fn apply(&mut self, id: u32, request: Request) -> Outcome {
        match listed(&request) {
            Some((from, list)) => {
                let most = from.map_or(usize::MAX, |_| PART_ENTRIES);
                // Children that memory has no room for are entered by a later
                // request: a part of the cells lists the others, as an
                // operator that looks for what to end needs, and says how
                // many it leaves out. A whole list cannot say it.
                let all = match self.adopt_modules(most) {
                    Err(_)
                        if from.is_some()
                            && matches!(list, Request::List | Request::Usage { .. }) =>
                    {
                        true
                    }
                    all => all.map_err(no_memory)?,
                };
                if !all {
                    // More to enter before the first row: asked again.
                    return Ok(Body::Part {
                        next: 0,
                        end: u32::MAX,
                        left_out: 0,
                        body: Box::new(match list {
                            Request::List => Body::List(Vec::new()),
                            Request::Grants(_) => Body::Grants(Vec::new()),
                            Request::Usage { .. } => Body::Usage(Vec::new()),
                            _ => Body::Approvals(Vec::new()),
                        }),
                    });
                }
            }
            None if matches!(
                request,
                Request::Modules | Request::UnloadModule { .. } | Request::ModuleRequests
            ) =>
            {
                self.adopt_modules(usize::MAX).map_err(no_memory)?;
            }
            None => {}
        }
        match request {
            Request::Run(run) => self.run(id, run),
            Request::List => self.list(None, None),
            Request::From { from, request } => match *request {
                Request::List => self.list(Some(from), None),
                Request::Grants(cell) => self.grants(cell, Some(from)),
                _ => self.approvals(Some(from)),
            },
            Request::Suspend(target) => {
                let cell = self.live(target)?;
                let snapshot = self
                    .host
                    .suspend(cell)
                    .ok_or((Error::NoMemory, String::from("the snapshot does not fit")))?;
                let bytes = snapshot.held_bytes();
                self.reap();
                self.entry(target)?.place = Place::Suspended(snapshot);
                Ok(Body::Bytes(bytes))
            }
            Request::Resume(target) => self.resume(target),
            Request::Fork {
                cell: target,
                n,
                placement,
                watch,
            } => {
                if n == 0 || n > MAX_FORK {
                    return Err((Error::Failed, format!("from 1 to {MAX_FORK} children")));
                }
                let template = match self.entry(target)?.place {
                    Place::Template(template) => Some(template),
                    _ => None,
                };
                let to = match (template, placement.is_root()) {
                    (_, true) => None,
                    (Some(_), false) => Some(self.target(&placement)?),
                    (None, false) => {
                        return Err((
                            Error::Invalid,
                            String::from(
                                "a running cell's copies are its siblings: only a template's \
                                 are placed",
                            ),
                        ));
                    }
                };
                let children = match template {
                    Some(template) => self.copies_of(template, n),
                    None => {
                        let cell = self.live(target)?;
                        self.host.fork(cell, n as usize)
                    }
                }
                .ok_or_else(|| (Error::NoMemory, self.no_room(target, n)))?;
                if let (Some((parent, spec)), Some(template)) = (to, template) {
                    // Each copy keeps a number unlike its template's.
                    let skip = self.host.tree().get(template).map_or(0, |n| n.pid());
                    for &child in &children {
                        if let Err(e) = self.host.place(child, parent, spec.clone(), skip) {
                            for &child in &children {
                                self.host.kill(child);
                            }
                            self.reap();
                            return Err(tree::tree_error(e));
                        }
                    }
                }
                let image = self.entry(target)?.image.clone();
                // Copies are siblings.
                let root = children.first().and_then(|&c| self.domain_of(c));
                let ids: Vec<u32> = children
                    .into_iter()
                    .map(|child| self.add(image.clone(), child, root))
                    .collect();
                if watch {
                    for &child in &ids {
                        self.entry(child)?.watchers.push(id);
                    }
                }
                Ok(Body::Cells(ids))
            }
            Request::KillTree(target) => self.kill_tree(target),
            Request::Signal {
                cell, sig, tree, ..
            } => self.signal(cell, sig, tree),
            Request::SuspendTree(target) => self.suspend_tree(target),
            Request::ResumeTree(target) => self.resume_tree(target),
            Request::Reparent { cell, to, cpus } => self.reparent(cell, to, cpus),
            Request::Approvals => self.approvals(None),
            Request::Answer {
                id: n,
                approve,
                shown,
            } => self.answer(n, approve, shown),
            Request::Policy {
                cell,
                egress,
                ceiling,
            } => self.policy(cell, &egress, ceiling.as_ref()),
            Request::Limits {
                cell,
                limits,
                budgets,
            } => self.limits(cell, &limits, budgets),
            Request::Scoped {
                root,
                save,
                request,
            } => self.scoped(id, root, save, *request),
            Request::Floor {
                deny,
                carved,
                index,
            } => {
                let (deny, carved) = (tree::floor_rules(&deny)?, tree::floor_rules(&carved)?);
                let index = tree::floor_rules(&index)?;
                (crate::cell::set_floor(&deny, &carved) && crate::cell::set_index(&index))
                    .then_some(Body::None)
                    .ok_or_else(|| (Error::Invalid, String::from("the floor does not fit")))
            }
            Request::Kill(target) => {
                let entry = self.entry(target)?;
                match core::mem::replace(&mut entry.place, Place::Ended(State::Killed)) {
                    Place::Live(cell) => {
                        self.host.kill(cell);
                        self.reap_as(audit::record);
                    }
                    Place::Suspended(snapshot) => {
                        self.end_suspended(target, &snapshot);
                    }
                    Place::Template(template) => {
                        self.host.drop_template(template);
                        ended(audit::record, template, State::Killed);
                        self.end(target, State::Killed);
                    }
                    // Killing a cell that ended forgets it, once those who
                    // watch it have its output and its end.
                    Place::Ended(state) => {
                        entry.place = Place::Ended(state);
                        self.flush(PASS_NS);
                        // No room for the rest of its output.
                        self.tell_end(target);
                        self.cut_ports(target);
                        self.cells.retain(|e| e.id != target);
                        self.ended.retain(|&id| id != target);
                    }
                }
                Ok(Body::None)
            }
            Request::Output(target) => {
                let watchers = &mut self.entry(target)?.watchers;
                if watchers.len() >= WATCHERS {
                    return Err((Error::Invalid, String::from("too many watchers")));
                }
                watchers.push(id);
                Ok(Body::None)
            }
            // Listed or not, gone or not: an end racing the cell's is no
            // error. One lookup a cell, the table in order of identifier
            // (design D1 of `end-watches`).
            Request::Unwatch { id: watch, cells } => {
                for cell in cells {
                    if let Ok(i) = self.cells.binary_search_by_key(&cell, |e| e.id) {
                        self.cells[i].watchers.retain(|&w| w != watch);
                    }
                }
                Ok(Body::None)
            }
            Request::WriteFile { cell, path, data } => {
                let cell = self.live(cell)?;
                if self.host.write_file(cell, &path, &data) {
                    Ok(Body::None)
                } else {
                    Err((Error::Failed, String::from("cannot write the file")))
                }
            }
            Request::Connect { cell, port } => self.connect(id, cell, port),
            Request::Bytes { .. } => refuse(Error::Invalid), // taken by `handle`
            Request::Volumes => Ok(volumes::made()),
            // Done by now (`volumes::Server::ready`).
            Request::VolumeCreate { .. } | Request::VolumeRemove(_) => Ok(Body::None),
            Request::Usage { from, cell } => self.usage(from, cell, None),
            Request::Stats => Ok(Body::Stats(self.stats())),
            Request::Shutdown => {
                // No cell runs again: what they wrote stays.
                self.host.commit_all();
                Ok(Body::None)
            }
            Request::Input { cell, data } => self.input(cell, Some(&data)),
            Request::CloseInput(cell) => self.input(cell, None),
            Request::Freeze(target) => {
                let cell = self.live(target)?;
                let out = self.host.take_output(cell).unwrap_or_default();
                self.entry(target)?.keep(&out);
                if !self.host.freeze(cell) {
                    // It ended meanwhile, or memory is short.
                    self.reap();
                    self.live(target)?;
                    let what = match self.host.is_parked(cell) {
                        true => "the page tables it gave up while it slept",
                        false => "the pages its resume left for later",
                    };
                    return Err((Error::NoMemory, format!("no room for {what}")));
                }
                self.entry(target)?.place = Place::Template(cell);
                Ok(Body::None)
            }
            Request::Publish { cell, attest } => self.publish(cell, attest),
            Request::Withdraw(target) => {
                let template = self.template_of(target)?;
                match self.host.withdraw(template) {
                    true => Ok(Body::None),
                    false => Err((
                        Error::Invalid,
                        format!("template {target} is not published"),
                    )),
                }
            }
            Request::Save {
                cell,
                host,
                track,
                since,
            } => match (track, since) {
                (false, None) => self.save(cell, host, false),
                _ => self.save_tracked(cell, host, track, since),
            },
            Request::SaveViews { cell, host } => self.save(cell, host, true),
            Request::SaveTree { cell, host } => self.save_tree(cell, host),
            Request::Load {
                size,
                template,
                host,
                placement,
                bind,
                bind_accel,
                bind_volume,
            } => {
                // A bundle is loaded from here, past `load`'s frame: a
                // debug build's stack holds the deeper path of its members.
                self.accel_bindable(template, &bind_accel)?;
                if template && !bind_volume.is_empty() {
                    return Err((
                        Error::Invalid,
                        String::from(
                            "a template takes no volume: grant its copies theirs once they run",
                        ),
                    ));
                }
                let Some(bytes) = self.fetch(size, template, host, &placement, &bind)? else {
                    return Ok(Body::Bytes(0)); // replied to at the end
                };
                match bytes.starts_with(rhizo_snapshot::bundle::MAGIC) {
                    true => self.load_tree(
                        &bytes,
                        template
                            || !placement.is_root()
                            || !bind.is_empty()
                            || !bind_accel.is_empty(),
                        &bind_volume,
                    ),
                    false => {
                        let binds = (bind, bind_accel, bind_volume);
                        self.load(bytes, template, placement, binds)
                    }
                }
            }
            Request::Grant {
                to,
                object,
                rights,
                label,
            } => self.grant(to, &object, rights, &label),
            Request::Revoke(grant) => self.revoke(grant),
            Request::Grants(cell) => self.grants(cell, None),
            Request::Accel {
                name,
                models,
                budget,
                key,
            } => self.register_accel(name, &models, budget, key),
            Request::Accels => self.accels(),
            Request::LoadModule {
                template,
                ref name,
                ref version,
                ref digest,
                unsigned,
                ref egress,
                min,
            } => self.load_module(template, name, version, digest, unsigned, egress, min),
            Request::Modules => self.modules(),
            Request::UnloadModule {
                ref name,
                ref version,
                kill,
            } => self.unload_module(name, version, kill),
            Request::ModuleRequests => {
                // Room for the reply before anything is forgotten.
                let mut room: Vec<u8> = Vec::new();
                if room
                    .try_reserve_exact(8 * rhizo_control::cell::LOCKFILES_TAKEN)
                    .is_err()
                {
                    return Err((Error::NoMemory, String::from("the reply does not fit")));
                }
                drop(room);
                let taken = self.host.take_lockfiles().into_iter();
                let rows = taken.map(|m| rhizo_control::ModuleRequest {
                    cell: self.host_id(m.cell),
                    ..m
                });
                Ok(Body::ModuleRequests(rows.collect()))
            }
        }
    }

    /// Enters the cell `template` holds as module `name` at `version` in
    /// the kernel's table (task 2.2 of `add-cell-modules`). Its own
    /// function, like every request's, keeps `apply`'s stack frame small.
    #[allow(clippy::too_many_arguments)]
    fn load_module(
        &mut self,
        template: u32,
        name: &[u8],
        version: &[u8],
        digest: &[u8; 64],
        unsigned: bool,
        egress: &rhizo_control::Egress,
        min: rhizo_control::Limits,
    ) -> Outcome {
        let kept = self.template_of(template)?;
        let egress = tree::egress_of(egress)?;
        let min = cap::Limits {
            memory: min.memory,
            cpu_ns: min.cpu_ns,
            sockets: min.sockets,
            cells: min.cells,
        };
        match self
            .host
            .load_module(kept, name, version, digest, unsigned, egress, min)
        {
            Ok(()) => Ok(Body::None),
            Err(cap::Error::Exists) => Err((
                Error::Invalid,
                String::from("a module of that name and version is loaded: unload it first"),
            )),
            Err(_) => Err((
                Error::Invalid,
                String::from("its name and version are labels ([A-Za-z0-9._-], at most 64 bytes)"),
            )),
        }
    }

    /// The kernel's module table, templates and children by the host's
    /// identifiers.
    fn modules(&mut self) -> Outcome {
        let rows = self.host.module_table().into_iter().map(|m| ModuleInfo {
            template: self.host_id(m.template),
            children: m.children.iter().map(|&c| self.host_id(c)).collect(),
            ..m
        });
        Ok(Body::Modules(rows.collect()))
    }

    /// Drops module `name` at `version` from the kernel's table (task 2.2
    /// of `add-cell-modules`), and its template with it when no other
    /// module uses it; with `kill`, ends its children: replies those
    /// ended, by the host's identifiers.
    fn unload_module(&mut self, name: &[u8], version: &[u8], kill: bool) -> Outcome {
        let (template, children) = self.host.unload_module(name, version).ok_or_else(|| {
            (
                Error::Invalid,
                format!(
                    "no module {} at version {} is loaded",
                    String::from_utf8_lossy(name),
                    String::from_utf8_lossy(version)
                ),
            )
        })?;
        let mut gone = Vec::new();
        if kill {
            for cell in children {
                gone.push(self.host_id(cell));
                self.host.kill(cell);
            }
            self.reap_as(audit::record);
        }
        let id = self.host_id(template);
        if template != 0 && id != 0 {
            self.host.drop_template(template);
            ended(audit::record, template, State::Killed);
            self.end(id, State::Killed);
        }
        Ok(Body::Cells(gone))
    }

    /// Resumes suspended cell `target` under its identifier; a loaded one
    /// then takes the placement it was loaded with, or, if the tree
    /// refuses it, is suspended again (a root) and the reply says why.
    fn resume(&mut self, target: u32) -> Outcome {
        // The accelerator handles its sessions take, while its device is
        // there.
        let binds = self.accel_binds(target)?;
        // And the volumes, attached by now.
        let pending = self.at(target).and_then(|e| e.pending.as_ref());
        let volumes = volumes::host_binds(pending.map_or(&[], |p| &p.bind_volume));
        let entry = self.entry(target)?;
        let snapshot = match core::mem::replace(&mut entry.place, Place::Ended(State::Killed)) {
            Place::Suspended(snapshot) => snapshot,
            other => {
                entry.place = other;
                return refuse(Error::NotSuspended);
            }
        };
        // A CPU profile this CPU cannot keep: it stays suspended (design D5
        // of `add-cpu-profile`).
        if let Err(why) = Host::cpu_kept(&snapshot) {
            entry.place = Place::Suspended(snapshot);
            return Err((Error::Failed, why));
        }
        // The labels it may be bound under: what its snapshot records.
        let recorded = entry
            .pending
            .as_ref()
            .filter(|p| !p.bind.is_empty())
            .map(|_| snapshot.handles());
        let mut bound = cell::Binds {
            accels: &binds,
            volumes: &volumes,
            ..cell::Binds::default()
        };
        let resumed = match binds.is_empty() && volumes.is_empty() {
            true => self.host.resume(snapshot, Resume::Lazy, true, false),
            false => self
                .host
                .resume_bound(snapshot, Resume::Lazy, true, false, &mut bound),
        };
        let cell = match resumed {
            Ok(cell) => cell,
            Err(snapshot) => {
                self.entry(target)?.place = Place::Suspended(snapshot);
                let full = || (Error::NoMemory, String::from("the cell does not fit"));
                return Err(volumes::refused_volume(&bound).unwrap_or_else(full));
            }
        };
        self.inbound.resumed(self.kernel_of(target), cell);
        let entry = self.entry(target)?;
        (entry.place, entry.cell) = (Place::Live(cell), cell);
        let counted = entry.counted;
        if counted.is_some_and(|before| !self.host.count_on(cell, &before)) {
            self.entry(target)?.counted = None;
        }
        let entry = self.entry(target)?;
        let Some(pending) = entry.pending.take() else {
            return Ok(Body::None);
        };
        if let Err((error, why)) =
            self.accel_bound(target, cell, &pending.bind_accel, bound.accel_refused)
        {
            let left = self.suspend_unplaced(target, cell, pending)?;
            return Err((error, format!("{why}; the cell is {left}")));
        }
        if let Some(placement) = &pending.placement {
            let placed = self.target(placement).and_then(|(parent, spec)| {
                self.host
                    .place(cell, parent, spec, pending.skip)
                    .map_err(tree::tree_error)
            });
            if let Err((error, why)) = placed {
                let left = self.suspend_unplaced(target, cell, pending)?;
                return Err((error, format!("{why}; the cell is {left}")));
            }
        }
        let recorded = recorded.unwrap_or_default();
        if let Err((error, why)) = self.bind(target, cell, &recorded, &pending.bind) {
            self.unbind_volumes(cell);
            let left = self.suspend_again(target, cell)?;
            return Err((
                error,
                format!("{why}; the cell is {left}, holding no handle"),
            ));
        }
        if !volumes.is_empty() {
            self.audit_volumes(&[cell], " (bound at load)");
        }
        Ok(match bound.newer.is_empty() {
            true => Body::None,
            false => Body::Newer {
                cells: Vec::from([target]),
                volumes: bound.newer,
            },
        })
    }

    /// Suspends host cell `target`, kernel cell `cell`, again after its
    /// resume was refused what it was loaded with: what it is now.
    fn suspend_again(&mut self, target: u32, cell: u32) -> Result<&'static str, (Error, String)> {
        Ok(match self.host.suspend(cell) {
            Some(snapshot) => {
                self.reap();
                self.entry(target)?.place = Place::Suspended(snapshot);
                "suspended again"
            }
            None => "running",
        })
    }

    /// [`suspend_again`](Self::suspend_again) before the cell got its
    /// place: it waits for the same one, without its bindings. One that was
    /// to have a parent never runs outside it: what cannot be suspended is
    /// ended.
    fn suspend_unplaced(
        &mut self,
        target: u32,
        cell: u32,
        pending: Pending,
    ) -> Result<&'static str, (Error, String)> {
        self.unbind_volumes(cell);
        let left = self.suspend_again(target, cell)?;
        let suspended = matches!(self.entry(target)?.place, Place::Suspended(_));
        if pending.placement.is_none() {
            return Ok(left);
        }
        if !suspended {
            self.host.kill(cell);
            return Ok("ended: it could not be suspended again");
        }
        self.entry(target)?.pending = Some(Pending {
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
            ..pending
        });
        Ok("suspended again, without its bindings")
    }

    /// The kernel's identifier of template `target`.
    fn template_of(&mut self, target: u32) -> Result<u32, (Error, String)> {
        match self.entry(target)?.place {
            Place::Template(template) => Ok(template),
            _ => Err((Error::Invalid, format!("cell {target} is not a template"))),
        }
    }

    /// Publishes template `target` (design D21 of `add-cell-hierarchy`):
    /// refused if its cell reached the network card and the host does not
    /// attest (`attest`) that it holds no secret. `Host::publish` asks
    /// `Host::may_publish`, which audits the attestation or the refusal
    /// (design D18).
    fn publish(&mut self, target: u32, attest: bool) -> Outcome {
        let template = self.template_of(target)?;
        match self.host.publish(template, attest) {
            Ok(()) => Ok(Body::None),
            Err(cell::Refused::MayHoldSecret) => Err((
                Error::Denied,
                String::from(
                    "its cell reached the network card and may hold a secret: publish it with \
                     --attest only if it holds none",
                ),
            )),
            Err(cell::Refused::NoTemplate) => refuse(Error::NoCell),
        }
    }

    /// Why `n` copies of `target` were refused: the memory their limits
    /// reserve and what is left, if that is what they do not fit in.
    fn no_room(&self, target: u32, n: u32) -> String {
        let domain = self.at(target).and_then(|e| self.host.domain(e.cell));
        if domain.is_some_and(|d| self.host.tree().numbers_left(d) < n) {
            return String::from(tree::NO_NUMBER);
        }
        let one = self
            .at(target)
            .and_then(|e| self.host.tree().get(e.cell))
            .filter(|cell| cell.is_root())
            .map_or(0, |cell| cell.limits().reservation().memory);
        let left = memory::free_for_cells() * FRAME_SIZE;
        let all = one.saturating_mul(n.into());
        match all > left {
            true => format!(
                "{n} children need {} MiB, {} each, and {} are left",
                all.div_ceil(1 << 20),
                one.div_ceil(1 << 20),
                left >> 20
            ),
            false => String::from("the children do not fit"),
        }
    }

    /// Cells made from template `template`, all or none.
    fn copies_of(&mut self, template: u32, n: u32) -> Option<Vec<u32>> {
        let mut children = Vec::new();
        for _ in 0..n {
            match self.host.spawn_from_template(template, true, false) {
                Some(child) => children.push(child),
                None => {
                    for child in children {
                        self.host.kill(child);
                    }
                    self.reap();
                    return None;
                }
            }
        }
        Some(children)
    }

    /// Sends the snapshot of suspended cell or template `target` to the
    /// host (design D2 of `snapshots-on-disk`), with the live views it
    /// receives exported as snapshot views if `views` (design D11 of
    /// `add-cell-hierarchy`).
    fn save(&mut self, target: u32, to: rhizo_control::Host, views: bool) -> Outcome {
        let full = || (Error::NoMemory, String::from("the file does not fit"));
        let at = self
            .cells
            .iter()
            .position(|e| e.id == target)
            .ok_or((Error::NoCell, String::new()))?;
        let cell = self.cells[at].cell;
        let bytes = match &mut self.cells[at].place {
            Place::Suspended(snapshot) => {
                self.host.record_suspended(snapshot, cell);
                if !self.host.record_signals(snapshot, cell) {
                    return Err(full());
                }
                let size = snapshot.held_bytes();
                if !cell::cells_may_take(size) {
                    return Err(full());
                }
                match views {
                    true => self.host.export_with_views(snapshot).ok_or_else(full)?,
                    false => snapshot.export(&crate::memory::DirectMap, crate::arch::mem::crc32c),
                }
            }
            &mut Place::Template(template) => {
                let mut snapshot = self.host.template_snapshot(template).ok_or_else(full)?;
                if !cell::record_durable(&mut snapshot) {
                    return Err(full());
                }
                match views {
                    true => self.host.export_with_views(&snapshot).ok_or_else(full)?,
                    false => snapshot.export(&crate::memory::DirectMap, crate::arch::mem::crc32c),
                }
            }
            _ => {
                return Err((
                    Error::NotSuspended,
                    String::from("only a suspended cell or a template is saved"),
                ));
            }
        };
        let how = if views { "save --with-views" } else { "save" };
        let n = bytes.len() as u64;
        self.send(how, target, to, bytes)?;
        Ok(Body::Bytes(n))
    }

    /// Sends the host the `bytes` of a save (`how`) of host cell `target`,
    /// once its record left the VM (design D1 and D7 of
    /// `record-saves-in-the-kernel`): refused, and no byte sent, if that
    /// record cannot be kept. A transfer that fails is recorded too (D2).
    fn send(
        &mut self,
        how: &str,
        target: u32,
        to: rhizo_control::Host,
        bytes: Vec<u8>,
    ) -> Result<(), (Error, String)> {
        let cell = self.kernel_of(target);
        let n = bytes.len();
        // What every file ends in.
        let crc = bytes.last_chunk().map_or(0, |&crc| u32::from_le_bytes(crc));
        let [a, b, c, d] = to.ip;
        let scope = self
            .scope
            .map_or(String::new(), |root| format!(", scoped to cell {root}"));
        let detail = format!(
            "{how} of cell {target}, {n} bytes, crc {crc:08x}, to {a}.{b}.{c}.{d}:{}{scope}",
            to.port
        );
        let _ = self.audit(); // makes room for it
        let kept = audit::recorded(Kind::Saved, cell, 0, detail.as_bytes());
        let wait = if self.stuck { STUCK_NS } else { FINISH_NS };
        let sent = self.audit() || (link::finish(self.vsock, wait) && self.audit());
        self.stuck = !(sent && link::finish(self.vsock, wait));
        if !kept || self.stuck {
            return Err((
                Error::Failed,
                String::from("the audit log is full: no save goes unrecorded"),
            ));
        }
        let cut = Cut {
            target,
            cell,
            n,
            crc,
        };
        match cell::Stream::sending(to.ip, to.port, to.token, bytes) {
            Ok(stream) => {
                self.opened = Some((stream, Some(cut)));
                Ok(())
            }
            Err(e) => {
                record_cut(&cut, 0);
                Err(transfer(e))
            }
        }
    }

    /// A tracked or diff save of suspended cell `target` (design D2 of
    /// `diff-save`): a diff names the cell's last tracked save, else it is
    /// refused and nothing is sent; with `track`, the save draws a new
    /// export id and the cell's pages are clean from it on. A template is
    /// never tracked: its copies would share its marks.
    fn save_tracked(
        &mut self,
        target: u32,
        to: rhizo_control::Host,
        track: bool,
        since: Option<u64>,
    ) -> Outcome {
        let full = || (Error::NoMemory, String::from("the file does not fit"));
        let at = self
            .cells
            .iter()
            .position(|e| e.id == target)
            .ok_or((Error::NoCell, String::new()))?;
        let Entry {
            cell,
            place,
            tracked,
            ..
        } = &mut self.cells[at];
        let Place::Suspended(snapshot) = place else {
            return Err((
                Error::NotSuspended,
                String::from("only a suspended cell is saved with tracking or as a diff"),
            ));
        };
        if since.is_some_and(|since| since == 0 || since != *tracked) {
            return Err((
                Error::NotTracked,
                String::from("not the cell's last tracked save: save it whole"),
            ));
        }
        self.host.record_suspended(snapshot, *cell);
        if !self.host.record_signals(snapshot, *cell) {
            return Err(full());
        }
        if !cell::cells_may_take(snapshot.held_bytes()) {
            return Err(full());
        }
        let id = track.then(|| {
            let mut id = [0; 8];
            while id == [0; 8] {
                cell::random_bytes(&mut id);
            }
            u64::from_le_bytes(id)
        });
        let (mem, crc) = (&crate::memory::DirectMap, crate::arch::mem::crc32c);
        let bytes = snapshot.export_tracked(mem, crc, id, since);
        // Its pages are clean from this save on, whether the host gets it
        // or not: an id the host never got is never named.
        if let Some(id) = id {
            *tracked = id;
        }
        let how = match (track, since) {
            (true, None) => "save --track",
            (true, Some(_)) => "save --track --since",
            (false, _) => "save --since",
        };
        let n = bytes.len() as u64;
        self.send(how, target, to, bytes)?;
        Ok(match id {
            Some(export_id) => Body::Saved {
                bytes: n,
                export_id,
            },
            None => Body::Bytes(n),
        })
    }

    /// Opens the transfer of the `size` bytes of a load from the host, once
    /// its placement and bindings are checked (design D2 of
    /// `snapshots-on-disk`); its bytes once they came, checked again.
    fn fetch(
        &mut self,
        size: u64,
        template: bool,
        from: rhizo_control::Host,
        placement: &Placement,
        bind: &[rhizo_control::Bind],
    ) -> Result<Option<Vec<u8>>, (Error, String)> {
        // A placement is checked before any byte moves; its parent again
        // when it applies. So are the cells labels are bound to.
        if !placement.is_root() {
            self.target(placement)?;
        }
        if !bind.is_empty() {
            if template {
                return Err((
                    Error::Invalid,
                    String::from(
                        "a template holds no handle: grant its copies theirs once they run",
                    ),
                ));
            }
            for b in bind {
                self.node_of(b.cell)?;
            }
        }
        // One to be a root waits for no cell, whatever else it is given.
        if placement.parent != 0 && !template {
            self.may_wait(placement.parent, size, cap::HOST)?;
        }
        if let Some(bytes) = self.arrived.take() {
            self.fetched = bytes
                .last_chunk()
                .map(|&crc| (bytes.len(), u32::from_le_bytes(crc)));
            return Ok(Some(bytes));
        }
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let mut bytes = Vec::new();
        if !cell::cells_may_take(size as u64) || bytes.try_reserve_exact(size).is_err() {
            return Err((Error::NoMemory, format!("{size} bytes do not fit")));
        }
        let stream = cell::Stream::fetching(from.ip, from.port, from.token, size, bytes)
            .map_err(transfer)?;
        self.opened = Some((stream, None));
        Ok(None)
    }

    /// Validates the snapshot `bytes` and makes it a suspended cell or a
    /// template under the next identifier (design D2 to D4 of
    /// `snapshots-on-disk`).
    fn load(
        &mut self,
        bytes: Vec<u8>,
        template: bool,
        placement: Placement,
        (bind, bind_accel, bind_volume): (
            Vec<rhizo_control::Bind>,
            Vec<rhizo_control::AccelGrant>,
            Vec<rhizo_control::VolumeBind>,
        ),
    ) -> Outcome {
        // A delta file loads against its base module (design D4 of
        // `add-cell-modules`).
        let mut snapshot = self.host.read_snapshot(bytes).map_err(refused)?;
        // A CPU profile this CPU cannot keep, said before anything is made
        // (design D5 of `add-cpu-profile`).
        Host::cpu_kept(&snapshot).map_err(|why| (Error::BadSnapshot, why))?;
        // It gets no more than a cell the host starts (design D4); asking
        // for more is audited (design D18 of `add-cell-hierarchy`).
        let asked = snapshot.state().quota;
        snapshot.cap_quota(Quota::DEFAULT);
        let narrowed = snapshot.state().quota != asked;
        // Under a parent, its placement alone gives its limits.
        if !placement.is_root() {
            cell::to_place(&mut snapshot);
        }
        let source = snapshot.tree().pid;
        let binds = !bind.is_empty() || !bind_accel.is_empty() || !bind_volume.is_empty();
        if binds {
            let handles = snapshot.handles();
            grants::recorded(&handles, &bind)?;
            accel::recorded(&handles, &bind_accel)?;
            volumes::recorded(&handles, &bind_volume)?;
        }
        let (place, cell, pending) = if template {
            let t = self
                .host
                .load_template(snapshot)
                .map_err(|_| (Error::NoMemory, String::from("the template does not fit")))?;
            if !placement.is_root() {
                let skip = self.host.tree().get(t).map_or(0, |n| n.pid());
                let placed = self.target(&placement).and_then(|(parent, spec)| {
                    self.host
                        .place(t, parent, spec, skip)
                        .map_err(tree::tree_error)
                });
                if let Err(e) = placed {
                    self.host.drop_template(t);
                    return Err(e);
                }
            }
            (Place::Template(t), t, None)
        } else {
            let more = !placement.is_root() || binds;
            let pending = more.then(|| Pending {
                placement: (!placement.is_root()).then_some(placement),
                skip: source,
                bind,
                bind_accel,
                bind_volume,
            });
            (Place::Suspended(snapshot), 0, pending)
        };
        let id = self.next;
        self.next += 1;
        let parent = pending.as_ref().and_then(|p| p.placement.as_ref());
        let root = match (template, parent) {
            (true, _) => self.domain_of(cell),
            (false, Some(p)) => self.at(p.parent).map(|e| e.root),
            (false, None) => None,
        };
        self.enter(Entry {
            id,
            image: b"loaded".to_vec(),
            place,
            cell,
            root: root.unwrap_or(id),
            out: Vec::new(),
            cut: 0,
            lost: 0,
            watchers: Vec::new(),
            pending,
            tracked: 0,
            signal: None,
            counted: None,
        });
        if narrowed {
            audit::caused(
                Kind::Narrowed,
                cell,
                0,
                format!(
                    "loaded as cell {id}: its memory, CPU time, files or sockets cut to what a \
                     cell the host starts gets"
                )
                .as_bytes(),
            );
        }
        Ok(Body::Cell(id))
    }

    /// Sends a bundle of the subtree of `target` to the host: every cell
    /// of it suspended, each member's snapshot with its place and the
    /// channels between members (design D13 of `add-cell-hierarchy`,
    /// subtree snapshots). The cells stay as they were.
    fn save_tree(&mut self, target: u32, to: rhizo_control::Host) -> Outcome {
        let top = self.node_of(target)?;
        let sub = self.host.tree().subtree(top).map_err(tree::tree_error)?;
        // The entries of the members, parents first, as the bundle has them.
        let mut at = Vec::with_capacity(sub.len());
        for &c in &sub {
            let k = self.cells.iter().position(|e| e.cell == c);
            match k.map(|k| (k, &self.cells[k].place)) {
                Some((k, Place::Suspended(_))) => at.push(k),
                _ => {
                    return Err((
                        Error::NotSuspended,
                        format!(
                            "cell {} of the subtree is not suspended: suspend the subtree \
                             first (`suspend --tree`)",
                            self.host_id(c)
                        ),
                    ));
                }
            }
        }
        let mut members = Vec::with_capacity(at.len());
        for &k in &at {
            let e = &mut self.cells[k];
            if let Place::Suspended(s) =
                core::mem::replace(&mut e.place, Place::Ended(State::Killed))
            {
                members.push((e.cell, s));
            }
        }
        let bytes = self.host.bundle(&mut members);
        for (&k, (_, s)) in at.iter().zip(members) {
            self.cells[k].place = Place::Suspended(s);
        }
        let bytes = bytes.ok_or((Error::NoMemory, String::from("the file does not fit")))?;
        let n = bytes.len() as u64;
        self.send("save --tree", target, to, bytes)?;
        Ok(Body::Bytes(n))
    }

    /// Loads `bytes`, a bundle, whole or not at all: its members run under
    /// the next identifiers, its root a root (design D13 of
    /// `add-cell-hierarchy`). Refused if the load asked for more (`more`:
    /// a template, a placement or bindings).
    fn load_tree(
        &mut self,
        bytes: &[u8],
        more: bool,
        bind_volume: &[rhizo_control::VolumeBind],
    ) -> Outcome {
        if more {
            return Err((
                Error::Invalid,
                String::from(
                    "a subtree's file loads as running cells, its root a root: no --template, \
                     placement, --bind or --bind-accel",
                ),
            ));
        }
        let volumes = volumes::host_binds(bind_volume);
        let mut bound = cell::Binds {
            volumes: &volumes,
            ..cell::Binds::default()
        };
        let loaded = self.host.load_bundle(bytes, &mut bound);
        if let Some(refused) = volumes::refused_volume(&bound) {
            return Err(refused);
        }
        let newer = bound.newer;
        let cells = loaded.map_err(|e| {
            let why = match e {
                BundleError::Bundle(FormatError::NoMemory) => {
                    return refused(FormatError::NoMemory);
                }
                BundleError::Bundle(FormatError::BadTree) => {
                    String::from("its tree is malformed, or a member does not fit under its parent")
                }
                BundleError::Bundle(FormatError::Version(v)) => format!(
                    "bundle format version {v}; this kernel reads version {}",
                    rhizo_snapshot::bundle::VERSION
                ),
                BundleError::Bundle(e) => describe(e),
                BundleError::Member(k, e) => format!("member {k}: {}", describe(e)),
            };
            (Error::BadSnapshot, why)
        })?;
        if !volumes.is_empty() {
            self.audit_volumes(&cells, " (bound at load)");
        }
        let top = self.next;
        let ids = cells
            .into_iter()
            .map(|c| self.add(b"loaded".to_vec(), c, Some(top)))
            .collect();
        Ok(match newer.is_empty() {
            true => Body::Cells(ids),
            false => Body::Newer {
                cells: ids,
                volumes: newer,
            },
        })
    }

    /// Writes into a cell's standard input, or closes it (design D1 of
    /// `add-interactive-chat`).
    fn input(&mut self, target: u32, data: Option<&[u8]>) -> Outcome {
        let cell = self.live(target)?;
        match self.host.input(cell, data) {
            Some(Ok(())) => Ok(Body::None),
            Some(Err(e)) => Err(match e {
                rhizo_fs::Error::BadFd => (
                    Error::Failed,
                    String::from("the cell has no input from the host, or it was closed"),
                ),
                rhizo_fs::Error::Pipe => (
                    Error::Failed,
                    String::from("the cell closed its standard input"),
                ),
                rhizo_fs::Error::Again => (
                    Error::Failed,
                    format!(
                        "the cell's input is full ({} KiB unread)",
                        rhizo_fs::PIPE_CAP >> 10
                    ),
                ),
                _ => (Error::NoMemory, String::new()),
            }),
            None => refuse(Error::NotRunning),
        }
    }

    fn run(&mut self, id: u32, run: Run) -> Outcome {
        // A builder is a root of its own domain holding nothing from any
        // cell (design D5 of `add-cell-modules`).
        if run.builder
            && (run.placement.parent != 0 || !run.accel.is_empty() || run.modules.is_some())
        {
            return Err((
                Error::Invalid,
                String::from("a builder is a root, with no accelerator or module policy"),
            ));
        }
        // Checked before the cell is made; nothing to do for a root with
        // the defaults, as every cell before version 4.
        let to = if run.placement.is_root() {
            None
        } else {
            Some(self.target(&run.placement)?)
        };
        let image = cell::find_image(&run.image)
            .filter(|i| !i.is_empty())
            .ok_or((Error::NoImage, String::from_utf8_lossy(&run.image).into()))?;
        let mut files = match run.files_from.as_slice() {
            b"" => Some(cell::no_files()),
            b"cpython-files" => cell::cpython_files(),
            b"dynamic-files" => cell::dynamic_files(),
            _ => None,
        }
        .ok_or((
            Error::NoImage,
            String::from_utf8_lossy(&run.files_from).into(),
        ))?;
        if run.input {
            files
                .host_input()
                .map_err(|e| (Error::Failed, format!("standard input: {e:?}")))?;
        }
        for (path, data) in &run.files {
            files.put_file(path, data).map_err(|e| {
                (
                    Error::Failed,
                    format!("{}: {e:?}", String::from_utf8_lossy(path)),
                )
            })?;
        }
        let argv: Vec<&[u8]> = run.argv.iter().map(Vec::as_slice).collect();
        let envp: Vec<&[u8]> = run.envp.iter().map(Vec::as_slice).collect();
        let cell = self
            .host
            .spawn_with_env(image, &argv, &envp, files, true, false)
            .map_err(|e| (Error::Failed, format!("{e:?}")))?;
        if let Some((parent, spec)) = to
            && let Err(e) = self.host.place(cell, parent, spec, 0)
        {
            self.host.kill(cell);
            self.reap();
            return Err(tree::tree_error(e));
        }
        if let Err(refused) = self.grant_accels(self.next, cell, &run.accel) {
            self.host.kill(cell);
            self.reap();
            return Err(refused);
        }
        for v in &run.volumes {
            let given = match v.write {
                true => rhizo_control::rights::VOLUME,
                false => rhizo_control::rights::READ,
            };
            if let Err(refused) = self.give_volume(cell, (&v.name, &v.at), given, &v.name) {
                self.host.kill(cell);
                self.reap();
                return Err(refused);
            }
        }
        // Its module policy and kernel endpoint before it first runs
        // (`run --modules`, task 2.2 of `add-cell-modules`).
        if let Some(policy) = &run.modules
            && let Err(e) = self.host.give_modules(cell, policy)
        {
            self.host.kill(cell);
            self.reap();
            return Err(match e {
                cap::Error::Invalid => (
                    Error::Invalid,
                    String::from(
                        "not a module policy: names and versions are labels, at most 64 entries",
                    ),
                ),
                e => tree::tree_error(e),
            });
        }
        // Its CPU profile before it first runs, or why this CPU cannot
        // keep it (design D6 of `add-cpu-profile`).
        if run.cpu_profile != CpuProfile::Host {
            let name = match run.cpu_profile {
                CpuProfile::Host => rhizo_cell::cpu::Name::Host,
                CpuProfile::Baseline => rhizo_cell::cpu::Name::Baseline,
            };
            if let Some(Err(why)) = self.host.set_cpu_profile(cell, name) {
                self.host.kill(cell);
                self.reap();
                return Err((Error::Failed, why));
            }
        }
        if run.builder {
            cell::set_builder(cell);
        }
        let root = self.domain_of(cell);
        let host_id = self.add(run.image, cell, root);
        if !run.volumes.is_empty() {
            self.audit_volumes(&[cell], " (as it is run)");
        }
        if run.watch {
            self.entry(host_id)?.watchers.push(id);
        }
        Ok(Body::Cell(host_id))
    }

    /// Enters kernel cell `cell`, running `image`, in the table under the
    /// next identifier, and returns it. Its row counts for the domain of
    /// `root`, its own without one.
    fn add(&mut self, image: Vec<u8>, cell: u32, root: Option<u32>) -> u32 {
        let id = self.next;
        self.next += 1;
        self.enter(Entry {
            id,
            image,
            place: Place::Live(cell),
            cell,
            root: root.unwrap_or(id),
            out: Vec::new(),
            cut: 0,
            lost: 0,
            watchers: Vec::new(),
            pending: None,
            tracked: 0,
            signal: None,
            counted: None,
        });
        id
    }

    fn stats(&self) -> Stats {
        let mut stats = Stats::default();
        for e in &self.cells {
            match &e.place {
                Place::Live(_) => stats.running += 1,
                Place::Suspended(s) => {
                    stats.suspended += 1;
                    stats.snapshot_bytes += s.held_bytes();
                }
                Place::Template(_) => stats.templates += 1,
                Place::Ended(_) => stats.ended += 1,
            }
        }
        let total = memory::with_frames(|f| f.usable_frames() as u64).unwrap_or(0);
        stats.memory_total = total * FRAME_SIZE;
        stats.memory_free = memory::free_for_cells() * FRAME_SIZE;
        stats
    }

    /// Takes the cells that ended (or were suspended) from the kernel: their
    /// last output, and how they ended.
    fn reap(&mut self) {
        self.reap_as(audit::caused);
    }

    /// [`reap`](Self::reap), their ends recorded with `record`: as the
    /// host's doing when it just killed them.
    fn reap_as(&mut self, record: audit::Recorder) {
        for finished in self.host.take_finished() {
            let Some(entry) = self.cells.iter_mut().find(|e| e.cell == finished.id) else {
                continue;
            };
            entry.keep(&Captured {
                bytes: finished.output,
                lost: finished.lost,
            });
            if finished.ending != Ending::Suspended {
                // A suspended cell ends when its parent's end cascades.
                if let Place::Suspended(snapshot) = &entry.place {
                    cell::close_parked(snapshot);
                }
                let state = match finished.ending {
                    Ending::Exit(code) => State::Exited(code),
                    Ending::Fault => State::Fault,
                    Ending::Killed | Ending::OutOfCpu | Ending::Suspended | Ending::Signal(_) => {
                        State::Killed
                    }
                };
                if let Ending::Signal(sig) = finished.ending {
                    entry.signal = u8::try_from(sig).ok();
                }
                let id = entry.id;
                match finished.short {
                    None => ended(record, finished.id, state),
                    Some(short) => record(Kind::Ended, finished.id, 0, starved(&short).as_bytes()),
                }
                self.ports_ended(finished.id, matches!(finished.ending, Ending::Exit(_)));
                self.end(id, state);
            }
        }
        let mut left = self.host.left_counts();
        if !left.is_empty() {
            // Once over the rows, however many cells a subtree has.
            left.sort_unstable_by_key(|&(cell, _)| cell);
            for e in &mut self.cells {
                if let Ok(i) = left.binary_search_by_key(&e.cell, |&(cell, _)| cell) {
                    e.counted = Some(left[i].1.after(e.counted));
                }
            }
        }
        if core::mem::take(&mut self.news.0) {
            self.end_waiting();
        }
    }

    /// Adds a row, with room for its end in the list of those that ended:
    /// a cell ends also when there is no memory.
    fn enter(&mut self, entry: Entry) {
        self.cells.push(entry);
        self.ended.reserve(self.cells.len() - self.ended.len());
    }

    /// Host cell `id` ended as `state`: its row waits to be forgotten.
    fn end(&mut self, id: u32, state: State) {
        if let Ok(entry) = self.entry(id) {
            entry.place = Place::Ended(state);
            self.ended.push(id);
            self.news = (true, true);
        }
    }

    /// Suspended host cell `id` is killed with its `snapshot`.
    fn end_suspended(&mut self, id: u32, snapshot: &Snapshot) {
        cell::close_parked(snapshot);
        self.host.drop_snapshot(snapshot);
        self.cut_ports(id);
        match self.kernel_of(id) {
            // Never resumed: the kernel has no cell to name.
            0 => {
                let detail = format!("Killed: loaded cell {id}");
                audit::record(Kind::Ended, 0, 0, detail.as_bytes());
            }
            cell => ended(audit::record, cell, State::Killed),
        }
        self.end(id, State::Killed);
    }

    /// Ends the cells that wait for a parent that ended (design D5 of
    /// `bound-waiting-loads`), and the rows of templates that went with
    /// theirs, which leave no ending behind.
    fn end_waiting(&mut self) {
        for i in 0..self.cells.len() {
            let e = &self.cells[i];
            let over = |id| {
                self.at(id)
                    .is_none_or(|p| matches!(p.place, Place::Ended(_)))
            };
            let end = match &e.place {
                Place::Suspended(_) => e.waits_for().is_some_and(over),
                Place::Template(t) => self.host.tree().get(*t).is_none(),
                _ => false,
            };
            if !end {
                continue;
            }
            let id = e.id;
            let ended = Place::Ended(State::Killed);
            match core::mem::replace(&mut self.cells[i].place, ended) {
                Place::Suspended(snapshot) => self.end_suspended(id, &snapshot),
                _ => self.end(id, State::Killed),
            }
        }
        // None of them has cells waiting for it.
        self.news.0 = false;
    }

    /// Forgets rows of ended cells past the bounds (design D6 of
    /// `bound-waiting-loads`), once their watchers and the audit log had
    /// their ends. Without the memory to look, the next turn does.
    fn forget(&mut self) {
        if !core::mem::take(&mut self.news.1) {
            return;
        }
        let row = |&id: &u32| self.at(id).map_or((0, 0), |e| (e.root, e.out.len()));
        let mut rows: Vec<(u32, usize)> = Vec::new();
        if rows.try_reserve_exact(self.ended.len()).is_err() {
            self.news.1 = true;
            return;
        }
        rows.extend(self.ended.iter().map(row));
        let max = (cap::limits::ENDED_MAX, cap::limits::ENDED_OUTPUT_MAX);
        let Ok(mut gone) = cap::forgotten(&rows, max) else {
            self.news.1 = true;
            return;
        };
        if gone.is_empty() {
            return;
        }
        for row in &mut gone {
            *row = self.ended[*row] as usize;
        }
        gone.sort_unstable();
        // A row whose watchers do not know its end yet, or with bytes left for
        // connections to its ports, only loses its output.
        let ports = self.inbound.cells();
        gone.retain(|&id| match self.entry(id as u32) {
            Ok(e) if !e.watchers.is_empty() || ports.binary_search(&e.cell).is_ok() => {
                e.cut += core::mem::take(&mut e.out).len() as u64;
                self.news.1 = true;
                false
            }
            _ => true,
        });
        let kept = |id: &u32| gone.binary_search(&(*id as usize)).is_err();
        self.cells.retain(|e| kept(&e.id));
        self.ended.retain(kept);
    }

    /// Sends watched cells' new output, and what cells sent on connections
    /// to their ports: an equal part of the room in the queue for each
    /// watcher and for all such connections of a cell together (design D6 of
    /// `publish-ports`), for `most` nanoseconds or a little more; returns how
    /// long it took. Tells watchers when their cell ended. With too little
    /// room or time for all, cells take turns.
    fn flush(&mut self, most: u64) -> u64 {
        let start = now_ns();
        self.pass(start + most);
        now_ns() - start
    }

    /// [`flush`](Self::flush), until `end`.
    fn pass(&mut self, end: u64) {
        let mut room = room(OUTPUT_QUEUED);
        let watchers: usize = self.cells.iter().map(|e| e.watchers.len()).sum();
        let mut ports_room = publish::ports_room(&mut self.ahead);
        let ports = match ports_room {
            0 => Vec::new(),
            _ => self.inbound.ready(),
        };
        let takers = watchers + ports.len();
        if takers == 0 || room < ROOM_MIN {
            return;
        }
        let part = (room / takers).max(PART_MIN);
        let ports_part = part.min((ports_room / ports.len().max(1)).max(PART_MIN));
        // The first cell whose connections found no room: next time's first.
        let mut left_out = None;
        let first = self.cells.partition_point(|e| e.id < self.turn);
        for i in (first..self.cells.len()).chain(0..first) {
            let from = now_ns();
            let over = from >= end;
            let entry = &mut self.cells[i];
            let (cell, had) = (entry.cell, room);
            let mut sends = ports.binary_search(&entry.cell).is_ok();
            if sends && ports_part > ports_room {
                left_out.get_or_insert(entry.id);
                sends = false;
            }
            if over || part * (entry.watchers.len() + usize::from(sends)) > room {
                self.turn = left_out.unwrap_or(entry.id);
                return;
            }
            if sends {
                let n = publish::send_part(
                    &mut self.inbound,
                    &mut self.ahead,
                    &mut self.host,
                    entry.cell,
                    ports_part,
                    end,
                );
                room -= n;
                ports_room -= n;
            }
            if entry.watchers.is_empty() {
                self.charge_sent(cell, had - room, from);
                continue;
            }
            // What waits here goes first; the rest waits in the cell's own
            // capture, which is bounded.
            if !entry.waits()
                && let Place::Live(cell) = entry.place
                && let Some(new) = self.host.take_output(cell)
            {
                (entry.out, entry.lost) = (new.bytes, new.lost);
            }
            let data = entry.next((part - FRAMES).min(MAX_OUTPUT));
            let n = data.len();
            if n > 0 || matches!(entry.place, Place::Ended(_)) {
                room -= (n + FRAMES) * entry.watchers.len();
            }
            if n > 0 {
                let message = Message::Output {
                    cell: entry.id,
                    data,
                };
                for &w in &entry.watchers {
                    send(w, &message);
                }
            }
            if !entry.waits() {
                let id = entry.id;
                self.tell_end(id);
            }
            self.charge_sent(cell, had - room, from);
        }
        if let Some(id) = left_out {
            self.turn = id;
        }
    }

    /// Charges kernel cell `cell` the time since `from`, if `n` bytes of its
    /// went to the host in it.
    fn charge_sent(&mut self, cell: u32, n: usize, from: u64) {
        if n > 0 {
            self.host.charge_moved(cell, now_ns() - from);
        }
    }

    /// Tells the watchers of host cell `id` how it ended, if it did, and how
    /// much of its output they do not get.
    fn tell_end(&mut self, id: u32) {
        if let Ok(entry) = self.entry(id)
            && let Place::Ended(state) = entry.place
        {
            let left = entry.cut + entry.out.len() as u64 + entry.lost;
            for w in entry.watchers.drain(..) {
                if left > 0 {
                    let (cell, data) = (entry.id, lost(left));
                    send(w, &Message::Output { cell, data });
                }
                send(
                    w,
                    &Message::Ended {
                        cell: entry.id,
                        state,
                        signal: entry.signal,
                    },
                );
            }
        }
    }
}

/// How many bytes may go into the queue to the host before `most` wait
/// there: none while the host's connection is lost.
fn room(most: usize) -> usize {
    crate::vsock::queued().map_or(0, |n| most.saturating_sub(n))
}

/// How a cell ended for want of memory, for people on the host (change
/// `finite-default-limits`, design D6): the cell is told nothing.
fn starved(short: &cell::Short) -> String {
    let (held, copied) = (short.held, short.copied);
    let why = match short.by {
        memory::Refused::Rule => "a cell without a memory limit leaves a quarter free for others",
        memory::Refused::Full => "the VM has none left",
        memory::Refused::Limit => {
            return format!(
                "Fault: out of memory: it reached its own limit of {} MiB; it held {held} MiB",
                short.limit
            );
        }
    };
    format!(
        "Fault: out of memory: {why}; it held {held} MiB of its own and copied {copied} MiB it shared"
    )
}

/// Audits the end of kernel cell `cell` with `record`.
fn ended(record: audit::Recorder, cell: u32, state: State) {
    record(Kind::Ended, cell, 0, format!("{state:?}").as_bytes());
}

/// The list `request` asks for, from which number on if in parts, whether
/// a client's scope is around it or not.
fn listed(request: &Request) -> Option<(Option<u32>, &Request)> {
    match request {
        Request::Scoped { request, .. } => listed(request),
        Request::From { from, request } => Some((Some(*from), request)),
        Request::List | Request::Approvals | Request::Grants(_) => Some((None, request)),
        Request::Usage { from, .. } => Some((Some(*from), request)),
        _ => None,
    }
}

/// A listing that memory cannot hold.
fn no_memory(error: Error) -> (Error, String) {
    (error, String::from("the list does not fit"))
}

/// A request's name, and the host cell it is about (0: none), for the
/// audit log.
fn about(request: &Request) -> (&'static str, u32) {
    match request {
        Request::Run(run) => ("run under", run.placement.parent),
        Request::Load { placement, .. } => ("load under", placement.parent),
        Request::Fork { cell, .. } => ("fork", *cell),
        Request::Reparent { cell, .. } => ("reparent", *cell),
        Request::Policy { cell, .. } => ("policy", *cell),
        Request::Limits { cell, .. } => ("limits", *cell),
        Request::Scoped { root, .. } => ("scoped", *root),
        Request::Floor { .. } => ("floor", 0),
        Request::Kill(cell) => ("kill", *cell),
        Request::KillTree(cell) => ("kill --tree", *cell),
        Request::Signal {
            cell, tree: false, ..
        } => ("kill --signal", *cell),
        Request::Signal { cell, .. } => ("kill --signal --tree", *cell),
        Request::Suspend(cell) => ("suspend", *cell),
        Request::SuspendTree(cell) => ("suspend --tree", *cell),
        Request::Resume(cell) => ("resume", *cell),
        Request::ResumeTree(cell) => ("resume --tree", *cell),
        Request::Output(cell) => ("output", *cell),
        Request::Unwatch { .. } => ("unwatch", 0),
        Request::Connect { cell, .. } => ("connect", *cell),
        Request::Bytes { .. } => ("bytes", 0),
        Request::Usage { cell, .. } => ("usage", *cell),
        Request::Volumes => ("volumes", 0),
        Request::VolumeCreate { .. } => ("volume create", 0),
        Request::VolumeRemove(_) => ("volume rm", 0),
        Request::CloseInput(cell) => ("close input", *cell),
        Request::Freeze(cell) => ("freeze", *cell),
        Request::WriteFile { cell, .. } => ("write file", *cell),
        Request::Input { cell, .. } => ("input", *cell),
        Request::Save { cell, .. } => ("save", *cell),
        Request::SaveTree { cell, .. } => ("save --tree", *cell),
        Request::SaveViews { cell, .. } => ("save --with-views", *cell),
        Request::Publish { cell, .. } => ("publish", *cell),
        Request::Withdraw(cell) => ("withdraw", *cell),
        Request::Grant { to, .. } => ("grant to", *to),
        Request::Revoke(_) => ("revoke", 0),
        Request::Grants(cell) => ("grants of", *cell),
        Request::Approvals => ("approvals", 0),
        Request::Answer { .. } => ("answer", 0),
        Request::Accel { .. } => ("accel", 0),
        Request::Accels => ("accels", 0),
        Request::LoadModule { template, .. } => ("load module from", *template),
        Request::Modules => ("modules", 0),
        Request::UnloadModule { .. } => ("unload module", 0),
        Request::ModuleRequests => ("module requests", 0),
        Request::List => ("list", 0),
        Request::From { request, .. } => about(request),
        Request::Stats => ("stats", 0),
        Request::Shutdown => ("shutdown", 0),
    }
}

/// What the host administers with `request`, audited once it is done.
fn administered(request: &Request) -> Option<(Kind, String)> {
    let made = |what: String, p: &Placement| {
        let at = match p.parent {
            0 => String::from("a root"),
            parent => format!("under cell {parent}"),
        };
        Some((
            Kind::Created,
            format!(
                "{what}, {at}, label `{}`, egress {:?}, ceiling {:?}, limits {:?}, CPUs {:#x}",
                String::from_utf8_lossy(&p.label),
                p.egress,
                p.ceiling,
                p.limits,
                p.cpus
            ),
        ))
    };
    match request {
        Request::Run(run) => made(
            match &run.modules {
                None if run.builder => {
                    format!("run {} as a builder", String::from_utf8_lossy(&run.image))
                }
                None => format!("run {}", String::from_utf8_lossy(&run.image)),
                Some(m) => format!(
                    "run {} with a module policy of {} entries, approver {}",
                    String::from_utf8_lossy(&run.image),
                    m.entries.len(),
                    if m.host { "host" } else { "parent" }
                ),
            },
            &run.placement,
        ),
        Request::Fork {
            cell, n, placement, ..
        } => made(format!("{n} copies of cell {cell}"), placement),
        Request::Load {
            template,
            placement,
            ..
        } => made(
            String::from(if *template {
                "load a template"
            } else {
                "load a cell"
            }),
            placement,
        ),
        Request::Reparent { to: 0, cpus: 0, .. } => {
            Some((Kind::Moved, String::from("made a root")))
        }
        Request::Reparent { to: 0, cpus, .. } => {
            Some((Kind::Moved, format!("made a root, CPUs {cpus:#x}")))
        }
        Request::Reparent { to, .. } => Some((Kind::Moved, format!("moved under cell {to}"))),
        Request::Policy {
            egress, ceiling, ..
        } => Some((
            Kind::Policy,
            format!("egress {egress:?}, ceiling {ceiling:?}"),
        )),
        Request::Limits {
            limits, budgets, ..
        } => Some((
            Kind::Limits,
            match *budgets == rhizo_control::Budgets::NONE {
                true => format!("{limits:?}"),
                false => format!("{limits:?} {budgets:?}"),
            },
        )),
        Request::VolumeCreate { name, shape } => Some((
            Kind::Volume,
            format!(
                "volume `{}` made: {} blocks, {} files, a cache of {} blocks",
                String::from_utf8_lossy(name),
                shape.blocks,
                shape.files,
                shape.cache
            ),
        )),
        Request::VolumeRemove(name) => Some((
            Kind::Volume,
            format!("volume `{}` removed", String::from_utf8_lossy(name)),
        )),
        // Design D4a: every module loaded and unloaded.
        Request::LoadModule {
            template,
            name,
            version,
            digest,
            unsigned,
            ..
        } => Some((
            Kind::ModuleLoaded,
            format!(
                "module {} {} from template {template}, digest {}...{}",
                String::from_utf8_lossy(name),
                String::from_utf8_lossy(version),
                // The first 16 bytes: the whole would not fit a record.
                digest[..16]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                if *unsigned { ", unsigned" } else { "" }
            ),
        )),
        Request::UnloadModule {
            name,
            version,
            kill,
        } => Some((
            Kind::ModuleUnloaded,
            format!(
                "module {} {}{}",
                String::from_utf8_lossy(name),
                String::from_utf8_lossy(version),
                if *kill { ", its children ended" } else { "" }
            ),
        )),
        // Every change of the floor and every exception to it (design D18).
        Request::Floor {
            deny,
            carved,
            index,
        } => Some((
            Kind::Floor,
            format!(
                "carved out {}, for builders {}, deny {}",
                rules_text(carved),
                rules_text(index),
                rules_text(deny)
            ),
        )),
        _ => None,
    }
}

/// `rules` for the audit log, as `rhizo up` takes them
/// (`tcp:10.0.2.2/32:11434`).
fn rules_text(rules: &[rhizo_control::Rule]) -> String {
    if rules.is_empty() {
        return String::from("nothing");
    }
    let mut text = String::new();
    for (k, r) in rules.iter().enumerate() {
        let proto = match r.proto {
            rhizo_control::Proto::Tcp => "tcp",
            rhizo_control::Proto::Udp => "udp",
            rhizo_control::Proto::Any => "any",
        };
        let [a, b, c, d] = r.addr;
        let sep = if k == 0 { "" } else { "," };
        text += &format!(
            "{sep}{proto}:{a}.{b}.{c}.{d}/{}:{}-{}",
            r.prefix, r.lo, r.hi
        );
    }
    text
}

/// Ends transfer `m` before its last byte, for `why`.
fn cut(m: Moving, why: String) {
    if let Ok((_, cut)) = &m.then {
        record_cut(cut, m.stream.sent());
    }
    m.stream.cut();
    failed(m.id, 0, Error::Failed, why);
}

/// Records that a save was cut with at most `left` bytes sent.
fn record_cut(cut: &Cut, left: usize) {
    let Cut {
        target,
        cell,
        n,
        crc,
    } = cut;
    let detail =
        format!("save of cell {target} cut: at most {left} of {n} bytes left, crc {crc:08x}");
    audit::record(Kind::Saved, *cell, 0, detail.as_bytes());
}

/// Replies `outcome` to request `id`, which took `ns`.
fn reply(id: u32, ns: u64, outcome: Outcome) {
    match outcome {
        Ok(body) => send(id, &Message::Done { ns, body }),
        Err((error, why)) => failed(id, ns, error, why),
    }
}

/// Whether `request` is a save or a load, and the root of its scope.
fn transfer_of(request: &Request) -> Option<Option<u32>> {
    match request {
        Request::Save { .. }
        | Request::SaveViews { .. }
        | Request::SaveTree { .. }
        | Request::Load { .. } => Some(None),
        Request::Scoped { root, request, .. } => transfer_of(request).map(|_| Some(*root)),
        _ => None,
    }
}

/// Whether `request` is a load, scoped or not.
fn is_load(request: &Request) -> bool {
    match request {
        Request::Load { .. } => true,
        Request::Scoped { request, .. } => is_load(request),
        _ => false,
    }
}

fn failed(id: u32, ns: u64, error: Error, why: String) {
    send(
        id,
        &Message::Failed {
            ns,
            error,
            message: why.into_bytes(),
        },
    );
}

fn state_of(place: &Place) -> State {
    match place {
        Place::Live(_) => State::Running,
        Place::Suspended(s) => State::Suspended {
            bytes: s.held_bytes(),
        },
        Place::Template(_) => State::Template,
        Place::Ended(state) => *state,
    }
}

/// A failed transfer of snapshot bytes, for people.
fn transfer(e: cell::Transfer) -> (Error, String) {
    let why = match e {
        cell::Transfer::Net(rhizo_net::Error::NetUnreach) => {
            String::from("the VM has no network card with an address: it carries snapshot files")
        }
        cell::Transfer::Net(e) => format!("the host's end of the transfer: {e:?}"),
        cell::Transfer::Short => String::from("the host sent fewer bytes than it announced"),
        cell::Transfer::Stalled => String::from("the transfer stalled: under 1 MiB in 10 s"),
    };
    (Error::Failed, why)
}

/// A file the kernel does not load: `NoMemory` when it has no room to
/// decode it, else why the bytes are not a snapshot it loads.
fn refused(e: FormatError) -> (Error, String) {
    match e {
        FormatError::NoMemory => (
            Error::NoMemory,
            String::from("the kernel has no room to decode the file"),
        ),
        e => (Error::BadSnapshot, describe(e)),
    }
}

/// Why bytes are not a snapshot this kernel loads, for people (spec
/// `snapshots`, files).
fn describe(e: FormatError) -> String {
    let arch = |m: u16| match m {
        62 => "x86_64",
        183 => "aarch64",
        _ => "an unknown architecture",
    };
    match e {
        FormatError::Truncated => String::from("truncated"),
        FormatError::BadMagic => String::from("not a Rhizo snapshot"),
        FormatError::Version(v) => format!(
            "snapshot format version {v}; this kernel reads versions {} and {}{}",
            rhizo_snapshot::PREVIOUS,
            rhizo_snapshot::VERSION,
            if v < rhizo_snapshot::PREVIOUS {
                " (convert it with `rhizo snapshot upgrade`)"
            } else {
                ""
            }
        ),
        FormatError::Machine { expected, found } => format!(
            "taken on {}; this kernel runs on {}",
            arch(found),
            arch(expected)
        ),
        FormatError::Checksum => {
            String::from("checksum mismatch: the file is damaged or truncated")
        }
        FormatError::NoBase => String::from(
            "a delta file whose base module is not loaded: load the module its base digest names \
             first",
        ),
        other => format!("invalid snapshot: {other:?}"),
    }
}

/// What takes the place of `n` bytes in a cell's output.
fn lost(n: u64) -> Vec<u8> {
    format!("\n[rhizo: {n} bytes of output lost, as the kernel had no room for them]\n")
        .into_bytes()
}

impl Entry {
    /// Appends `new` to its output, keeping at most [`KEPT_OUTPUT`] bytes
    /// (the newest).
    fn keep(&mut self, new: &Captured) {
        if self.lost > 0 && !new.bytes.is_empty() {
            self.out.extend(lost(core::mem::take(&mut self.lost)));
        }
        self.lost += new.lost;
        self.out.extend_from_slice(&new.bytes);
        let over = self.out.len().saturating_sub(KEPT_OUTPUT);
        self.out.drain(..over);
        self.cut += over as u64;
    }

    /// Whether output, or how much of it was lost, waits for its watchers.
    fn waits(&self) -> bool {
        self.cut > 0 || !self.out.is_empty() || self.lost > 0
    }

    /// The next bytes for its watchers, `most` at most or a notice of what
    /// was lost there; none if nothing waits.
    fn next(&mut self, most: usize) -> Vec<u8> {
        if self.cut > 0 {
            return lost(core::mem::take(&mut self.cut));
        }
        if self.out.is_empty() && self.lost > 0 {
            return lost(core::mem::take(&mut self.lost));
        }
        let rest = self.out.split_off(self.out.len().min(most));
        core::mem::replace(&mut self.out, rest)
    }
}
