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
//! Nothing here runs on the scheduling path: a cell waiting for tokens
//! blocks on its endpoint like on any socket (design D5).

use super::*;
use alloc::collections::VecDeque;
use rhizo_accel::frame::{self, Failure, Header, Params, Reply, Request};
use rhizo_accel::turn::{Answer, Turn};
use rhizo_accel::{Budget, Fingerprint};
use rhizo_cap::{AccelTerms, Actor, Ask, Error as CapError, Label, Object, Rights};
use rhizo_net::{Addr, Error as NetError, Family, Type};

const EACCES: u32 = 13;
const EIO: u32 = 5;
const EINVAL: u32 = 22;
const ENOENT: u32 = 2;
const EDQUOT: u32 = 122;
const ENOMEM: u32 = 12;

/// How often the card is polled while the broker owes a reply.
const IN_FLIGHT_POLL_NS: u64 = 100_000;

/// The kernel's side of the broker: one connection, the models of each
/// accelerator the host registered, and the sessions cells opened.
struct Link {
    /// The broker's address (`accel=`), once read.
    at: Option<Option<([u8; 4], u16)>>,
    socket: Option<rhizo_net::Handle>,
    connected: bool,
    out: Vec<u8>,
    inbound: Vec<u8>,
    next: u32,
    /// Each registered accelerator's models, in the order of their bits.
    accels: Vec<(u32, Vec<Fingerprint>)>,
    sessions: Vec<Session>,
    /// Requests the broker has not finished answering: identifier and the
    /// kernel's end of their session.
    waiting: Vec<(u32, u32)>,
}

/// One session, from its first turn.
struct Session {
    /// The kernel's end of its channel.
    end: u32,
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
    turns: VecDeque<Turn>,
    /// Device memory the broker last said it holds.
    held: u64,
    /// The handle that opened it.
    grant: u32,
}

static LINK: Global<Link> = Global::new(Link {
    at: None,
    socket: None,
    connected: false,
    out: Vec::new(),
    inbound: Vec::new(),
    next: 1,
    accels: Vec::new(),
    sessions: Vec::new(),
    waiting: Vec::new(),
});

/// Whether some session is open: the card is then polled for the broker.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// The error number a broker's failure gives the cell.
fn errno(f: Failure) -> u32 {
    match f {
        Failure::OverBudget => EDQUOT,
        Failure::NoModel => ENOENT,
        Failure::OutOfMemory => ENOMEM,
        Failure::Refused => EINVAL,
        Failure::NoSession | Failure::DeviceLost => EIO,
    }
}

impl Link {
    fn send(&mut self, domain: u32, end: u32, request: &Request) {
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        request.encode(Header { id, domain }, &mut self.out);
        self.waiting.push((id, end));
    }

