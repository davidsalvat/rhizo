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
//! way, then reads it as the untrusted input it is, in parts
//! (`cell::Load`).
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
mod apply;
mod budgets;
mod files;
mod grants;
mod publish;
mod saves;
mod signals;
mod snapshots;
mod tree;
mod usage;
mod volumes;
mod watch;

use apply::*;
use snapshots::*;
use watch::*;

use crate::arch::timer::{self, Counter};
use crate::audit::{self, Kind};
use crate::cell::{self, Captured, Ending, Host, Resume, now_ns};
use crate::memory;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_abi::ExecError;
use rhizo_abi::start::NoStart;
use rhizo_cap as cap;
use rhizo_cell::elf::ElfError;
use rhizo_cell::quota::Quota;
use rhizo_control::part::PART_ENTRIES;
use rhizo_control::{
    Body, Budgets, CpuProfile, Decoder, Error, Item, MAX_OUTPUT, Message, ModuleInfo, Placement,
    Request, Run, State, Stats, VERSION,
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
/// As [`FINISH_NS`], for a save after one whose record did not leave, while
/// nothing left since: no cell runs on this CPU meanwhile, so while the host
/// reads nothing it stops for the longer time once, however many saves wait.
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
    /// The digest a template was loaded under as an image, and the bytes of
    /// its file, about what it holds of memory.
    digest: Option<([u8; 32], u64)>,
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
    /// The last save was refused because its record did not leave: the bytes
    /// that had left the queue to the host by then (`vsock::left`).
    stuck: Option<u64>,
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
    /// The transfer the request at hand opened.
    opened: Option<Work>,
    /// What the file of the load at hand held, and the file's size and
    /// CRC-32C: its request is asked again with it at its end, and leaves
    /// it here if it is refused.
    arrived: Option<(cell::Loaded, usize, u32)>,
    /// Saves and loads asked while one moves, not started: they hold
    /// nothing yet.
    waiting: Vec<Waiting>,
    /// The run at hand, if its image's program is still being loaded.
    starting: Option<Starting>,
    /// Those that are, each in its turn, and the one that is whole, asked
    /// again.
    starts: VecDeque<Starting>,
    started: Option<Result<cell::Start, NoStart>>,
    /// Counts that stopped, freed in parts.
    old_counts: Option<rhizo_sched::Counts>,
}

/// Transfers that may wait while one moves, all clients together.
const WAITING_MAX: usize = 4;

/// A save or load in progress.
struct Moving {
    /// The request to reply to; `None` once nobody waits for its reply.
    id: Option<u32>,
    /// When it was asked.
    since: u64,
    work: Work,
}

enum Work {
    /// A save read from the cell's own pages.
    Save(Box<saves::Save>),
    /// A save whose file is in memory, its reply and what its cut records.
    Whole(cell::Stream, Body, Cut),
    /// A load, and its request, asked again at its end.
    Load(cell::Stream, Option<Box<Request>>),
    /// A load refused so; what it held goes back first.
    Refused(cell::Stream, Outcome),
}

impl Moving {
    /// The volumes attached for the cells it loads.
    fn names(&self, server: &Server) -> Vec<Vec<u8>> {
        match &self.work {
            Work::Load(_, Some(request)) => server.names(request),
            _ => Vec::new(),
        }
    }

