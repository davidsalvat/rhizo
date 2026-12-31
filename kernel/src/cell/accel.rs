//! Accelerator sessions (change `add-accelerators`, task 1.4; design D3 to
//! D5): the host registers an accelerator with the models it serves and
//! grants cells handles on it, as `/run/rhizo/accel/<label>`. Each open of
//! such an entry is a session, a channel whose other end the kernel holds
//! (`rhizo_abi`); its turns wait there until the boot CPU takes them
//! between slices, with the cell's other requests ([`Host::serve_turns`]),
//! and forwards them to the broker over the kernel's own TCP connection
//! through the network card (`accel=` on the command line), tagged with
//! the cell's domain. The broker's replies come back when the card is
//! polled ([`Host::poll_accel`]) and are answered on the session. A cell
//! never reaches the broker itself: its address is in the host's deny
//! floor like every host address, and not carved out of it.
//!
//! On each connection the broker proves that it holds the VM's key before
//! the kernel sends it any request, then the kernel does (change
//! `authenticate-broker-link`, design D1).
//!
//! A copy of a cell holding sessions holds forks of them (design D6,
//! [`Host::fork_sessions`]): each forked at the broker with one `Fork`
//! frame, sent after what the source sent before, its unsent turns its
//! own too, and the answers to the source's turn in flight answered to
//! it as well, since the copy waits for them as its source does.
//!
//! Nothing here runs on the scheduling path: a cell waiting for tokens
//! blocks on its endpoint like on any socket (design D5).

use super::*;
use alloc::collections::{BTreeMap, VecDeque};
use rhizo_accel::cost::{CardPoll, Carried, charges};
use rhizo_accel::frame::{self, Failure, Header, Params, Reply, Request};
use rhizo_accel::greet::{Greeting, Key, NONCE_LEN, Side};
use rhizo_accel::kv::{BlockId, KvBlock, KvIndex};
use rhizo_accel::turn::{Answer, Turn};
use rhizo_accel::{Budget, Fingerprint};
use rhizo_cap::{AccelTerms, Actor, Ask, Error as CapError, Label, Object, Rights};
use rhizo_hal::PhysicalMemory;
use rhizo_net::{Addr, Error as NetError, Family, SessionEnd, Type};

const EACCES: u32 = 13;
const EIO: u32 = 5;
const EINVAL: u32 = 22;
const ENOENT: u32 = 2;
const EDQUOT: u32 = 122;
const ENOMEM: u32 = 12;

/// The fingerprint of the fake broker's model (`rhizo accel serve
/// --engine fake`; the cli's `the_fake_model_keeps_its_fingerprint`
/// checks it).
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub const FAKE_MODEL: Fingerprint = [
    0x04, 0xa2, 0xe1, 0xc5, 0x11, 0xca, 0xbe, 0x5d, 0x5c, 0xf5, 0xcb, 0x91, 0x72, 0x53, 0x88, 0xff,
    0x32, 0x93, 0xc3, 0x68, 0x89, 0x43, 0x69, 0xfc, 0xf0, 0xd9, 0x69, 0xb5, 0x25, 0x65, 0x08, 0xc3,
];

/// The hosted model `xtask`'s broker serves besides the fake (`hosted=HEX`,
/// its fingerprint, whose endpoint has a port chosen at start), and the
/// fake API server behind it (`api=ADDR:PORT`), whose counts the in-kernel
/// tests and `accel.api_cache_writes` read (tasks 3.2 and 3.3).
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
pub fn hosted_model() -> Option<(Fingerprint, ([u8; 4], u16))> {
    let mut buf = [0u8; 1024];
    let cmdline = crate::arch::platform::cmdline(&mut buf);
    let (mut model, mut api) = (None, None);
    for word in cmdline.split(|b| b.is_ascii_whitespace()) {
        if let Some(hex) = word.strip_prefix(b"hosted=").filter(|h| h.len() == 64) {
            let mut out = [0u8; 32];
            for (o, pair) in out.iter_mut().zip(hex.chunks_exact(2)) {
                let digit = |d: u8| (d as char).to_digit(16);
                *o = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
            }
            model = Some(out);
        } else if let Some(v) = word.strip_prefix(b"api=") {
            api = rhizo_core::options::endpoint(v);
        }
    }
    model.zip(api)
}

/// How often the card is polled while the broker owes a reply.
const IN_FLIGHT_POLL_NS: u64 = 100_000;

/// How long a suspend waits for the broker's `Exported` replies (design
/// D10, decided by the coordinator); past it, a session is saved with its
/// token ids only. A test sets it.
static EXPORT_NS: AtomicU64 = AtomicU64::new(5_000_000_000);

/// How long a broker has to prove itself, from the start of a connection
/// (design D1 of `authenticate-broker-link`). A test sets it.
static PROOF_NS: AtomicU64 = AtomicU64::new(10_000_000_000);

/// How long turns wait for the card to have an address, from the first of
/// them: what a whole call may take (design D5 of `broker-provider-calls`).
/// A test sets it.
static ADDRESS_NS: AtomicU64 = AtomicU64::new(120_000_000_000);

/// Whether the link finds the card without an address (tests).
#[cfg(feature = "ktest")]
static ADDRESS_HELD: AtomicBool = AtomicBool::new(false);

/// How often the card is polled meanwhile.
const ADDRESS_POLL_NS: u64 = 1_000_000;

/// The end of requests whose reply no session waits for: a close, or one
/// whose session ended.
const NOBODY: SessionEnd = SessionEnd {
    number: u32::MAX,
    serial: 0,
};

/// Bytes of kernel memory a token id takes in a [`Session`].
const TOKEN_BYTES: u64 = 4;

/// The kernel's side of the broker: one connection, the models of each
/// accelerator the host registered, and the sessions cells opened.
struct Link {
    /// The broker's address (`accel=`), once read.
    at: Option<Option<([u8; 4], u16)>>,
    /// The key the broker must hold and the kernel proves it holds.
    key: Option<Key>,
    /// The number of this boot, made at its first connection.
    boot: Option<[u8; NONCE_LEN]>,
    socket: Option<rhizo_net::Handle>,
    connected: bool,
    /// What the kernel said on this connection, until the broker proved
    /// itself, and the `Hello` still to send.
    said: Option<Greeting>,
    hello: Vec<u8>,
    /// When this connection was started.
    since: u64,
    /// [`Net::wire_moves`] then.
    moves: u64,
    /// Since when turns wait for the card to have an address.
    unaddressed: Option<u64>,
    /// The last broker that answered did not hold the key, which the
    /// console was told.
    foreign: bool,
    /// Times the console was told so.
    #[cfg(feature = "ktest")]
    told: u32,
    /// The broker proved itself on this connection: `out` may go.
    proved: bool,
    /// Requests, sent once the broker proved itself.
    out: Vec<u8>,
    inbound: Vec<u8>,
    next: u32,
    /// Each registered accelerator's models, in the order of their bits.
    accels: Vec<(u32, Vec<Fingerprint>)>,
    sessions: Vec<Session>,
    /// Requests the broker has not finished answering: identifier and the
    /// kernel's end of their session (a request in flight when its
    /// session was forked, once per copy too).
    waiting: Vec<(u32, SessionEnd)>,
    /// Tokens the broker computed again to make forks (`Forked`).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "read by in-kernel tests")
    )]
    refilled: u64,
    /// Tokens prefilled again to put back sessions a resume found closed
    /// at the broker without their KV (`accel.resume_prefill_tokens`).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "read by in-kernel tests")
    )]
    reprefilled: u64,
    /// Sessions the broker said it made less those it said it closed, on
    /// this connection.
    #[cfg(feature = "ktest")]
    made: u32,
    /// Bytes of requests sent to any broker, since boot.
    #[cfg(feature = "ktest")]
    sent: u64,
    /// Times the link was polled, since boot.
    #[cfg(feature = "ktest")]
    polls: u64,
    /// Bytes of token ids the cells of ended sessions counted, by cell, to
    /// give back to the cells still live.
    credits: Vec<(u32, u64)>,
    /// The broker replied since the sessions were last looked at.
    replied: bool,
    /// What this poll sent and the replies it had, with their work, and what
    /// it sent with its bytes, whose frames the card's next poll sends: then
    /// `leaving`. `last`: what the last frames known were of, for those that
    /// only acknowledge them.
    carried: Vec<Carried>,
    queued: Vec<Carried>,
    leaving: Vec<Carried>,
    last: Vec<Carried>,
    /// What the last poll of the card that moved no frame took.
    empty: u64,
}

/// A session's `Export` in flight, and the blocks come back.
struct Export {
    id: u32,
    blocks: Vec<Vec<u8>>,
    done: bool,
    failed: bool,
}

/// What a session is saved as.
struct Saved {
    end: SessionEnd,
    grant: u32,
    model: Fingerprint,
    tokens: Vec<u32>,
    blocks: Vec<Vec<u8>>,
    /// The turns the kernel has not answered and the answers the cell has
    /// not read (format version 17).
    turns: Vec<Vec<u8>>,
    answers: Vec<Vec<u8>>,
}

/// The messages waiting on session `s`, for its snapshot (format version
/// 17, decided by the coordinator): the turns queued at its end; the
/// answers queued at the cell's end, then a failure for the turn in flight,
/// whose answer a copy loaded elsewhere never gets, in the room kept for
/// that answer.
fn queues(net: &Net, s: &Session) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut answers = net.channels().messages(s.end.number ^ 1);
    if s.busy && s.restoring.is_none() {
        answers.push(Answer::Failed(EIO).encode());
    }
    (net.channels().messages(s.end.number), answers)
}

/// One session, from its first turn.
struct Session {
    /// The kernel's end of its channel, and where the sockets hold it
    /// ([`Net::session_near`]).
    end: SessionEnd,
    near: usize,
    domain: u32,
    model: Fingerprint,
    /// What it may hold on the device: its handle's `accel.mem` less what
    /// the handle's other sessions hold, when it was opened.
    mem: u64,
    /// The broker's number for it, once opened.
    broker: Option<u32>,
    opening: bool,
    /// A turn the broker is answering.
    busy: bool,
    /// Turns are queued at its end, where they stay until they are sent
    /// (design D1 of `one-answer-per-turn`).
    more: bool,
    /// So many of them, the oldest, fail with this error number as their
    /// answers fit; `usize::MAX`: every one, as no session was opened.
    failing: Option<(u32, usize)>,
    /// The bytes of the longest answer to the turn in flight, for which
    /// the cell's queue has room, and the tokens of it that came.
    room: usize,
    said: Vec<u32>,
    /// Device memory the broker last said it holds.
    held: u64,
    /// The handle that opened it.
    grant: u32,
    /// The `Fork` request that makes it at the broker, while unanswered.
    fork: Option<u32>,
    /// The `Append` of a turn of `max` 0 in flight, answered when its
    /// `Charge` comes back.
    append: Option<u32>,
    /// The token ids of its context (design D10, decided by the
    /// coordinator), while its cell's memory quota holds them: `None` once
    /// it could not.
    tokens: Option<Vec<u32>>,
    /// How many of them came before the turn in flight: all it leaves if
    /// it fails (design D5 of `broker-provider-calls`).
    before: Option<usize>,
    /// The cell whose kernel memory counts them, and the bytes it counts
    /// (counted when the cell sends a turn).
    cell: u32,
    counted: u64,
    /// Being saved: no new turn is sent, so its export reads a context
    /// that no longer changes.
    hold: bool,
    export: Option<Export>,
    /// The broker does not hold its context (`refill`), which is put back
    /// before a turn: the KV blocks a resume found, to import, then the
    /// tokens no import covered, prefilled again. A resume (`eager`) waits
    /// for no turn.
    restore: VecDeque<Vec<u8>>,
    refill: bool,
    eager: bool,
    /// Tokens put back so far.
    imported: usize,
    /// The restoring request in flight: its identifier, whether it is an
    /// import, and the tokens it puts back.
    restoring: Option<(u32, bool, usize)>,
}