    /// Sends what each session can send now: its opening, or its next
    /// turn once the last is answered.
    fn pump(&mut self) {
        let mut sends = Vec::new();
        for s in &mut self.sessions {
            if s.turns.is_empty() || s.busy || s.opening {
                continue;
            }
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
                    sends.push((s.domain, s.end, open));
                }
                Some(session) => {
                    let turn = s.turns.pop_front().expect("a turn waits");
                    s.busy = true;
                    if !turn.tokens.is_empty() {
                        let tokens = turn.tokens;
                        sends.push((s.domain, s.end, Request::Append { session, tokens }));
                    }
                    let params = Params {
                        max: turn.max,
                        temperature: 0,
                        seed: 0,
                    };
                    sends.push((s.domain, s.end, Request::Generate { session, params }));
                }
            }
        }
        for (domain, end, r) in sends {
            self.send(domain, end, &r);
        }
    }

    /// Ends every session's turns with `errno`: the broker is gone.
    fn lost(&mut self, net: &mut Net, errno: u32) {
        if let Some(h) = self.socket.take() {
            net.release(h);
        }
        self.connected = false;
        self.out.clear();
        self.inbound.clear();
        self.waiting.clear();
        for s in &mut self.sessions {
            // An opening session's turn is still queued.
            if s.busy {
                let _ = net.answer_turn(s.end, &Answer::Failed(errno).encode());
            }
            for _ in s.turns.drain(..) {
                let _ = net.answer_turn(s.end, &Answer::Failed(errno).encode());
            }
            (s.broker, s.busy, s.opening) = (None, false, false);
        }
    }

    /// One reply from the broker.
    fn reply(&mut self, net: &mut Net, header: Header, reply: Reply) {
        let Some(i) = self.waiting.iter().position(|w| w.0 == header.id) else {
            return;
        };
        let end = self.waiting[i].1;
        let last = !matches!(reply, Reply::Tokens { .. });
        if last {
            self.waiting.remove(i);
        }
        let Some(s) = self.sessions.iter_mut().find(|s| s.end == end) else {
            return; // it ended meanwhile; its close follows
        };
        match reply {
            Reply::Opened { session } => (s.broker, s.opening) = (Some(session), false),
            Reply::Tokens { tokens, done, .. } => {
                let _ = net.answer_turn(end, &Answer::Tokens(tokens).encode());
                s.busy &= !done;
            }
            Reply::Charge { mem, .. } => s.held = mem,
            // The kernel sends no fork yet.
            Reply::Closed { .. } | Reply::Forked { .. } => {}
            Reply::Failed { failure, .. } => {
                let e = errno(failure);
                if s.opening {
                    // Every turn waiting for the session fails with it.
                    for _ in s.turns.drain(..) {
                        let _ = net.answer_turn(end, &Answer::Failed(e).encode());
                    }
                    s.opening = false;
                } else if s.busy {
                    let _ = net.answer_turn(end, &Answer::Failed(e).encode());
                    s.busy = false;
                    // The rest of the turn's requests fail with it.
                    self.waiting.retain(|w| w.1 != end);
                }
                if failure == Failure::DeviceLost || failure == Failure::NoSession {
                    s.broker = None; // a later turn opens a new session
                }
            }
        }
    }

    /// Moves bytes to and from the broker; `false` once the link is lost.
    fn io(&mut self, net: &mut Net, at: ([u8; 4], u16)) -> bool {
        let h = match self.socket {
            Some(h) => h,
            None => match net.socket(Family::Inet, Type::Stream) {
                Ok(h) => {
                    self.socket = Some(h);
                    h
                }
                Err(_) => return false,
            },
        };
        if !self.connected {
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
        while !self.out.is_empty() {
            match net.send(h, &self.out, None) {
                Ok(n) => {
                    self.out.drain(..n);
                }
                Err(NetError::Again) => break,
                Err(_) => return false,
            }
        }
        loop {
            let inbound = &mut self.inbound;
            match net.recv(h, 64 << 10, false, &mut |b| {
                inbound.extend_from_slice(b);
                true
            }) {
                Ok(r) if r.len == 0 => return false,
                Ok(_) => {}
                Err(NetError::Again) => break,
                Err(_) => return false,
            }
        }
        loop {
            match Reply::decode(&self.inbound) {
                Ok((header, reply, used)) => {
                    self.inbound.drain(..used);
                    self.reply(net, header, reply);
                }
                Err(frame::Error::Short) => return true,
                // Spec `accelerators`, "A broker sends garbage".
                Err(_) => return false,
            }
        }
    }

    /// Closes at the broker the session that was at `end` before.
    fn forget(&mut self, end: u32) {
        let Some(i) = self.sessions.iter().position(|s| s.end == end) else {
            return;
        };
        let s = self.sessions.swap_remove(i);
        self.waiting.retain(|w| w.1 != end);
        if let Some(session) = s.broker {
            self.send(s.domain, u32::MAX, &Request::Close { session });
        }
    }

    /// Closes at the broker the sessions whose cell closed them (or that
    /// ended with their cell or handle).
    fn sweep(&mut self, net: &Net) {
        let mut closes = Vec::new();
        self.sessions.retain(|s| {
            let open = net.session(s.end).is_some();
            if !open && let Some(session) = s.broker {
                closes.push((s.domain, s.end, Request::Close { session }));
            }
            open
        });
        for (domain, end, r) in closes {
            self.send(domain, end, &r);
        }
    }
}

impl Host {
    /// Registers accelerator `id` (the host, design D5), served by the
    /// broker at `accel=`: the models it serves, one bit each in its
    /// handles' terms in this order, and the budget its handles are
    /// carved from.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests until protocol 6")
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