    /// Goes on until `until_ns`, a step at least; its end, or that of a
    /// save's stage, if it came.
    fn part(
        &mut self,
        host: &mut Host,
        cells: &[Entry],
        until_ns: u64,
    ) -> Option<Result<(), cell::Transfer>> {
        match &mut self.work {
            Work::Save(save) => save.part(host, cells, until_ns),
            Work::Whole(stream, ..) | Work::Load(stream, _) | Work::Refused(stream, _) => {
                host.part(stream, until_ns)
            }
        }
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

/// A run whose image's program is being loaded.
struct Starting {
    id: u32,
    /// When it came, in cycles.
    t0: u64,
    run: Box<Run>,
    start: cell::Start,
}

/// Programs that may be on their way to cells at once.
const STARTS_MAX: usize = 32;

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
        stuck: None,
        inbound: cell::Inbound::new(),
        unpaid: 0,
        ahead: Ahead::default(),
        pace: Pace::new(),
        asks: Turn::new(),
        moving: None,
        opened: None,
        arrived: None,
        waiting: Vec::new(),
        starting: None,
        starts: VecDeque::new(),
        started: None,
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
        let transfer = server.part() | server.go_on() | server.start_part();
        // Else a save's record would wait behind cells' output.
        let recording = server.recording();
        if moves && !recording {
            moved += server.flush(PASS_NS.saturating_sub(moved).max(PASS_NS / 2));
            server.pace.moved(moved);
        }
        // A record that waits still needs its cell's row.
        if !recording && server.audit() {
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
            cells,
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
                end = h.meanwhile(asks, |h, until| m.part(h, cells, until));
            }
            let may = !recording && h.may_ask(asks);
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
                    && !recording
                    && room(OUTPUT_QUEUED) >= ROOM_MIN
                    && (((left || !watched.is_empty()) && now_ns() >= flush_at)
                        || watched.iter().any(|w| w.has_news(h, inbound, ahead))))
                || (!recording && room(RECORDS_QUEUED) > 0 && audit::pending())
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

/// `files` with what `run` says a cell starts with besides.
fn with_files(mut files: rhizo_fs::Fs, run: &Run) -> Result<rhizo_fs::Fs, (Error, String)> {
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
    Ok(files)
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
            for s in core::mem::take(&mut self.starts) {
                self.release(&Request::Run(*s.run));
            }
            if let Some(m) = self.moving.take() {
                let names = m.names(self);
                self.release_all(&names);
                self.cut(m, String::from("its connection ended"));
            }
            if vsock.is_some() {
                send(0, &Message::Hello { version: VERSION });
            }
        }
        let asks = !self.recording() && self.host.may_ask(&self.asks);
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
        if let Some(mut work) = self.opened.take() {
            if let Work::Load(_, request) = &mut work {
                *request = again.map(Box::new);
            }
            self.moving = Some(Moving {
                id: Some(id),
                since: now_ns().saturating_sub(ns),
                work,
            });
            return shutdown;
        }
        if let Some(s) = self.starting.take() {
            self.starts.push_back(Starting { id, t0, ..s });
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
                if let Some(end) = m.part(&mut self.host, &self.cells, from + ns) {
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

    /// Goes on with the oldest of the programs being loaded, as
    /// [`part`](Self::part) does with a transfer; whole or refused, its run is
    /// asked again. Returns whether one is left.
    fn start_part(&mut self) -> bool {
        let ns = match self.host.any_ready() {
            true => self.asks.left_ns(),
            false => ASKS_NS,
        };
        if self.starts.is_empty() || ns == 0 {
            return !self.starts.is_empty();
        }
        let from = now_ns();
        let mut s = self.starts.pop_front().expect("one is left");
        match s.start.part(from + ns) {
            Ok(true) => self.starts.push_back(s),
            end => {
                self.started = Some(end.map(|_| s.start));
                self.begin(s.id, Ok(Request::Run(*s.run)), s.t0);
                self.started = None;
            }
        }
        self.asks.moved(now_ns() - from);
        !self.starts.is_empty()
    }

    /// Replies to the transfer in progress, whose bytes all moved or which
    /// failed (`end`), unless it is a save with more to do: a load is asked
    /// again with what its file held, its authority and its placement checked
    /// anew. Refused, that goes back in parts before the reply.
    fn ended(&mut self, end: Result<(), cell::Transfer>) {
        let m = self.moving.take().expect("in progress");
        let names = m.names(self);
        let Moving { id, since, work } = m;
        let outcome = match (work, end) {
            (Work::Save(save), end) => return self.save_ended(id, since, save, end),
            (Work::Whole(_, body, _), Ok(())) => Ok(body),
            (Work::Whole(stream, _, cut), Err(e)) => {
                record_cut(&cut, stream.sent());
                Err(transfer(e))
            }
            (Work::Load(mut stream, Some(request)), Ok(())) => {
                self.arrived = stream.loaded();
                let outcome = self.execute(id.unwrap_or(0), *request);
                if let Some((loaded, ..)) = self.arrived.take() {
                    self.release_all(&names);
                    stream.take_back(loaded);
                    let work = Work::Refused(stream, outcome);
                    self.moving = Some(Moving { id, since, work });
                    return;
                }
                outcome
            }
            (Work::Load(..), Err(e)) => Err(transfer(e)),
            // Not reached: `begin` gives a load its request.
            (Work::Load(_, None), Ok(())) => refuse(Error::Failed),
            (Work::Refused(_, outcome), _) => outcome,
        };
        self.release_all(&names);
        if let Some(id) = id {
            reply(id, now_ns() - since, outcome);
        }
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

    /// The cell `run` starts, not placed yet; `None` if its program is still
    /// being loaded.
    fn spawn(&mut self, run: &Run) -> Result<Option<u32>, (Error, String)> {
        let no_start = |e: NoStart| match e {
            NoStart::Refused(_, ExecError::Elf(ElfError::OutOfMemory)) => (
                Error::NoMemory,
                String::from("the program does not fit in its cell's limit or in the VM"),
            ),
            e => (Error::Failed, format!("{e}")),
        };
        if let Some(started) = self.started.take() {
            let cell = started.and_then(|s| s.finish(&mut self.host));
            return cell.map(Some).map_err(no_start);
        }
        if let Some(digest) = &run.digest {
            let template = self.image(digest).ok_or_else(|| {
                let why = String::from("no image is loaded under this digest");
                (Error::NoImage, why)
            })?;
            if self.starts.len() == STARTS_MAX {
                let why = "programs of other cells are being loaded: ask again later";
                return Err((Error::Full, String::from(why)));
            }
            if run.argv.is_empty() {
                return Err((Error::Invalid, String::from("no program is named")));
            }
            let files = self.host.image_files(template).expect("a template");
            let files = with_files(files, run)?;
            let (argv, envp) = (run.argv.clone(), run.envp.clone());
            let memory = run.placement.limits.memory;
            let mut start = cell::Start::new(files, argv, envp, memory)
                .ok_or_else(|| (Error::Failed, String::from("no number is left for it")))?;
            // A program of a common size is whole by then.
            if start.part(now_ns() + ASKS_NS).map_err(no_start)? {
                self.starting = Some(Starting {
                    id: 0,
                    t0: 0,
                    run: Box::new(run.clone()),
                    start,
                });
                return Ok(None);
            }
            return start.finish(&mut self.host).map(Some).map_err(no_start);
        }
        let image = cell::find_image(&run.image)
            .filter(|i| !i.is_empty())
            .ok_or((Error::NoImage, String::from_utf8_lossy(&run.image).into()))?;
        let files = match run.files_from.as_slice() {
            b"" => Some(cell::no_files()),
            b"cpython-files" => cell::cpython_files(),
            b"dynamic-files" => cell::dynamic_files(),
            _ => None,
        }
        .ok_or((
            Error::NoImage,
            String::from_utf8_lossy(&run.files_from).into(),
        ))?;
        let files = with_files(files, run)?;
        let argv: Vec<&[u8]> = run.argv.iter().map(Vec::as_slice).collect();
        let envp: Vec<&[u8]> = run.envp.iter().map(Vec::as_slice).collect();
        self.host
            .spawn_with_env(image, &argv, &envp, files, true, false)
            .map(Some)
            .map_err(|e| (Error::Failed, format!("{e:?}")))
    }

    /// The template loaded as the image of `digest`.
    fn image(&self, digest: &[u8; 32]) -> Option<u32> {
        self.cells.iter().find_map(|e| match e.place {
            Place::Template(t) => (e.digest?.0 == *digest).then_some(t),
            _ => None,
        })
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
        let Some(cell) = self.spawn(&run)? else {
            return Ok(Body::None); // replied to at the end
        };
        if let Some((parent, spec)) = to
            && let Err(e) = self.host.place(cell, parent, spec, 0)
        {
            self.host.kill(cell);
            self.reap();
            return Err(tree::tree_error(e));
        }
        if run.budgets != Budgets::NONE
            && let Err(refused) = self.set_budgets(cell, run.budgets)
        {
            self.host.kill(cell);
            self.reap();
            return Err(refused);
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
            digest: None,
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
        // What a save keeps of a cell that goes on, or that ended.
        if let Some(Moving {
            work: Work::Save(save),
            ..
        }) = &self.moving
        {
            stats.snapshot_bytes += save.saved.held_bytes();
        }
        let total = memory::with_frames(|f| f.usable_frames() as u64).unwrap_or(0);
        stats.memory_total = total * FRAME_SIZE;
        stats.memory_free = memory::free_for_cells() * FRAME_SIZE;
        stats
    }
}

/// How many bytes may go into the queue to the host before `most` wait
/// there: none while the host's connection is lost.
fn room(most: usize) -> usize {
    crate::vsock::queued().map_or(0, |n| most.saturating_sub(n))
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

/// Replies `outcome` to request `id`, which took `ns`.
fn reply(id: u32, ns: u64, outcome: Outcome) {
    match outcome {
        Ok(body) => send(id, &Message::Done { ns, body }),
        Err((error, why)) => failed(id, ns, error, why),
    }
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