impl Session {
    /// A session of `cell` at `end`, from its first turn.
    fn new(end: SessionEnd, cell: u32, domain: u32, model: Fingerprint, grant: u32) -> Self {
        Self {
            end,
            near: 0,
            domain,
            model,
            mem: 0,
            broker: None,
            opening: false,
            busy: false,
            more: false,
            failing: None,
            room: 0,
            said: Vec::new(),
            held: 0,
            grant,
            fork: None,
            append: None,
            tokens: Some(Vec::new()),
            before: None,
            cell,
            counted: 0,
            hold: false,
            export: None,
            restore: VecDeque::new(),
            refill: false,
            eager: false,
            imported: 0,
            restoring: None,
        }
    }

    /// Adds `tokens` to the ids of its context, if it keeps them.
    fn keep(&mut self, tokens: &[u32]) {
        if let Some(t) = &mut self.tokens {
            t.extend_from_slice(tokens);
        }
    }

    /// The turn in flight failed: its tokens go.
    fn undo(&mut self) {
        if let (Some(n), Some(t)) = (self.before.take(), &mut self.tokens) {
            t.truncate(n);
        }
    }

    /// The broker holds nothing of it any more.
    fn lose(&mut self) {
        self.restore.clear();
        (self.broker, self.imported) = (None, 0);
        (self.refill, self.eager) = (true, false);
    }

    /// The turns queued now fail with `errno`, each once its answer fits.
    fn fail_turns(&mut self, net: &mut Net, errno: u32) {
        if !matches!(self.failing, Some((_, usize::MAX))) {
            self.failing = Some((errno, net.turns(self.end)));
        }
        self.fail(net);
    }

    /// Answers the turns that are [`failing`](Self::failing), as many as fit.
    fn fail(&mut self, net: &mut Net) {
        while let Some((errno, left)) = self.failing {
            let failed = Answer::Failed(errno).encode();
            if left == 0 {
                self.failing = None;
            } else if self.take(net, |_| failed.len()).is_none() {
                return;
            } else {
                let _ = net.answer_turn(self.end, &failed);
                if left < usize::MAX {
                    self.failing = Some((errno, left - 1));
                }
            }
        }
    }

    /// Takes its oldest queued turn, once an answer of `longest` fits.
    fn take(&mut self, net: &mut Net, longest: impl Fn(u32) -> usize) -> Option<Vec<u8>> {
        let (bytes, more) = net.take_turn(self.end, &mut self.near, longest).ok()?;
        self.more = more;
        Some(bytes)
    }

    /// The request that sends `turn` to the broker's `session`.
    fn turn(&self, session: u32, turn: Turn) -> (Sent, u32, SessionEnd, Request) {
        let Turn { max, tokens } = turn;
        let (sent, request) = match max {
            0 => (Sent::Append, Request::Append { session, tokens }),
            _ => {
                let params = Params {
                    max,
                    temperature: 0,
                    seed: 0,
                };
                let generate = Request::Generate {
                    session,
                    tokens,
                    params,
                };
                (Sent::Turn, generate)
            }
        };
        (sent, self.domain, self.end, request)
    }

    /// Whether a queued turn waits for the broker.
    fn waits(&self) -> bool {
        self.more && self.failing.is_none()
    }
}

/// The bytes of the longest answer to a turn of `max`: a failure for one
/// that asks for more than an answer carries.
fn longest(max: u32) -> usize {
    match max <= ANSWER_MAX {
        true => answer_len(max as usize),
        false => answer_len(0),
    }
}

/// The bytes of an answer of `tokens` tokens, or of a failure for none.
const fn answer_len(tokens: usize) -> usize {
    4 + 4 * tokens
}

/// The tokens of the KV block `bytes` (checked by
/// [`KvBlock::encoded_len`](rhizo_accel::kv::KvBlock::encoded_len)).
fn block_tokens(bytes: &[u8]) -> usize {
    bytes
        .get(50..54)
        .map_or(0, |c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as usize)
}

static LINK: Global<Link> = Global::new(Link {
    at: None,
    // The kernels that run tests and benchmarks have no control channel to
    // get a key by (design D2 of `authenticate-broker-link`).
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    key: Some(rhizo_accel::greet::TEST_KEY),
    #[cfg(not(any(feature = "ktest", feature = "bench-cell")))]
    key: None,
    boot: None,
    socket: None,
    connected: false,
    said: None,
    hello: Vec::new(),
    since: 0,
    moves: 0,
    unaddressed: None,
    foreign: false,
    #[cfg(feature = "ktest")]
    told: 0,
    proved: false,
    out: Vec::new(),
    inbound: Vec::new(),
    next: 1,
    accels: Vec::new(),
    sessions: Vec::new(),
    waiting: Vec::new(),
    refilled: 0,
    reprefilled: 0,
    #[cfg(feature = "ktest")]
    made: 0,
    #[cfg(feature = "ktest")]
    sent: 0,
    #[cfg(feature = "ktest")]
    polls: 0,
    credits: Vec::new(),
    replied: false,
    carried: Vec::new(),
    queued: Vec::new(),
    leaving: Vec::new(),
    last: Vec::new(),
    empty: 0,
});

/// Whether some session is open: the card is then polled for the broker.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Turns the kernel took are left unsent (tests).
#[cfg(feature = "ktest")]
static TURNS_HELD: AtomicBool = AtomicBool::new(false);

/// The broker's replies are left unread (tests).
#[cfg(feature = "ktest")]
static REPLIES_HELD: AtomicBool = AtomicBool::new(false);

/// The replies are left until so many requests are answered, then taken as
/// if the broker had answered the last one first (tests); 0: as they come.
#[cfg(feature = "ktest")]
static LAST_FIRST: AtomicU32 = AtomicU32::new(0);

/// The copies the broker makes are closed, and their cells told that it
/// refused them, as one with too much to do does (tests).
#[cfg(feature = "ktest")]
static FORKS_REFUSED: AtomicBool = AtomicBool::new(false);

/// The next part of a context put back, not its first, is sent as one that
/// the broker refuses (tests).
#[cfg(feature = "ktest")]
static PART_REFUSED: AtomicBool = AtomicBool::new(false);

/// The next turn sent has room for one token less than it asks for (tests).
#[cfg(feature = "ktest")]
static ROOM_SHORT: AtomicBool = AtomicBool::new(false);

/// The link does nothing when the card is polled (tests).
#[cfg(feature = "ktest")]
static LINK_HELD: AtomicBool = AtomicBool::new(false);

/// Most token ids in one `Append` of a context put back, which leaves room
/// for the other sessions' frames between two: those of a cell's longest
/// turn.
const PART: usize = rhizo_cap::limits::MESSAGE_MAX as usize / 4;
const _: () = assert!(PART <= frame::TOKENS_MAX);

/// Most tokens a turn may ask for: those of the longest answer, a channel
/// message whose first word is 0.
const ANSWER_MAX: u32 = rhizo_cap::limits::MESSAGE_MAX / 4 - 1;
const _: () = assert!(ANSWER_MAX as usize <= frame::TOKENS_MAX);

/// What a request [`Link::pump`] sends is for.
enum Sent {
    /// A turn's, answered to the cell.
    Turn,
    /// The `Append` of a turn of `max` 0, answered on its `Charge`.
    Append,
    /// Putting a session back: an import or not, and the tokens it puts
    /// back.
    Restore(bool, usize),
}

/// The error number a broker's failure gives the cell.
fn errno(f: Failure) -> u32 {
    match f {
        Failure::OverBudget => EDQUOT,
        Failure::NoModel => ENOENT,
        Failure::OutOfMemory => ENOMEM,
        Failure::Refused => EINVAL,
        Failure::NoSession | Failure::DeviceLost | Failure::Unavailable => EIO,
    }
}

/// Whether the card waits for an address.
fn no_address(net: &Net) -> bool {
    #[cfg(feature = "ktest")]
    if ADDRESS_HELD.load(Ordering::Relaxed) {
        return true;
    }
    net.wire_waits()
}

impl Link {
    fn send(&mut self, domain: u32, end: SessionEnd, request: &Request) -> u32 {
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        request.encode(Header { id, domain }, &mut self.out);
        self.waiting.push((id, end));
        id
    }

    /// The session at `from` forked as the session of a copy at `to`:
    /// forked at the broker once open there (after what `from` sent
    /// before), and its turn in flight answered at `to` too. A session
    /// whose context is not at the broker has its copy open one of its own. `false` if no frame was queued.
    fn fork(&mut self, from: SessionEnd, to: SessionEnd) -> bool {
        let Some(s) = self.sessions.iter().find(|s| s.end == from) else {
            return false; // no turn taken yet: the copy's first opens one
        };
        let mut copy = Session {
            mem: s.mem,
            more: s.more,
            failing: s.failing,
            room: s.room,
            said: s.said.clone(),
            held: s.held,
            // The copy waits for its source's turn in flight.
            append: s.append,
            // Its cell counts them at its first turn.
            tokens: s.tokens.clone(),
            before: s.before,
            ..Session::new(to, s.cell, s.domain, s.model, s.grant)
        };
        let whole = s.broker.filter(|_| !s.refill && s.restoring.is_none());
        if s.busy && s.restoring.is_none() {
            // Without the `Fork` that makes `from` itself.
            let flight: Vec<u32> = self
                .waiting
                .iter()
                .filter(|w| w.1 == from && Some(w.0) != s.fork)
                .map(|w| w.0)
                .collect();
            self.waiting.extend(flight.into_iter().map(|id| (id, to)));
            copy.busy = true;
        }
        let Some(session) = whole else {
            copy.lose();
            self.sessions.push(copy);
            return false;
        };
        copy.fork = Some(self.send(copy.domain, to, &Request::Fork { session }));
        copy.opening = true;
        self.sessions.push(copy);
        true
    }