    /// Grants cell `holder` a handle on accelerator `id` with `rights` and
    /// `terms` (models and budget, within what was registered), as its
    /// `/run/rhizo/accel/<label>`; returns the grant. Refused as the grant
    /// table refuses it, and with `NotFound` if `holder` is not live,
    /// `Exists` if the label is taken, `Invalid` if it is no label.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests until protocol 6")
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
        let put = self.with_live(holder, |l| l.fs.rhizo_put(place, rhizo_fs::Kept::Grant(g)));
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

    /// Takes the turns waiting on accelerator sessions (from
    /// [`serve_requests`](Self::serve_requests)), for the card's next poll
    /// to send.
    #[cold]
    #[inline(never)]
    pub(super) fn serve_turns(&mut self) {
        let Some(mut next) = self.with_handles(|net, _, _| net.take_turn()) else {
            return;
        };
        // Read once, at the first turn: the command line is not parsed on
        // every request.
        let at = LINK.with(|l| *l.at.get_or_insert_with(|| crate::wire::options().accel));
        loop {
            let (end, bytes, first) = next;
            // No broker: every turn fails.
            let refused = match at {
                None => Some(EIO),
                Some(_) => self.take_turn(end, &bytes, first).err(),
            };
            if let Some(e) = refused {
                let failed = Answer::Failed(e).encode();
                self.with_handles(|net, _, _| net.answer_turn(end, &failed).ok());
            }
            match self.with_handles(|net, _, _| net.take_turn()) {
                Some(n) => next = n,
                None => break,
            }
        }
        if at.is_some() {
            // The card's next poll sends them ([`poll_accel`](Self::poll_accel)).
            ACTIVE.store(true, Ordering::Relaxed);
            self.wire_due = 0;
        }
    }

    /// Files turn `bytes` of the session at `end`, opening the session at
    /// its `first` turn; the error number that refuses it.
    fn take_turn(&mut self, end: u32, bytes: &[u8], first: bool) -> Result<(), u32> {
        if first {
            // An ended session whose end number this one took: closed at
            // the broker before this one opens.
            LINK.with(|l| l.forget(end));
        }
        let turn = Turn::decode(bytes).ok_or(EINVAL)?;
        if !first {
            return LINK.with(|l| {
                let s = l.sessions.iter_mut().find(|s| s.end == end).ok_or(EIO)?;
                s.turns.push_back(turn);
                Ok(())
            });
        }
        let (cell, grant) = self.with_handles(|net, _, _| net.session(end)).ok_or(EIO)?;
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
            l.sessions.push(Session {
                end,
                domain,
                model,
                mem: terms.budget.mem.saturating_sub(others),
                broker: None,
                opening: false,
                busy: false,
                turns: VecDeque::from([turn]),
                held: 0,
                grant,
            });
            Ok(())
        })
    }

    /// When the card is polled: the broker's replies to the sessions, and
    /// what they can send next. Polled more often while the broker owes a
    /// reply; the connection closes once no session is left.
    pub(super) fn poll_accel(&mut self) {
        if !ACTIVE.load(Ordering::Relaxed) {
            return;
        }
        let Some(at) = LINK.with(|l| l.at.flatten()) else {
            return;
        };
        let owed = with_net(|net| {
            LINK.with(|l| {
                l.sweep(net);
                l.pump();
                if !l.io(net, at) {
                    l.lost(net, EIO);
                }
                if l.sessions.is_empty() && l.waiting.is_empty() && l.out.is_empty() {
                    // Nothing open, nothing owed: the connection closes, and
                    // the next session opens another.
                    if let Some(h) = l.socket.take() {
                        net.release(h);
                    }
                    (l.connected, l.inbound) = (false, Vec::new());
                    ACTIVE.store(false, Ordering::Relaxed);
                }
                !l.waiting.is_empty() || !l.out.is_empty()
            })
        });
        if owed {
            self.wire_delay = Some(
                self.wire_delay
                    .map_or(IN_FLIGHT_POLL_NS, |d| d.min(IN_FLIGHT_POLL_NS)),
            );
            self.wire_due = self.wire_due.min(now_ns() + IN_FLIGHT_POLL_NS);
        }
    }
}