    /// Sends what each session can send now: its opening, or its next
    /// turn once the last is answered. A turn of `max` 0 asks for no
    /// generation (design D8): its tokens are appended and it is answered
    /// on their `Charge`, or at once when it has none.
    fn pump(&mut self, net: &mut Net) {
        #[cfg(feature = "ktest")]
        if TURNS_HELD.load(Ordering::Relaxed) {
            return;
        }
        let mut sends = Vec::new();
        for s in &mut self.sessions {
            if s.busy || s.opening || s.hold {
                continue;
            }
            if s.refill && s.tokens.is_none() {
                // No ids to put its context back from: no turn goes without.
                s.fail_turns(net, EIO);
                continue;
            }
            if s.refill && s.broker.is_some() && s.restore.is_empty() {
                s.refill = s.tokens.as_ref().is_some_and(|t| t.len() > s.imported);
            }
            if s.more && s.failing.is_some() {
                s.fail(net);
            }
            if !s.waits() && !(s.refill && s.eager) {
                continue;
            }
            let from = round::lap();
            match s.broker {
                None => {
                    s.opening = true;
                    let budget = Budget {
                        mem: s.mem,
                        sessions: 1,
                        ..Budget::ZERO
                    };
                    let rights = rhizo_accel::Rights::INFER;
                    let open = Request::Open {
                        model: s.model,
                        rights,
                        budget,
                    };
                    sends.push((Sent::Turn, s.domain, s.end, open));
                }
                // What the broker lost is put back before any turn.
                Some(session) if s.refill => {
                    let (request, sent) = match s.restore.pop_front() {
                        Some(block) => {
                            let n = block_tokens(&block);
                            (Request::Import { session, block }, Sent::Restore(true, n))
                        }
                        None => {
                            let rest = s.tokens.as_deref().and_then(|t| t.get(s.imported..));
                            let rest = rest.unwrap_or_default();
                            let n = rest.len().min(PART);
                            s.refill = n < rest.len();
                            let tokens = rest[..n].to_vec();
                            let append = Request::Append { session, tokens };
                            #[cfg(feature = "ktest")]
                            let append = match s.imported > 0 && Host::refuse_accel_part(false) {
                                // No block at all.
                                true => Request::Import {
                                    session,
                                    block: Vec::new(),
                                },
                                false => append,
                            };
                            (append, Sent::Restore(false, n))
                        }
                    };
                    s.busy = true;
                    sends.push((sent, s.domain, s.end, request));
                }
                Some(session) => {
                    // Until one is sent: those answered here go first.
                    while let Some(bytes) = s.take(net, longest) {
                        let answer = match Turn::decode(&bytes) {
                            Some(t) if t.max > ANSWER_MAX => Answer::Failed(EINVAL),
                            Some(t) if t.max == 0 && t.tokens.is_empty() => {
                                Answer::Tokens(Vec::new())
                            }
                            Some(turn) => {
                                s.busy = true;
                                s.room = longest(turn.max);
                                #[cfg(feature = "ktest")]
                                if ROOM_SHORT.swap(false, Ordering::Relaxed) {
                                    s.room -= 4;
                                }
                                s.said.clear();
                                s.before = s.tokens.as_ref().map(Vec::len);
                                s.keep(&turn.tokens);
                                sends.push(s.turn(session, turn));
                                break;
                            }
                            None => Answer::Failed(EINVAL),
                        };
                        let _ = net.answer_turn(s.end, &answer.encode());
                    }
                }
            }
            self.carried.extend(round::on().then(|| Carried {
                cell: s.cell,
                ns: round::lap() - from,
                bytes: 0,
            }));
        }
        for (sent, domain, end, r) in sends {
            let (from, before) = (round::lap(), self.out.len());
            round::sent();
            let id = self.send(domain, end, &r);
            let Some(s) = self.sessions.iter_mut().find(|s| s.end == end) else {
                continue;
            };
            let bytes = (self.out.len() - before) as u64;
            self.queued.extend(round::on().then(|| Carried {
                cell: s.cell,
                ns: 0,
                bytes,
            }));
            self.carried.extend(round::on().then(|| Carried {
                cell: s.cell,
                ns: round::lap() - from,
                bytes: 0,
            }));
            match sent {
                Sent::Turn => {}
                Sent::Append => s.append = Some(id),
                Sent::Restore(import, n) => s.restoring = Some((id, import, n)),
            }
        }
    }

    /// Closes the connection; the next one starts with a new proof.
    fn hang_up(&mut self, net: &mut Net) {
        if let Some(h) = self.socket.take() {
            net.release(h);
        }
        (self.connected, self.proved, self.said) = (false, false, None);
        self.hello.clear();
        self.inbound = Vec::new();
        #[cfg(feature = "ktest")]
        {
            self.made = 0;
        }
    }

    /// Ends every session's turns with `errno`: the broker is gone.
    fn lost(&mut self, net: &mut Net, errno: u32) {
        self.hang_up(net);
        self.unaddressed = None;
        self.out.clear();
        self.waiting.clear();
        for s in &mut self.sessions {
            if s.busy && s.restoring.is_none() {
                s.undo();
                let _ = net.answer_turn(s.end, &Answer::Failed(errno).encode());
            }
            s.fail_turns(net, errno);
            (s.busy, s.opening, s.fork, s.append) = (false, false, None, None);
            s.restoring = None;
            if let Some(x) = &mut s.export {
                x.failed = true;
            }
            s.lose();
        }
    }

    /// One reply from the broker, to each session its request was for;
    /// `false` if it is no answer to that request. `read`: the time it took
    /// to read, and its bytes.
    fn reply(&mut self, net: &mut Net, header: Header, reply: &Reply, read: (u64, u64)) -> bool {
        let id = header.id;
        #[cfg(feature = "ktest")]
        if let Reply::Forked { session, .. } = *reply
            && FORKS_REFUSED.load(Ordering::Relaxed)
        {
            self.made += 1;
            self.send(header.domain, NOBODY, &Request::Close { session });
            let failure = Failure::Unavailable;
            return self.reply(net, header, &Reply::Failed { session, failure }, read);
        }
        #[cfg(feature = "ktest")]
        match reply {
            Reply::Opened { .. } | Reply::Forked { .. } => self.made += 1,
            Reply::Closed { .. } => self.made = self.made.saturating_sub(1),
            _ => {}
        }
        let ends: Vec<SessionEnd> = self
            .waiting
            .iter()
            .filter(|w| w.0 == id)
            .map(|w| w.1)
            .collect();
        if !matches!(
            reply,
            Reply::Tokens { .. } | Reply::Exported { done: false, .. }
        ) {
            self.waiting.retain(|w| w.0 != id);
        }
        if let Reply::Opened { session } | Reply::Forked { session, .. } = *reply
            && ends.iter().all(|&end| end == NOBODY)
        {
            // Made for a session that ended meanwhile.
            self.send(header.domain, NOBODY, &Request::Close { session });
        }
        self.replied = true;
        let each = ends.len().max(1) as u64;
        ends.into_iter().all(|end| {
            let from = round::lap();
            let sent = self.answer(net, id, end, reply);
            // Copies of a session may share a request.
            if let Some(s) = self.sessions.iter().find(|s| s.end == end) {
                self.carried.extend(round::on().then(|| Carried {
                    cell: s.cell,
                    ns: round::lap() - from + read.0 / each,
                    bytes: read.1 / each,
                }));
            }
            sent
        })
    }

    /// Reply `reply` to request `id` of the session at `end`; `false` if it
    /// holds more tokens than its turn asked for.
    fn answer(&mut self, net: &mut Net, id: u32, end: SessionEnd, reply: &Reply) -> bool {
        let Some(s) = self.sessions.iter_mut().find(|s| s.end == end) else {
            return true; // it ended meanwhile, or the reply is a close's
        };
        match *reply {
            Reply::Opened { session } => (s.broker, s.opening) = (Some(session), false),
            Reply::Forked { session, prefilled } => {
                (s.broker, s.opening, s.fork) = (Some(session), false, None);
                s.refill = false;
                self.refilled += prefilled;
            }
            Reply::Tokens {
                ref tokens, done, ..
            } => {
                if answer_len(s.said.len() + tokens.len()) > s.room {
                    return false;
                }
                s.keep(tokens);
                s.said.extend_from_slice(tokens);
                if done {
                    round::back();
                    let said = Answer::Tokens(core::mem::take(&mut s.said));
                    let _ = net.answer_turn(end, &said.encode());
                    (s.busy, s.before) = (false, None);
                }
            }
            Reply::Charge { mem, .. } => {
                s.held = mem;
                if let Some((r, import, n)) = s.restoring
                    && r == id
                {
                    (s.busy, s.restoring) = (false, None);
                    s.imported += n;
                    if !import {
                        self.reprefilled += n as u64;
                    }
                } else if s.append == Some(id) {
                    let _ = net.answer_turn(end, &Answer::Tokens(Vec::new()).encode());
                    (s.busy, s.append, s.before) = (false, None, None);
                }
            }
            Reply::Exported {
                done, ref block, ..
            } => {
                if let Some(x) = s.export.as_mut().filter(|x| x.id == id) {
                    x.blocks.push(block.clone());
                    x.done = done;
                }
            }
            Reply::Closed { .. } | Reply::Challenge { .. } => {}
            Reply::Failed { failure, .. } => {
                let e = errno(failure);
                if let Some((r, import, _)) = s.restoring
                    && r == id
                {
                    (s.busy, s.restoring, s.refill) = (false, None, true);
                    if import {
                        // What is left is prefilled again.
                        s.restore.clear();
                    } else {
                        // No turn goes without its context; the next one
                        // tries again.
                        s.eager = false;
                        s.fail_turns(net, e);
                    }
                } else if let Some(x) = s.export.as_mut().filter(|x| x.id == id) {
                    x.failed = true;
                } else if s.opening && (s.fork.is_none() || s.fork == Some(id)) {
                    // Every turn waiting for the session fails with it.
                    s.fail_turns(net, e);
                    (s.opening, s.fork) = (false, None);
                } else if s.busy {
                    s.undo();
                    let _ = net.answer_turn(end, &Answer::Failed(e).encode());
                    (s.busy, s.append) = (false, None);
                }
                if s.broker.is_none()
                    || failure == Failure::DeviceLost
                    || failure == Failure::NoSession
                {
                    s.lose(); // a later turn opens a new session
                }
            }
        }
        true
    }

    /// Moves bytes to and from the broker; `false` once the link is lost.
    fn io(&mut self, net: &mut Net, at: ([u8; 4], u16)) -> bool {
        // No request left yet, so none is lost: they wait for the address.
        if !self.proved && no_address(net) {
            self.hang_up(net);
            // Sessions without a turn to answer wait for nothing.
            if !self.sessions.iter().any(Session::waits) {
                self.unaddressed = None;
                return true;
            }
            let since = *self.unaddressed.get_or_insert_with(now_ns);
            return now_ns() - since <= ADDRESS_NS.load(Ordering::Relaxed);
        }
        self.unaddressed = None;
        // Lost and back since the last look: that reset the connection, with
        // no request sent on it yet.
        if !self.proved && self.moves != net.wire_moves() {
            self.hang_up(net);
        }
        let h = match self.socket {
            Some(h) => h,
            None => match net.socket(Family::Inet, Type::Stream) {
                Ok(h) => {
                    // Frames go out as they are queued: with Nagle's
                    // algorithm, those of one poll waited for the broker's
                    // acknowledgement of the last poll's.
                    let opts = rhizo_net::Options {
                        no_delay: true,
                        ..net.options(h).unwrap_or_default()
                    };
                    let _ = net.set_options(h, opts);
                    (self.socket, self.since) = (Some(h), now_ns());
                    self.moves = net.wire_moves();
                    h
                }
                Err(_) => return false,
            },
        };
        if !self.proved && now_ns() - self.since > PROOF_NS.load(Ordering::Relaxed) {
            return false;
        }
        if !self.connected {
            net.count_frames(at);
            let to = Addr::Inet {
                ip: at.0,
                port: at.1,
            };
            match net.connect(h, &to) {
                Ok(()) | Err(NetError::IsConn) => self.connected = true,
                Err(NetError::InProgress | NetError::Again) => {
                    return true;
                }
                Err(_) => return false,
            }
        }
        if !self.proved && self.said.is_none() && !self.greet(at.1) {
            return false;
        }
        // Until the broker proved itself, the hello only.
        let out = match self.proved {
            true => &mut self.out,
            false => &mut self.hello,
        };
        while !out.is_empty() {
            match net.send(h, out, None) {
                Ok(n) => {
                    out.drain(..n);
                    #[cfg(feature = "ktest")]
                    if self.proved {
                        self.sent += n as u64;
                    }
                }
                Err(NetError::Again) => break,
                Err(_) => return false,
            }
        }
        #[cfg(feature = "ktest")]
        if REPLIES_HELD.load(Ordering::Relaxed) {
            return true;
        }
        loop {
            // Of a broker that has not proved itself, its proof only.
            let room = match self.proved {
                true => 64 << 10,
                false => frame::CHALLENGE_LEN - self.inbound.len(),
            };
            if room == 0 {
                break;
            }
            let inbound = &mut self.inbound;
            match net.recv(h, room, false, &mut |b| {
                inbound.extend_from_slice(b);
                true
            }) {
                Ok(r) if r.len == 0 => return false,
                Ok(_) => {}
                Err(NetError::Again) => break,
                Err(_) => return false,
            }
        }
        #[cfg(feature = "ktest")]
        if self.proved && !self.last_first() {
            return true;
        }
        loop {
            let from = round::lap();
            match Reply::decode(&self.inbound) {
                Ok((header, reply, used)) => {
                    self.inbound.drain(..used);
                    // More than it was asked for is garbage too.
                    let right = match self.proved {
                        true => self.reply(net, header, &reply, (round::lap() - from, used as u64)),
                        false => self.challenged(&reply),
                    };
                    if !right {
                        return false;
                    }
                }
                Err(frame::Error::Short) => {
                    return self.proved || self.inbound.len() < frame::CHALLENGE_LEN;
                }
                // Spec `accelerators`, "A broker sends garbage".
                Err(_) => return false,
            }
        }
    }

    /// Once as many requests are answered as [`LAST_FIRST`] says, puts the
    /// replies to the last one first, each request's in their order; `false`
    /// until then.
    #[cfg(feature = "ktest")]
    fn last_first(&mut self) -> bool {
        let asked = LAST_FIRST.load(Ordering::Relaxed);
        if asked == 0 {
            return true;
        }
        let (mut at, mut done) = (0, 0);
        let mut answers = Vec::<(u32, Vec<u8>)>::new();
        while let Ok((header, reply, used)) = Reply::decode(&self.inbound[at..]) {
            done += u32::from(!matches!(reply, Reply::Tokens { .. }));
            let frame = &self.inbound[at..at + used];
            match answers.iter_mut().find(|a| a.0 == header.id) {
                Some((_, frames)) => frames.extend_from_slice(frame),
                None => answers.push((header.id, frame.to_vec())),
            }
            at += used;
        }
        if done < asked {
            return false;
        }
        LAST_FIRST.store(0, Ordering::Relaxed);
        let frames = answers.iter().rev().flat_map(|a| a.1.iter().copied());
        self.inbound.splice(..at, frames.collect::<Vec<u8>>());
        true
    }

    /// Starts the proof on a new connection to `port` (design D1 of
    /// `authenticate-broker-link`); `false` without a key, or without a
    /// hardware random source: a number that can be guessed lets a false
    /// broker replay an old proof.
    fn greet(&mut self, port: u16) -> bool {
        let mut fresh = [[0; NONCE_LEN]; 2];
        if self.key.is_none() || !random_bytes(fresh.as_flattened_mut()) {
            return false;
        }
        let [boot, kernel] = fresh;
        let boot = *self.boot.get_or_insert(boot);
        let hello = Request::Hello {
            boot,
            nonce: kernel,
        };
        hello.encode(Header { id: 0, domain: 0 }, &mut self.hello);
        self.said = Some(Greeting {
            boot,
            kernel,
            broker: [0; NONCE_LEN],
            port,
        });
        true
    }

    /// Checks the broker's proof `reply`: right, the kernel's own goes
    /// before the requests that wait.
    fn challenged(&mut self, reply: &Reply) -> bool {
        let (
            Reply::Challenge {
                nonce: broker,
                proof,
            },
            Some(said),
            Some(key),
        ) = (reply, self.said, &self.key)
        else {
            return false;
        };
        let said = Greeting {
            broker: *broker,
            ..said
        };
        let foreign = !said.proves(key, Side::Broker, proof);
        if foreign && !self.foreign {
            use core::fmt::Write;
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(&mut BootConsole),
                "accel: the accelerator broker does not hold this VM's key"
            );
            #[cfg(feature = "ktest")]
            {
                self.told += 1;
            }
        }
        self.foreign = foreign;
        if foreign {
            return false;
        }
        let proof = said.proof(key, Side::Kernel);
        let mut out = Vec::with_capacity(frame::GREETING_LEN + self.out.len());
        Request::Prove { proof }.encode(Header { id: 0, domain: 0 }, &mut out);
        out.append(&mut self.out);
        (self.out, self.proved) = (out, true);
        true
    }

    /// Session `s` ended: closed at the broker, now or once the broker made
    /// it ([`reply`](Self::reply)). What the broker still owes it goes to
    /// nobody.
    fn ended(&mut self, s: &Session) {
        if s.counted > 0 {
            self.credits.push((s.cell, s.counted));
        }
        for w in self.waiting.iter_mut().filter(|w| w.1 == s.end) {
            w.1 = NOBODY;
        }
        if let Some(session) = s.broker {
            self.send(s.domain, NOBODY, &Request::Close { session });
        }
    }

    /// Closes at the broker the sessions whose cell closed them (or that
    /// ended with their cell or handle).
    fn sweep(&mut self, net: &Net) {
        let mut i = 0;
        while let Some(s) = self.sessions.get_mut(i) {
            if let Some((_, grant)) = net.session_near(s.end, &mut s.near) {
                // None once the handle was dropped: its number may name
                // another one now.
                s.grant = grant;
                i += 1;
                continue;
            }
            let s = self.sessions.swap_remove(i);
            self.ended(&s);
        }
    }
}

/// Nanoseconds of one look at [`LOOKED`] open sessions with nothing to do
/// (`accel.look_insns` under QEMU's instruction counting): what each poll
/// of the card pays for them, less the connection to the broker.
#[cfg(feature = "bench-cell")]
pub(super) fn look_ns() -> Option<u64> {
    use rhizo_cap::Channels;
    const LOOKS: u64 = 100;
    let mut net = alloc::boxed::Box::new(Net::new());
    LINK.with(|l| {
        for _ in 0..LOOKED {
            let tree = rhizo_cap::Tree::new();
            let limits = |_| rhizo_cap::Limits::ZERO;
            let channels = net.channels_mut();
            let made = channels.create(&tree, rhizo_cap::Actor::Host, &limits);
            let end = net.hold_session(Channels::endpoints(made.ok()?)[1], 1, 1);
            l.sessions.push(Session::new(end.ok()?, 1, 1, [0; 32], 1));
        }
        l.sweep(&net);
        let t0 = super::bench::bench_clock();
        for _ in 0..LOOKS {
            l.sweep(core::hint::black_box(&net));
            l.pump(&mut net);
        }
        let ns = super::bench::bench_ns(super::bench::bench_clock() - t0)? / LOOKS;
        l.sessions.clear();
        Some(ns)
    })
}

/// The sessions [`look_ns`] looks at: half of what one handle may have.
#[cfg(feature = "bench-cell")]
const LOOKED: usize = 512;

/// What sessions of suspended cell `was`, ended meanwhile, are still to give
/// back goes to `id`, the cell it came back as.
#[cold]
#[inline(never)]
pub(super) fn credits_follow(was: u32, id: u32) {
    if ACTIVE.load(Ordering::Relaxed) {
        LINK.with(|l| {
            for c in l.credits.iter_mut().filter(|c| c.0 == was) {
                c.0 = id;
            }
        });
    }
}

impl Host {
    /// Registers accelerator `id` (the host, design D5), served by the
    /// broker at `accel=`: the models it serves, one bit each in its
    /// handles' terms in this order, and the budget its handles are
    /// carved from.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn register_accel(
        &mut self,
        id: u32,
        models: &[Fingerprint],
        budget: rhizo_cap::AccelBudget,
    ) -> Result<(), CapError> {
        if models.len() > rhizo_cap::limits::MODELS_MAX as usize {
            return Err(CapError::Invalid);
        }
        let terms = AccelTerms {
            models: (1u64 << models.len()).wrapping_sub(1),
            budget,
        };
        self.with_handles(|_, _, grants| grants.register_accel(id, terms))?;
        LINK.with(|l| {
            l.accels.retain(|a| a.0 != id);
            l.accels.push((id, models.to_vec()));
        });
        Ok(())
    }

    /// The key of the link to the broker, for its next connection.
    #[cfg(any(feature = "ktest", feature = "control"))]
    pub fn set_accel_key(key: Key) {
        LINK.with(|l| l.key = Some(key));
    }

    /// Grants cell `holder` a handle on accelerator `id` with `rights` and
    /// `terms` (models and budget, within what was registered), as its
    /// `/run/rhizo/accel/<label>`; returns the grant. Refused as the grant
    /// table refuses it, and with `NotFound` if `holder` is not live,
    /// `Exists` if the label is taken, `Invalid` if it is no label.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn grant_accel(
        &mut self,
        holder: u32,
        id: u32,
        rights: Rights,
        terms: AccelTerms,
        label: &[u8],
    ) -> Result<u32, CapError> {
        let label = Label::new(label)?;
        if label.as_bytes().is_empty() {
            return Err(CapError::Invalid);
        }
        let mut path = b"/run/rhizo/accel/".to_vec();
        path.extend_from_slice(label.as_bytes());
        match self.with_live(holder, |l| l.fs.rhizo_entry(None, &path).is_ok()) {
            None => return Err(CapError::NotFound),
            Some(true) => return Err(CapError::Exists),
            Some(false) => {}
        }
        let ask = Ask {
            rights,
            holder,
            label: label.clone(),
            accel: terms,
        };
        let g = self.with_handles(|net, tree, grants| {
            grants.grant(tree, net.channels(), Actor::Host, Object::Accel(id), ask)
        })?;
        let place = rhizo_fs::Place::Accel(label.as_bytes());
        let put = self.change_files(holder, |l| l.fs.rhizo_put(place, rhizo_fs::Kept::Grant(g)));
        let refused = match put {
            Some(Ok(())) => return Ok(g),
            Some(Err(rhizo_fs::Error::Exists)) => CapError::Exists,
            Some(Err(_)) => CapError::NoMemory,
            None => CapError::NotFound,
        };
        let _ = self.with_handles(|net, tree, grants| {
            grants.revoke(tree, Actor::Host, g, &mut |x, _| net.grant_gone(x))
        });
        Err(refused)
    }

    /// The sessions at `(from, to)` forked for copies (from
    /// [`copy_handles`](Self::copy_handles)): at the broker, by the card's
    /// next poll, and their queued turns taken.
    #[cold]
    #[inline(never)]
    pub(super) fn fork_sessions(&mut self, forked: &[(SessionEnd, SessionEnd)]) {
        let sent = LINK.with(|l| {
            forked
                .iter()
                .fold(false, |sent, &(from, to)| l.fork(from, to) | sent)
        });
        if sent {
            ACTIVE.store(true, Ordering::Relaxed);
            self.wire_due = 0;
        }
        // Turns the copies inherited, still queued, are taken as any.
        super::asks::asked();
    }

    /// Tokens the broker computed again to make the forks of sessions,
    /// since boot.
    #[cfg(feature = "ktest")]
    pub fn accel_refilled() -> u64 {
        LINK.with(|l| l.refilled)
    }

    /// Tokens prefilled again to put back sessions resumed without their
    /// KV, since boot.
    #[cfg(any(feature = "ktest", feature = "control", feature = "bench-cell"))]
    pub fn accel_reprefilled() -> u64 {
        LINK.with(|l| l.reprefilled)
    }

    /// Sets how long a suspend waits for the broker's KV (tests).
    #[cfg(feature = "ktest")]
    pub fn set_export_deadline(ns: u64) {
        EXPORT_NS.store(ns, Ordering::Relaxed);
    }

    /// Sets how long a broker has to prove itself (tests).
    #[cfg(feature = "ktest")]
    pub fn set_proof_deadline(ns: u64) {
        PROOF_NS.store(ns, Ordering::Relaxed);
    }

    /// Sets how long turns wait for the card's address (tests).
    #[cfg(feature = "ktest")]
    pub fn set_address_deadline(ns: u64) {
        ADDRESS_NS.store(ns, Ordering::Relaxed);
    }

    /// While `held`, the link finds the card without an address (tests).
    #[cfg(feature = "ktest")]
    pub fn hold_address(held: bool) {
        ADDRESS_HELD.store(held, Ordering::Relaxed);
    }

    /// Loses the card's lease at its next poll (tests); `false` if its
    /// address is not from a lease.
    #[cfg(feature = "ktest")]
    pub fn lose_lease() -> bool {
        with_net(|net| net.lose_lease())
    }

    /// Times the console was told that the broker does not hold the key
    /// (tests).
    #[cfg(feature = "ktest")]
    pub fn accel_told() -> u32 {
        LINK.with(|l| l.told)
    }

    /// Leaves the turns cells send unsent to the broker while `hold`, as a
    /// kernel that has not answered them yet (tests).
    #[cfg(feature = "ktest")]
    pub fn hold_accel_turns(hold: bool) {
        TURNS_HELD.store(hold, Ordering::Relaxed);
    }

    /// Leaves the broker's replies unread while `hold`, as a broker slow to
    /// answer (tests).
    #[cfg(feature = "ktest")]
    pub fn hold_accel_replies(hold: bool) {
        REPLIES_HELD.store(hold, Ordering::Relaxed);
    }

    /// Leaves the replies to the next `requests` until all are there, and
    /// takes them as from a broker that answers the last one first (tests).
    #[cfg(feature = "ktest")]
    pub fn reverse_accel_replies(requests: u32) {
        LAST_FIRST.store(requests, Ordering::Relaxed);
    }

    /// Whether they were taken so (tests).
    #[cfg(feature = "ktest")]
    pub fn accel_replies_reversed() -> bool {
        LAST_FIRST.load(Ordering::Relaxed) == 0
    }

    /// Has copies refused while `refuse`, as by a broker with too much to
    /// do (tests).
    #[cfg(feature = "ktest")]
    pub fn refuse_accel_forks(refuse: bool) {
        FORKS_REFUSED.store(refuse, Ordering::Relaxed);
    }

    /// Leaves the link alone while `hold`, as when no poll of the card
    /// comes in between (tests).
    #[cfg(feature = "ktest")]
    pub fn hold_accel_link(hold: bool) {
        LINK_HELD.store(hold, Ordering::Relaxed);
    }

    /// Sessions open at the broker, as its replies tell (tests).
    #[cfg(feature = "ktest")]
    pub fn accel_sessions_made() -> u32 {
        LINK.with(|l| l.made)
    }

    /// Whether every turn sent was taken and answered, and nothing is owed
    /// by the broker (tests and benchmarks).
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    pub fn accel_settled() -> bool {
        let quiet = LINK.with(|l| {
            l.waiting.is_empty() && l.sessions.iter().all(|s| !s.more && !s.busy && !s.opening)
        });
        quiet && !with_net(|net| net.has_turns())
    }

    /// Bytes of requests sent to any broker, since boot (tests).
    #[cfg(feature = "ktest")]
    pub fn accel_sent() -> u64 {
        LINK.with(|l| l.sent)
    }

    /// Closes every open session at the broker, as a broker evicting them
    /// would (design D6): the kernel keeps them, with their queued turns,
    /// and a later turn opens each one again (tests).
    #[cfg(feature = "ktest")]
    pub fn evict_accel_sessions() {
        LINK.with(|l| {
            let open: Vec<(u32, u32)> = l
                .sessions
                .iter_mut()
                .filter_map(|s| {
                    let open = (s.domain, s.broker?);
                    s.lose();
                    Some(open)
                })
                .collect();
            for (domain, session) in open {
                l.send(domain, NOBODY, &Request::Close { session });
            }
        });
    }

    /// Closes every open session at the broker and leaves the kernel to
    /// learn it from the next request's failure, as when a device is lost
    /// (tests).
    #[cfg(feature = "ktest")]
    pub fn drop_accel_sessions() {
        LINK.with(|l| {
            let open: Vec<(u32, u32)> = l
                .sessions
                .iter()
                .filter_map(|s| Some((s.domain, s.broker?)))
                .collect();
            for (domain, session) in open {
                l.send(domain, NOBODY, &Request::Close { session });
            }
        });
    }

    /// Has the broker refuse the next part of a context put back that is not
    /// its first, or not; whether one was still to be refused (tests).
    #[cfg(feature = "ktest")]
    pub fn refuse_accel_part(refuse: bool) -> bool {
        PART_REFUSED.swap(refuse, Ordering::Relaxed)
    }

    /// The broker's answer to the next turn is a token too long (tests).
    #[cfg(feature = "ktest")]
    pub fn shorten_accel_room() {
        ROOM_SHORT.store(true, Ordering::Relaxed);
    }

    /// The connection to the broker breaks (tests).
    #[cfg(feature = "ktest")]
    pub fn cut_accel_link() {
        with_net(|net| LINK.with(|l| l.lost(net, EIO)));
    }

    /// Times the link was polled, since boot (tests).
    #[cfg(feature = "ktest")]
    pub fn accel_polls() -> u64 {
        LINK.with(|l| l.polls)
    }

    /// Frames the kernel keeps for KV blocks of suspended cells (design
    /// D7, task 2.3; tests).
    #[cfg(feature = "ktest")]
    pub fn kv_kept_frames() -> usize {
        KEPT.with(|k| k.frames.len())
    }

    /// The sessions open under accelerator handle `grant`, those of its
    /// holder's copies among them.
    #[cfg(feature = "control")]
    pub fn accel_sessions(&mut self, grant: u32) -> u32 {
        self.with_handles(|net, _, _| net.sessions_of(grant).count() as u32)
    }

    /// Looks at the accelerator sessions with new turns (from
    /// [`serve_requests`](Self::serve_requests)), for the card's next poll
    /// to take and send ([`Link::pump`]).
    #[cold]
    #[inline(never)]
    pub(super) fn serve_turns(&mut self) {
        // Read once, at the first turn: the command line is not parsed on
        // every request.
        let at = LINK.with(|l| *l.at.get_or_insert_with(|| crate::wire::options().accel));
        for served in 1.. {
            let Some(end) = self.with_handles(|net, _, _| net.next_session()) else {
                break;
            };
            self.turns_wait(end, at.is_some());
            if served == super::asks::SERVED_MAX {
                super::asks::asked();
                break;
            }
        }
        // The card's next poll sends them ([`poll_accel`](Self::poll_accel)).
        ACTIVE.store(true, Ordering::Relaxed);
        self.wire_due = 0;
    }

    /// Turns wait on the session at `end`, made in the link at its first.
    /// Every turn of one that cannot be fails: without a `broker`, too.
    fn turns_wait(&mut self, end: SessionEnd, broker: bool) {
        let Some((cell, grant)) = self.with_handles(|net, _, _| net.session(end)) else {
            return;
        };
        let known = LINK.with(|l| {
            let s = l.sessions.iter_mut().find(|s| s.end == end);
            s.map(|s| s.more = true).is_some()
        });
        if known {
            return self.count_tokens(end, cell);
        }
        let made = match broker {
            true => self.new_session(end, cell, grant),
            false => Err(EIO),
        };
        let made = made.unwrap_or_else(|errno| Session {
            failing: Some((errno, usize::MAX)),
            tokens: None,
            ..Session::new(end, cell, 0, Fingerprint::default(), grant)
        });
        LINK.with(|l| l.sessions.push(Session { more: true, ..made }));
    }

    /// The session cell `cell` opened at `end` through its handle `grant`;
    /// the error number that refuses it.
    fn new_session(&mut self, end: SessionEnd, cell: u32, grant: u32) -> Result<Session, u32> {
        let domain = self.domain(cell).ok_or(EIO)?;
        let (accel, terms) = self
            .with_handles(|_, _, grants| {
                let x = grants.get(grant)?;
                match x.object() {
                    Object::Accel(a) => Some((a, *x.accel())),
                    _ => None,
                }
            })
            .ok_or(EACCES)?;
        // What ended closes at the broker before this one opens, and counts
        // no more against its handle.
        with_net(|net| LINK.with(|l| l.sweep(net)));
        LINK.with(|l| {
            let models = &l.accels.iter().find(|a| a.0 == accel).ok_or(ENOENT)?.1;
            let bit = terms.models.trailing_zeros() as usize;
            let model = *models.get(bit).ok_or(ENOENT)?;
            let others: u64 = l
                .sessions
                .iter()
                .filter(|s| s.grant == grant)
                .map(|s| s.held)
                .sum();
            Ok(Session {
                mem: terms.budget.mem.saturating_sub(others),
                ..Session::new(end, cell, domain, model, grant)
            })
        })
    }

    /// Counts the token ids the session at `end` keeps in the kernel
    /// memory of its cell `cell`, a frame at a time (design D10, decided
    /// by the coordinator); past the cell's memory quota, the session
    /// keeps none and gives back what was counted.
    fn count_tokens(&mut self, end: SessionEnd, cell: u32) {
        let found = LINK.with(|l| {
            let s = l.sessions.iter_mut().find(|s| s.end == end)?;
            let want = s
                .tokens
                .as_ref()
                .map_or(0, |t| t.len() as u64 * TOKEN_BYTES);
            let was = core::mem::replace(&mut s.cell, cell);
            Some((was, s.counted, want))
        });
        let Some((was, counted, want)) = found else {
            return;
        };
        // A copy's tokens were counted for its source, if at all.
        let counted = if was == cell { counted } else { 0 };
        if want <= counted {
            return LINK.with(|l| {
                if let Some(s) = l.sessions.iter_mut().find(|s| s.end == end) {
                    s.counted = counted;
                }
            });
        }
        let more = (want - counted).div_ceil(FRAME_SIZE) * FRAME_SIZE;
        let Some(charged) = self.with_live(cell, |l| l.frames.charge(more)) else {
            return; // counted at its next turn
        };
        if !charged && counted > 0 {
            self.with_live(cell, |l| l.frames.credit(counted));
        }
        LINK.with(|l| {
            if let Some(s) = l.sessions.iter_mut().find(|s| s.end == end) {
                match charged {
                    true => s.counted = counted + more,
                    false => (s.tokens, s.counted) = (None, 0),
                }
            }
        });
    }

    /// When the card is polled: the broker's replies to the sessions, and
    /// what they can send next. Polled more often while the broker owes a
    /// reply; the connection closes once no session is left.
    ///
    /// Inlined for the test of [`ACTIVE`]: the card's polls of a host
    /// without sessions pay for nothing more.
    #[inline(always)]
    pub(super) fn poll_accel(&mut self) {
        if ACTIVE.load(Ordering::Relaxed) {
            self.poll_link();
        }
    }

    /// [`poll_accel`](Self::poll_accel) while some session is open.
    #[cold]
    #[inline(never)]
    fn poll_link(&mut self) {
        #[cfg(feature = "ktest")]
        if LINK_HELD.load(Ordering::Relaxed) {
            return;
        }
        let at = LINK.with(|l| l.at.flatten());
        for (cell, bytes) in LINK.with(|l| core::mem::take(&mut l.credits)) {
            self.credit(cell, bytes);
        }
        let owed = with_net(|net| {
            LINK.with(|l| {
                #[cfg(feature = "ktest")]
                {
                    l.polls += 1;
                }
                l.sweep(net);
                l.pump(net);
                if let Some(at) = at {
                    l.replied = false;
                    let mut up = l.io(net, at);
                    if up && l.replied {
                        // The turns behind those just answered go now, not
                        // at the next poll.
                        l.pump(net);
                        up = l.out.is_empty() || l.io(net, at);
                    }
                    if !up {
                        l.lost(net, EIO);
                    }
                }
                if l.sessions.is_empty() && l.waiting.is_empty() && l.out.is_empty() {
                    // Nothing open, nothing owed: the connection closes, and
                    // the next session opens another.
                    l.hang_up(net);
                    ACTIVE.store(false, Ordering::Relaxed);
                }
                let owed = !l.waiting.is_empty() || !l.out.is_empty();
                match l.proved || !no_address(net) {
                    true => owed.then_some(IN_FLIGHT_POLL_NS),
                    // With no turn waiting, the card's own delay will do.
                    false => l.unaddressed.map(|_| ADDRESS_POLL_NS),
                }
            })
        });
        if let Some(delay) = owed {
            self.wire_delay = Some(self.wire_delay.map_or(delay, |d| d.min(delay)));
            self.wire_due = self.wire_due.min(now_ns() + delay);
        }
    }

    /// Charges what the poll of the link just made carried to the cells whose
    /// turns it was, with their part of the card's poll before it, which took
    /// `ns` (design D1 of `count-turns`).
    #[cold]
    #[inline(never)]
    pub(super) fn charge_turns(&mut self, ns: u64) {
        let frames = NET.with(|net| net.frames());
        let (empty, carried) = LINK.with(|l| {
            if frames[1] == 0 {
                l.empty = ns;
            }
            let queued = core::mem::take(&mut l.queued);
            let leaving = core::mem::replace(&mut l.leaving, queued);
            let mut carried = core::mem::take(&mut l.carried);
            carried.extend(leaving);
            if carried.iter().any(|c| c.bytes > 0) {
                l.last.clear();
                l.last
                    .extend(carried.iter().map(|c| Carried { ns: 0, ..*c }));
            } else if frames[0] > 0 {
                carried.extend_from_slice(&l.last);
            }
            (l.empty, carried)
        });
        let card = CardPoll { ns, empty, frames };
        let tree = self.tree.get();
        let charged: Vec<_> = charges(card, &carried, |id| tree.get(id).is_some()).collect();
        if round::MODE.load(Ordering::Relaxed) == 1 {
            core::hint::black_box(charged);
            return;
        }
        for (cell, ns) in charged {
            self.charge_part(cell, ns);
        }
    }
}

/// The model sessions of one cell, and the tokens of their contexts: `None`
/// once those of one are not kept ([`Session::tokens`]).
#[cfg(any(feature = "ktest", feature = "control"))]
#[derive(Debug, Clone, Copy)]
pub(super) struct Contexts {
    pub(super) cell: u32,
    pub(super) sessions: u32,
    pub(super) tokens: Option<u64>,
}

/// The [`Contexts`] of every cell that has a session, in the order of their
/// numbers; `None` if memory cannot hold them.
#[cfg(any(feature = "ktest", feature = "control"))]
pub(super) fn contexts() -> Option<Vec<Contexts>> {
    let mut all = Vec::new();
    if !any_session() {
        return Some(all);
    }
    // Only the boot CPU opens sessions, and it is here.
    let open = LINK.with(|l| l.sessions.len());
    all.try_reserve_exact(open).ok()?;
    with_net(|net| {
        LINK.with(|l| {
            for s in &mut l.sessions {
                if let Some((cell, _)) = net.session_near(s.end, &mut s.near) {
                    all.push(Contexts {
                        cell,
                        sessions: 1,
                        tokens: s.tokens.as_ref().map(|t| t.len() as u64),
                    });
                }
            }
        });
    });
    all.sort_unstable_by_key(|c| c.cell);
    all.dedup_by(|c, one| {
        let same = c.cell == one.cell;
        if same {
            one.sessions += c.sessions;
            one.tokens = one.tokens.zip(c.tokens).map(|(a, b)| a + b);
        }
        same
    });
    Some(all)
}

/// Whether some session is open ([`ACTIVE`]): otherwise no suspend has
/// any to save.
#[inline(always)]
pub(super) fn any_session() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// What the tokens and messages of cell `id`'s sessions take while it is
/// suspended: listed, then written into a list that grows, then into its
/// snapshot.
#[cold]
#[inline(never)]
pub(super) fn sessions_room(id: u32) -> u64 {
    let of = |net: &Net, s: &mut Session| {
        if net.session_near(s.end, &mut s.near)?.0 != id {
            return None;
        }
        let tokens = s.tokens.as_ref().map_or(0, |t| t.len() * 4);
        let queued = |end| net.channels().queued(end).unwrap_or_default();
        let ends = [queued(s.end.number), queued(s.end.number ^ 1)];
        let messages = ends.map(|(n, bytes)| (n + 1) * 32 + bytes);
        Some((512 + 6 * (tokens + messages[0] + messages[1])) as u64)
    };
    with_net(|net| LINK.with(|l| l.sessions.iter_mut().filter_map(|s| of(net, s)).sum()))
}

/// Whether `snapshot` has a page in the KV range ([`rhizo_cell::KV_BASE`]):
/// its pages are in increasing order, so one search tells.
pub(super) fn has_kv_pages(snapshot: &Snapshot) -> bool {
    let (mut lo, mut hi) = (0, snapshot.pages());
    while lo < hi {
        let mid = (lo + hi) / 2;
        let p = snapshot.page(mid);
        if p.virt + p.size.bytes() <= rhizo_cell::KV_BASE {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo < snapshot.pages() && snapshot.page(lo).virt < rhizo_cell::KV_END
}

/// The KV blocks the pages at `kv` of `snapshot` hold end to end, as far
/// as they cover `tokens` tokens and are whole.
fn read_blocks(snapshot: &Snapshot, kv: &[u64], tokens: usize) -> VecDeque<Vec<u8>> {
    let mut bytes = Vec::new();
    for &addr in kv {
        let Some(i) = snapshot.find(addr) else { break };
        let page = snapshot.page(i);
        let at = bytes.len();
        bytes.resize(at + FRAME_SIZE as usize, 0);
        let off = (addr - page.virt) as usize;
        match page.data {
            Data::Bytes(b) => bytes[at..].copy_from_slice(&b[off..off + FRAME_SIZE as usize]),
            Data::Frame(phys) => DirectMap.read_pages(phys + off as u64, &mut bytes[at..]),
        }
    }
    let (mut blocks, mut at, mut covered) = (VecDeque::new(), 0, 0);
    while covered < tokens {
        let Ok(len) = rhizo_accel::kv::KvBlock::encoded_len(&bytes[at..]) else {
            break;
        };
        let block = bytes[at..at + len].to_vec();
        covered += block_tokens(&block);
        blocks.push_back(block);
        // The next block starts on a page of its own (task 2.3).
        at += (len as u64).div_ceil(FRAME_SIZE) as usize * FRAME_SIZE as usize;
    }
    blocks
}

/// Most bytes of a KV block in the cell's frames (design D7, task 2.3).
const KV_BLOCK_BYTES: usize = 64 << 10;

/// Tier 1 (design D7, task 2.3): the KV blocks in cells' frames by
/// domain and content, each holding one reference of the kernel's own to
/// its frames, charged to no cell; and the block each such frame is of.
struct Kept {
    index: KvIndex<Vec<u64>>,
    frames: BTreeMap<u64, (u32, BlockId)>,
}

static KEPT: Global<Kept> = Global::new(Kept {
    index: KvIndex::new(),
    frames: BTreeMap::new(),
});

/// Whether [`KEPT`] holds a block: a snapshot's frames are looked up only
/// then.
static ANY_KEPT: AtomicBool = AtomicBool::new(false);

impl Kept {
    /// Drops the kernel's reference to each of `blocks` whose frames no
    /// one else holds any more; what goes with it is freed.
    fn sweep(&mut self, blocks: impl IntoIterator<Item = (u32, BlockId)>) {
        for (domain, id) in blocks {
            let alone = self.index.get(domain, id).is_some_and(|f| {
                f.iter()
                    .all(|&p| !KernelFrames.is_shared(p, PageSize::Small))
            });
            if !alone {
                continue;
            }
            for frames in self.index.release(domain, id) {
                for phys in frames {
                    self.frames.remove(&phys);
                    KernelFrames.free(phys, PageSize::Small);
                }
            }
        }
        ANY_KEPT.store(!self.index.is_empty(), Ordering::Relaxed);
    }

    /// Every block, for a [`sweep`](Self::sweep).
    fn blocks(&self) -> Vec<(u32, BlockId)> {
        let mut all: Vec<(u32, BlockId)> = self.frames.values().copied().collect();
        all.dedup();
        all
    }
}

/// [`release_frame`] for a snapshot holding KV pages: the kernel's own
/// reference to a block goes once no snapshot holds its frames (task 2.3).
/// Each cell counts a block in full, with nothing in its family's pot: what
/// [`map_block`] set aside for one more holder goes with each but the last.
pub(super) fn release_kv(phys: u64, size: PageSize, meter: Option<&Meter>) {
    if !ANY_KEPT.load(Ordering::Relaxed) {
        return release_frame(phys, size, meter);
    }
    KEPT.with(|k| {
        let block = k.frames.get(&phys).copied();
        match meter.filter(|_| block.is_some()) {
            None => release_frame(phys, size, meter),
            Some(meter) => {
                meter.hand_over(1, 0);
                KernelFrames.free(phys, size);
            }
        }
        // Besides the kernel, another snapshot holds it.
        if block.is_some() && KernelFrames.is_shared(phys, size) {
            memory::RESERVE.add(-1);
        }
        k.sweep(block);
    });
}

/// Maps `block` (encoded as `bytes`) read-only at `at` in the cell of
/// `live` (its tables `pt`, its domain `domain`), after block `parent`,
/// each frame counted in its memory: from the frames its domain keeps for
/// the same block, or written into new ones the kernel then keeps (design
/// D7, task 2.3). `None`, with nothing mapped, if the cell's memory does
/// not hold it.
fn map_block(
    live: &Live,
    pt: &PageTable<Format>,
    at: u64,
    domain: u32,
    parent: Option<BlockId>,
    block: &KvBlock,
    bytes: &[u8],
) -> Option<BlockId> {
    let len = (bytes.len() as u64).div_ceil(FRAME_SIZE) * FRAME_SIZE;
    let flags = PageFlags::USER | PageFlags::NO_EXECUTE;
    let meter = &live.frames;
    KEPT.with(|k| {
        let found = k.index.find(domain, &block.model, parent, &block.tokens);
        let mut frames = match found {
            Some(id) => k.index.get(domain, id)?.clone(),
            None => Vec::new(),
        };
        let mut page = alloc::vec![0u8; FRAME_SIZE as usize];
        let mut again = 0;
        let mapped = space::map_frames(
            pt,
            &mut DirectMap,
            &mut NewSpace,
            &mut cell_frames(meter),
            at,
            len,
            flags,
            &mut |i, mem, cell| {
                if let Some(&phys) = found.and(frames.get(i as usize)) {
                    // Counted in full, as a frame a fork shares is, and set
                    // aside once more until a holder goes (design D2 of
                    // `count-inherited-memory`): out of the cell's limit, or
                    // of what is free for one without.
                    if !meter.is_limited() && !cells_may_take(FRAME_SIZE) || !meter.count_again() {
                        return None;
                    }
                    again += 1;
                    cell.share(phys, PageSize::Small);
                    return Some(phys);
                }
                let phys = cell.alloc()?;
                let from = (i * FRAME_SIZE) as usize;
                let chunk = &bytes[from..bytes.len().min(from + FRAME_SIZE as usize)];
                page.fill(0);
                page[..chunk.len()].copy_from_slice(chunk);
                mem.write_pages(phys, &page);
                frames.push(phys);
                Some(phys)
            },
        );
        if mapped.is_err() {
            // Unmapped as frames of its family's, which these are not.
            meter.hand_over(0, again);
            memory::RESERVE.add(-again);
            return None;
        }
        if let Some(id) = found {
            return Some(id);
        }
        // Mapped, so the index's parent is of the same domain and model.
        let id = k
            .index
            .insert(domain, &block.model, parent, &block.tokens, || {
                frames.clone()
            })?;
        for &phys in &frames {
            KernelFrames.share(phys, PageSize::Small);
            k.frames.insert(phys, (domain, id));
        }
        ANY_KEPT.store(true, Ordering::Relaxed);
        Some(id)
    })
}

/// `blocks` (a broker's `Exported` replies) cut into blocks of at most
/// [`KV_BLOCK_BYTES`] each, in order; none past one that does not decode.
fn kv_blocks(blocks: &[Vec<u8>]) -> Vec<KvBlock> {
    let mut out = Vec::new();
    for bytes in blocks {
        let Ok(block) = KvBlock::decode(bytes) else {
            break;
        };
        let token = rhizo_accel::kv::data_bytes(&block.layout, 1).map_or(usize::MAX, |b| b + 4);
        let n = ((KV_BLOCK_BYTES - rhizo_accel::kv::HEADER_LEN) / token)
            .clamp(1, rhizo_accel::kv::MAX_TOKENS);
        match block.split(n) {
            Some(parts) if !parts.is_empty() => out.extend(parts),
            _ => break,
        }
    }
    out
}

/// An accelerator handle the host gives a cell loaded from bytes under
/// `label`, the label its snapshot's model sessions were opened under
/// (`rhizo load --bind-accel`, design D10): on accelerator `accel` with
/// `rights` and `terms`, as its `/run/rhizo/accel/<label>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccelBind {
    pub label: Vec<u8>,
    pub accel: u32,
    pub rights: Rights,
    pub terms: AccelTerms,
}

impl Host {
    /// The model sessions of cell `id` (`live`, off the scheduler), for its
    /// snapshot (design D10, task 2.5; the three choices decided by the
    /// coordinator): each one's KV exported by the broker, waited for until
    /// [`EXPORT_NS`] has passed, polling the card as
    /// [`exchange`](Self::exchange) does, and mapped read-only into the
    /// cell's KV range, where the snapshot takes its pages; each with its
    /// token ids. A session whose KV does not come in time, or does not
    /// fit its handle's `accel.kv_host` or the cell's memory, is saved with
    /// its token ids only. The sessions stay open at the broker.
    #[cold]
    #[inline(never)]
    pub(super) fn save_sessions(&mut self, id: u32, live: &Live) -> Vec<rhizo_snapshot::Session> {
        let mine = with_net(|net| {
            LINK.with(|l| {
                let mut any = false;
                l.sweep(net);
                for s in &mut l.sessions {
                    s.hold = net
                        .session_near(s.end, &mut s.near)
                        .is_some_and(|x| x.0 == id);
                    any |= s.hold;
                }
                any
            })
        });
        if !mine {
            return Vec::new();
        }
        let deadline = now_ns() + EXPORT_NS.load(Ordering::Relaxed);
        while Self::export_step() && now_ns() < deadline {
            self.wire_due = 0;
            self.poll_wire(now_ns());
        }
        let saved = with_net(|net| {
            LINK.with(|l| {
                let mut saved = Vec::new();
                let mut late = Vec::new();
                for s in l.sessions.iter_mut().filter(|s| s.hold) {
                    s.hold = false;
                    let blocks = match s.export.take() {
                        Some(x) if x.done && !x.failed => x.blocks,
                        Some(x) => {
                            late.push(x.id); // its replies, if they come, are dropped
                            Vec::new()
                        }
                        None => Vec::new(),
                    };
                    if let Some(tokens) = &s.tokens {
                        // Without the turn in flight, answered as failed.
                        let tokens = &tokens[..s.before.unwrap_or(tokens.len())];
                        let (turns, answers) = queues(net, s);
                        saved.push(Saved {
                            end: s.end,
                            grant: s.grant,
                            model: s.model,
                            tokens: tokens.to_vec(),
                            blocks,
                            turns,
                            answers,
                        });
                    }
                }
                l.waiting.retain(|w| !late.contains(&w.0));
                saved
            })
        });
        self.map_sessions(live, saved)
    }

    /// One step of a save's exports: an `Export` for each held session
    /// that can be exported now; whether some export is still owed.
    fn export_step() -> bool {
        LINK.with(|l| {
            let mut owed = false;
            let mut sends = Vec::new();
            for s in l.sessions.iter_mut().filter(|s| s.hold) {
                match (&s.export, s.broker) {
                    (Some(x), _) => owed |= !x.done && !x.failed,
                    (None, Some(session)) if !s.busy && !s.opening && !s.refill => {
                        sends.push((s.domain, s.end, session));
                        owed = true;
                    }
                    // Its context is not at the broker, or there is no way
                    // to it: saved with its tokens only.
                    (None, _) if !s.busy && (!s.opening || l.unaddressed.is_some()) => {}
                    (None, _) => owed = true, // a turn or an opening first
                }
            }
            for (domain, end, session) in sends {
                let id = l.send(domain, end, &Request::Export { session });
                if let Some(s) = l.sessions.iter_mut().find(|s| s.end == end) {
                    s.export = Some(Export {
                        id,
                        blocks: Vec::new(),
                        done: false,
                        failed: false,
                    });
                }
            }
            owed
        })
    }

    /// The records of `saved`, the sessions of `live`: the KV blocks of
    /// each mapped into its KV range, each from a page of its own, while
    /// they fit its handle's `accel.kv_host` and the cell's memory, every
    /// one counted in full (design D7, task 2.3). A block its domain
    /// already keeps is mapped from the same frames; any other is written
    /// into new frames the kernel then keeps for the domain.
    fn map_sessions(&mut self, live: &Live, saved: Vec<Saved>) -> Vec<rhizo_snapshot::Session> {
        let sockets: Vec<u32> = live.fs.sockets().collect();
        let pt = PageTable::<Format>::from_root(live.cell.root);
        let domain = live.cell.domain;
        let mut at = rhizo_cell::KV_BASE;
        let mut used: Vec<(u32, u64)> = Vec::new();
        let mut out = Vec::new();
        KEPT.with(|k| {
            let all = k.blocks();
            k.sweep(all);
        });
        // The capture refers to pages only with every table private: made so
        // here, it never copies KV that is counted as shared.
        let own = sharing(live.shares, || {
            pt.unshare_tables(&mut DirectMap, &mut KernelFrames).is_ok()
        });
        for s in saved {
            let found = self.with_handles(|net, _, grants| {
                let x = grants.get(s.grant)?;
                let socket = sockets
                    .iter()
                    .position(|&h| net.endpoint_of(h).is_some_and(|e| e.0 == s.end.number ^ 1))?;
                Some((x.label().clone(), x.accel().budget.kv_host, socket as u32))
            });
            let Some((label, kv_host, socket)) = found else {
                continue;
            };
            let mut held = used.iter().find(|u| u.0 == s.grant).map_or(0, |u| u.1);
            let mut kv = Vec::new();
            let mut parent = None;
            for block in kv_blocks(if own { &s.blocks } else { &[] }) {
                let mut bytes = Vec::new();
                block.encode(&mut bytes);
                let len = (bytes.len() as u64).div_ceil(FRAME_SIZE) * FRAME_SIZE;
                if held + len > kv_host || at + len > rhizo_cell::KV_END {
                    break;
                }
                let Some(id) = map_block(live, &pt, at, domain, parent, &block, &bytes) else {
                    break;
                };
                kv.extend((0..len / FRAME_SIZE).map(|i| at + i * FRAME_SIZE));
                (parent, held, at) = (Some(id), held + len, at + len);
            }
            match used.iter_mut().find(|u| u.0 == s.grant) {
                Some(u) => u.1 = held,
                None => used.push((s.grant, held)),
            }
            out.push(rhizo_snapshot::Session {
                label,
                socket,
                model: s.model,
                temperature: 0,
                seed: 0,
                tokens: s.tokens,
                kv,
                turns: s.turns,
                answers: s.answers,
            });
        }
        out
    }

    /// Cell `id` (`live`) resumed from `snapshot`, which it was suspended
    /// into here: each of its sessions the broker lost meanwhile is put
    /// back before its next turn, its KV imported from the snapshot's pages
    /// and the tokens they do not cover prefilled again; each one's token
    /// ids are counted in its memory again. The snapshot's KV range was
    /// dropped before the cell could run ([`Lazy::discard`]).
    #[cold]
    #[inline(never)]
    pub(super) fn resume_sessions(&mut self, id: u32, live: &Live, snapshot: &Snapshot) {
        let records = snapshot.handles().sessions;
        let sockets: Vec<u32> = live.fs.sockets().collect();
        let ends: Vec<(SessionEnd, usize)> = self.with_handles(|net, _, _| {
            records
                .iter()
                .enumerate()
                .filter_map(|(i, r)| {
                    let h = *sockets.get(r.socket as usize)?;
                    Some((net.session_at(net.endpoint_of(h)?.0 ^ 1)?, i))
                })
                .collect()
        });
        let mut put_back = false;
        let mut count = 0;
        LINK.with(|l| {
            for s in &mut l.sessions {
                let Some(&(_, i)) = ends.iter().find(|e| e.0 == s.end) else {
                    continue;
                };
                let r = &records[i];
                if s.broker.is_none() && !s.opening {
                    // Its own token ids, which an answer that came after
                    // the suspend may have added to.
                    s.restore = read_blocks(snapshot, &r.kv, r.tokens.len());
                    (s.refill, s.eager, s.imported) = (true, true, 0);
                    put_back = true;
                }
                s.cell = id;
                let was = s.counted;
                s.counted = s.tokens.as_ref().map_or(0, |t| {
                    (t.len() as u64 * TOKEN_BYTES).div_ceil(FRAME_SIZE) * FRAME_SIZE
                });
                // It never has fewer than it was suspended with.
                count += s.counted.saturating_sub(was);
            }
        });
        live.frames.bring(count);
        if put_back {
            ACTIVE.store(true, Ordering::Relaxed);
            self.wire_due = 0;
        }
    }
}

impl Host {
    /// Gives cell `live`, loaded from bytes and not yet run, the handles
    /// `binds` name, and puts back the model sessions `snapshot` recorded
    /// under their labels (design D10; the others read as closed, their KV
    /// dropped with the snapshot's KV range): each on a new channel, the
    /// cell's end in place of the reset socket its record names, the
    /// kernel's held as the session with the turns and answers the
    /// snapshot kept (format version 17), and, before any turn, opened at
    /// the broker, given the KV blocks of its pages if the handle reaches
    /// the model they were made by, and prefilled with the tokens no block
    /// covers. A handle refused, if one is: then none is given and no
    /// session put back.
    #[cold]
    #[inline(never)]
    pub(super) fn load_sessions(
        &mut self,
        live: &mut Live,
        snapshot: &Snapshot,
        binds: &[AccelBind],
    ) -> Option<CapError> {
        let mut granted = Vec::new();
        for b in binds {
            match self.bind_accel(live, b) {
                Ok(g) => granted.push((b, g)),
                Err(e) => {
                    // All or none: what it was given goes.
                    for (b, g) in granted {
                        let place = rhizo_fs::Place::Accel(&b.label);
                        let _ = change(live, |l| l.fs.rhizo_take(place));
                        let _ = self.revoke(Actor::Host, g);
                    }
                    return Some(e);
                }
            }
        }
        let mut records = snapshot.handles().sessions;
        records.retain(|r| granted.iter().any(|(b, _)| b.label == r.label.as_bytes()));
        if records.is_empty() {
            return None;
        }
        let (id, domain) = (live.cell.id, live.cell.domain);
        let mut replaced = Vec::new();
        let mut count = 0;
        for r in &records {
            let Some(&(b, g)) = granted.iter().find(|(b, _)| b.label == r.label.as_bytes()) else {
                continue;
            };
            let models = LINK.with(|l| {
                l.at.get_or_insert_with(|| crate::wire::options().accel);
                l.accels
                    .iter()
                    .find(|a| a.0 == b.accel)
                    .map(|a| a.1.clone())
            });
            let reach = |i: usize| b.terms.models >> i & 1 == 1;
            let models = models.unwrap_or_default();
            let same = models
                .iter()
                .enumerate()
                .any(|(i, m)| reach(i) && *m == r.model);
            let first = models.get(b.terms.models.trailing_zeros() as usize);
            let model = if same { Some(&r.model) } else { first };
            let Some(&model) = model else {
                continue;
            };
            let frames = &live.frames;
            let made = self.with_handles(|net, tree, grants| {
                let ch = super::held::new_channel(net, tree, id, frames)?;
                let [e0, e1] = rhizo_cap::Channels::endpoints(ch);
                if !super::held::queue(net, e1, &r.turns)
                    || !super::held::queue(net, e0, &r.answers)
                {
                    net.drop_channel(ch);
                    return None;
                }
                let rights = Rights::SEND | Rights::RECEIVE;
                let ask = Ask {
                    rights,
                    holder: id,
                    ..Ask::default()
                };
                let object = Object::Endpoint(e0);
                let Ok(mine) = grants.grant(tree, net.channels(), Actor::Host, object, ask) else {
                    net.drop_channel(ch);
                    return None;
                };
                let held = net.endpoint(e0, mine, rights);
                match held.and_then(|s| Ok((net.restore_session(e1, id, g)?, s))) {
                    Ok(made) => Some(made),
                    Err(_) => {
                        if let Ok(s) = held {
                            net.grant_gone(mine);
                            net.release(s);
                        }
                        let _ = grants.revoke(tree, Actor::Host, mine, &mut |_, _| {});
                        net.drop_channel(ch);
                        None
                    }
                }
            });
            let Some((end, socket)) = made else {
                continue;
            };
            replaced.push((r.socket as usize, socket));
            let counted = (r.tokens.len() as u64 * TOKEN_BYTES).div_ceil(FRAME_SIZE) * FRAME_SIZE;
            count += counted;
            let restore = match same {
                true => read_blocks(snapshot, &r.kv, r.tokens.len()),
                false => VecDeque::new(),
            };
            LINK.with(|l| {
                l.sessions.push(Session {
                    mem: b.terms.budget.mem,
                    tokens: Some(r.tokens.clone()),
                    counted,
                    restore,
                    refill: true,
                    eager: true,
                    ..Session::new(end, id, domain, model, g)
                });
            });
        }
        with_net(|net| super::held::replace_sockets(net, &mut live.fs, &replaced));
        live.frames.bring(count);
        if !replaced.is_empty() {
            ACTIVE.store(true, Ordering::Relaxed);
            self.wire_due = 0;
            // The turns it kept are taken as any.
            super::asks::asked();
        }
        None
    }

    /// The handle `b` names, granted by the host to cell `live` (not yet
    /// run) as its `/run/rhizo/accel/<label>`; refused as
    /// [`grant_accel`](Self::grant_accel) refuses it.
    fn bind_accel(&mut self, live: &mut Live, b: &AccelBind) -> Result<u32, CapError> {
        let label = Label::new(&b.label)?;
        if label.as_bytes().is_empty() {
            return Err(CapError::Invalid);
        }
        let ask = Ask {
            rights: b.rights,
            holder: live.cell.id,
            label: label.clone(),
            accel: b.terms,
        };
        let object = Object::Accel(b.accel);
        let g = self.with_handles(|net, tree, grants| {
            grants.grant(tree, net.channels(), Actor::Host, object, ask)
        })?;
        let place = rhizo_fs::Place::Accel(label.as_bytes());
        let refused = match change(live, |l| l.fs.rhizo_put(place, rhizo_fs::Kept::Grant(g))) {
            Ok(()) => return Ok(g),
            Err(rhizo_fs::Error::Exists) => CapError::Exists,
            Err(_) => CapError::NoMemory,
        };
        let _ = self.with_handles(|net, tree, grants| {
            grants.revoke(tree, Actor::Host, g, &mut |x, _| net.grant_gone(x))
        });
        Err(refused)
    }
}

/// Rounds of a turn, counted by mode.
pub(super) mod round {
    use super::now_ns;
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

    pub static MODE: AtomicU32 = AtomicU32::new(2);
    static LOOKS: AtomicU64 = AtomicU64::new(0);
    static SENT: AtomicU64 = AtomicU64::new(0);
    static FIRST: AtomicU64 = AtomicU64::new(0);
    static LAST: AtomicU64 = AtomicU64::new(0);
    static TURNS: AtomicU64 = AtomicU64::new(0);
    /// By mode: rounds of 4 us each, the looks of each, and those since the
    /// first frame that came.
    pub static TOOK: [[AtomicU32; 64]; 3] = [const { [const { AtomicU32::new(0) }; 64] }; 3];
    pub static SEEN: [[AtomicU32; 16]; 3] = [const { [const { AtomicU32::new(0) }; 16] }; 3];
    pub static AFTER: [[AtomicU32; 16]; 3] = [const { [const { AtomicU32::new(0) }; 16] }; 3];
    pub static SUM: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
    pub static LOOP: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

    const ORDER: [[u32; 3]; 6] = [
        [0, 1, 2],
        [2, 1, 0],
        [1, 2, 0],
        [0, 2, 1],
        [2, 0, 1],
        [1, 0, 2],
    ];

    pub fn on() -> bool {
        MODE.load(Relaxed) != 0
    }

    pub fn lap() -> u64 {
        if on() { now_ns() } else { 0 }
    }

    pub fn look(frames: [u32; 2]) {
        let n = LOOKS.fetch_add(1, Relaxed) + 1;
        if frames[0] > 0 && SENT.load(Relaxed) < n {
            let _ = FIRST.compare_exchange(0, n, Relaxed, Relaxed);
        }
    }

    /// A turn left: the next look gives the card its frame.
    pub fn sent() {
        SENT.store(LOOKS.load(Relaxed) + 1, Relaxed);
        FIRST.store(0, Relaxed);
    }

    /// Its answer goes to the cell.
    pub fn back() {
        let now = now_ns();
        let took = now - LAST.swap(now, Relaxed);
        let n = LOOKS.load(Relaxed);
        let turn = TURNS.fetch_add(1, Relaxed);
        let mode = MODE.load(Relaxed) as usize;
        if turn % 50 >= 2 {
            TOOK[mode][(took / 4000).min(63) as usize].fetch_add(1, Relaxed);
            SUM[mode].fetch_add(took.min(256_000), Relaxed);
            let seen = n - SENT.load(Relaxed).min(n);
            SEEN[mode][seen.min(15) as usize].fetch_add(1, Relaxed);
            LOOP[mode].fetch_add(seen, Relaxed);
            let first = FIRST.load(Relaxed);
            let after = if first == 0 { 15 } else { n - first };
            AFTER[mode][after.min(15) as usize].fetch_add(1, Relaxed);
        }
        let block = (turn + 1) / 50;
        MODE.store(
            ORDER[(block / 3 % 6) as usize][(block % 3) as usize],
            Relaxed,
        );
    }
}
