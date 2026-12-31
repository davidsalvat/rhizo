//! Cells' kernel endpoints (spec `cell-hierarchy`, "Kernel endpoint";
//! design D10 and D14 of `add-cell-hierarchy`, task 4.2): `/run/rhizo/kernel`
//! is one end of a channel whose other end the kernel holds, acting for
//! the cell. A cell's requests (`rhizo_control::cell`) wait there until the
//! boot CPU, the tree's only writer, takes them between slices
//! ([`Host::serve_requests`]) and answers each on the same channel.
//!
//! A request needs the matching right of the endpoint, names only handles
//! the cell holds (endpoints its message carries, cell handles by their
//! entry), and is refused with a Linux error number, changing nothing.

use super::*;
use rhizo_cap::{AccelBudget, Actor, Ask, Error as CapError, Label, Limits, Object, Rights};
use rhizo_control::cell::{CellReply, CellRequest, Ref, kernel};
use rhizo_fs::{Kept, Place};
use rhizo_hal::index;

pub(super) const ENOENT: u16 = 2;
pub(super) const EBADF: u16 = 9;
pub(super) const EAGAIN: u16 = 11;
pub(super) const ENOMEM: u16 = 12;
pub(super) const EACCES: u16 = 13;
pub(super) const EEXIST: u16 = 17;
pub(super) const EINVAL: u16 = 22;
pub(super) const EMFILE: u16 = 24;
pub(super) const EMLINK: u16 = 31;
pub(super) const EPIPE: u16 = 32;
pub(super) const ETIME: u16 = 62;
pub(super) const EBADMSG: u16 = 74;
pub(super) const EMSGSIZE: u16 = 90;
pub(super) const EOPNOTSUPP: u16 = 95;
pub(super) const ENOBUFS: u16 = 105;
pub(super) const ETOOMANYREFS: u16 = 109;
pub(super) const EDQUOT: u16 = 122;
pub(super) const EBUSY: u16 = 16;
pub(super) const ETIMEDOUT: u16 = 110;
pub(super) const ECANCELED: u16 = 125;
/// Not an error number: the request waits, and is answered later (an add
/// waiting for its approver, design D2 of `add-cell-modules`).
pub(super) const WAITS: u16 = 0;

/// Set when a call left a request on a kernel endpoint: the boot CPU
/// serves requests ([`Host::serve_requests`]) while it is set, and looks
/// before it waits.
pub(super) static ASKED: AtomicBool = AtomicBool::new(false);

/// Most requests, and turns, the boot CPU serves before it goes on with the
/// cells and the host: cells on other CPUs may ask as fast as it answers.
pub(super) const SERVED_MAX: usize = rhizo_cap::limits::QUEUE_MESSAGES_MAX as usize;

/// Longest the boot CPU goes on taking requests: half a slice. One
/// request can take as long as its cell takes to leave a system call on
/// another CPU, so their number alone bounds no time (change
/// `bound-request-looks`).
const SERVE_NS: u64 = rhizo_sched::SLICE_NS / 2;

/// What the last look at requests did, for in-kernel tests.
#[cfg(feature = "ktest")]
pub struct Look {
    /// The cells whose requests were answered, in order.
    cells: [u32; SERVED_MAX],
    served: usize,
    /// How many of them were refused.
    pub refused: usize,
    /// How many of them were done past the look's time, or more in a look
    /// since this was last read: a run's last comes after its last stop
    /// check.
    pub late: usize,
}

#[cfg(feature = "ktest")]
impl Look {
    const NONE: Self = Self {
        cells: [0; SERVED_MAX],
        served: 0,
        refused: 0,
        late: 0,
    };

    pub fn cells(&self) -> &[u32] {
        &self.cells[..self.served]
    }
}

#[cfg(feature = "ktest")]
static LAST: crate::sync::Global<Look> = crate::sync::Global::new(Look::NONE);

/// Of the cell `TIMES[0]`: when and where its last slice before the request
/// was read ended, when the request was read, the answer written, the work
/// done, and when and where the cell ran next; the idle CPUs and the ready
/// cells when it was read.
#[cfg(feature = "ktest")]
pub static TIMES: [core::sync::atomic::AtomicU64; 10] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 10];

#[cfg(feature = "ktest")]
pub(super) fn time(id: u32, what: usize, cpu: usize) {
    let get = |i: usize| TIMES[i].load(Ordering::Relaxed);
    let set = |i: usize, v: u64| TIMES[i].store(v, Ordering::Relaxed);
    if get(0) != u64::from(id) {
        return;
    }
    match what {
        1 if get(3) == 0 => (set(1, now_ns()), set(2, cpu as u64)),
        3 | 4 | 5 => (set(what, now_ns()), ()),
        6 if get(3) != 0 && get(6) == 0 => (set(6, now_ns()), set(7, cpu as u64)),
        _ => return,
    };
}

/// The last look at requests, if there was one since the last call.
#[cfg(feature = "ktest")]
pub fn last_look() -> Look {
    LAST.with(|l| core::mem::replace(l, Look::NONE))
}

/// A call left a request: the boot CPU is told, and woken if another CPU
/// made the call (it may be waiting for nothing else).
#[cold]
#[inline(never)]
pub(super) fn asked() {
    if !ASKED.swap(true, Ordering::AcqRel) && crate::arch::cpu::index() != 0 {
        crate::smp::wake(0);
    }
}

/// The error number of a refusal of the tree or the grant table.
pub(super) fn cap_errno(e: CapError) -> u16 {
    match e {
        CapError::NotFound => ENOENT,
        CapError::Exists => EEXIST,
        CapError::Denied => EACCES,
        CapError::TooDeep | CapError::TooManyChildren | CapError::TooComplex => EMLINK,
        CapError::Budget | CapError::Unlimited => EDQUOT,
        CapError::Cycle | CapError::Invalid => EINVAL,
        CapError::NoMemory | CapError::NoNumber => ENOMEM,
        CapError::TooManyHandles => EMFILE,
        CapError::Full | CapError::Closing => EAGAIN,
        CapError::Process => EBUSY,
        CapError::Pipe => EPIPE,
        CapError::TooBig => EMSGSIZE,
        CapError::TooManyRefs => ETOOMANYREFS,
    }
}

/// Refuses a child that `limits` leave nothing to run on, naming what is
/// missing (change `built-modules-answer`): `ENOMEM` without memory, `ETIME`
/// without CPU time, and `ENOBUFS` without a socket for the `channel` it is
/// given, which it could not open.
pub(super) fn can_run(limits: rhizo_cap::Limits, channel: bool) -> Result<(), u16> {
    match limits {
        l if l.memory == 0 => Err(ENOMEM),
        l if l.cpu_ns == 0 => Err(ETIME),
        l if channel && l.sockets == 0 => Err(ENOBUFS),
        _ => Ok(()),
    }
}

/// The error number of a refusal of a cell's files.
pub(super) fn fs_errno(e: rhizo_fs::Error) -> u16 {
    match e {
        rhizo_fs::Error::Exists => EEXIST,
        rhizo_fs::Error::NotFound => ENOENT,
        _ => ENOMEM,
    }
}

/// A label as a request gives it: `EINVAL` if it is none.
pub(super) fn label(bytes: &[u8]) -> Result<Label, u16> {
    Label::new(bytes).map_err(|_| EINVAL)
}

/// The tree's egress policy from a request's: `EINVAL` for a rule that is
/// none.
pub(super) fn egress(e: &rhizo_control::Egress) -> Result<rhizo_cap::Egress, u16> {
    use rhizo_control::{Egress as Wire, Proto};
    Ok(match e {
        Wire::None => rhizo_cap::Egress::None,
        Wire::Full => rhizo_cap::Egress::Full,
        Wire::Rules(rules) => {
            let rules: Option<Vec<rhizo_cap::Rule>> = rules
                .iter()
                .map(|r| {
                    let proto = match r.proto {
                        Proto::Tcp => rhizo_cap::Proto::Tcp,
                        Proto::Udp => rhizo_cap::Proto::Udp,
                        Proto::Any => rhizo_cap::Proto::Any,
                    };
                    rhizo_cap::Rule::new(proto, r.addr, r.prefix, r.lo, r.hi)
                })
                .collect();
            rhizo_cap::Egress::rules(&rules.ok_or(EINVAL)?).map_err(cap_errno)?
        }
    })
}

pub fn wire_limits(l: rhizo_cap::Limits) -> rhizo_control::Limits {
    rhizo_control::Limits {
        memory: l.memory,
        cpu_ns: l.cpu_ns,
        sockets: l.sockets,
        cells: l.cells,
    }
}

/// A module policy on the wire, `None` for the empty one (version 5).
pub fn wire_modules(p: &rhizo_cap::modules::Policy) -> Option<Box<rhizo_control::cell::Modules>> {
    use rhizo_control::cell::{Allow, allow};
    if p.is_empty() {
        return None;
    }
    let b = p.budget();
    let bit = |on: bool, bit: u8| if on { bit } else { 0 };
    Some(Box::new(rhizo_control::cell::Modules {
        children: b.children,
        memory: b.memory,
        cpu_ns: b.cpu_ns,
        sockets: b.sockets,
        host: p.approver() == rhizo_cap::modules::Approver::Host,
        entries: p
            .entries()
            .iter()
            .map(|e| Allow {
                module: e.module.as_bytes().to_vec(),
                version: e.version.as_bytes().to_vec(),
                memory: e.caps.memory,
                cpu_ns: e.caps.cpu_ns,
                sockets: e.caps.sockets,
                flags: bit(e.ask, allow::ASK)
                    | bit(e.egress_granted, allow::EGRESS_GRANTED)
                    | bit(e.unsigned, allow::UNSIGNED),
            })
            .collect(),
    }))
}

/// The wire's egress policy from the tree's.
pub fn wire_egress(e: &rhizo_cap::Egress) -> rhizo_control::Egress {
    use rhizo_cap::{Egress, Proto};
    use rhizo_control as wire;
    match e {
        Egress::None => wire::Egress::None,
        Egress::Full => wire::Egress::Full,
        Egress::Rules(rules) => wire::Egress::Rules(
            rules
                .iter()
                .map(|r| {
                    let ((addr, prefix), (lo, hi)) = (r.net(), r.ports());
                    wire::Rule {
                        proto: match r.proto() {
                            Proto::Tcp => wire::Proto::Tcp,
                            Proto::Udp => wire::Proto::Udp,
                            Proto::Any => wire::Proto::Any,
                        },
                        addr,
                        prefix,
                        lo,
                        hi,
                        opens: r.opens(),
                    }
                })
                .collect(),
        ),
    }
}

/// The `/run/rhizo` path of `place`.
pub(super) fn path(place: Place<'_>) -> Vec<u8> {
    let (dir, name): (&[u8], &[u8]) = match place {
        Place::Chan(l) => (b"/run/rhizo/chan/", l),
        Place::Cell(l) => (b"/run/rhizo/cell/", l),
        Place::Accel(l) => (b"/run/rhizo/accel/", l),
        Place::Inbox => (b"/run/rhizo/", b"inbox"),
        Place::Kernel => (b"/run/rhizo/", b"kernel"),
        Place::Approvals => (b"/run/rhizo/", b"approvals"),
    };
    [dir, name].concat()
}

impl Host {
    /// Gives live cell `id` a kernel endpoint with `rights`
    /// (`rhizo_control::cell::kernel`), as its `/run/rhizo/kernel`: the
    /// cell's creator grants it (design D10). Returns the grant of the
    /// cell's end. Refused, leaving nothing behind: `Invalid` for no
    /// rights or unknown ones, `NotFound` if the cell is not live, `Exists`
    /// if it has one, and as the grant table refuses an endpoint. The entry
    /// of a cell loaded from bytes, whose endpoint closed, is replaced.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell", feature = "control")),
        allow(
            dead_code,
            reason = "used by in-kernel tests, benchmarks and the control kernel"
        )
    )]
    pub fn grant_kernel(&mut self, id: u32, rights: u8) -> Result<u32, CapError> {
        if rights == 0 || rights & !kernel::ALL != 0 {
            return Err(CapError::Invalid);
        }
        match self.with_live(id, |l| l.fs.rhizo_entry(None, &path(Place::Kernel)).is_ok()) {
            None => return Err(CapError::NotFound),
            Some(true) if with_net(|net| net.kernel_rights(id)) != 0 => {
                return Err(CapError::Exists);
            }
            Some(true) => match self.change_files(id, |l| l.fs.rhizo_take(Place::Kernel)) {
                Some(Ok(Kept::Socket(old))) => with_net(|net| net.release(old)),
                Some(Err(rhizo_fs::Error::NoMemory)) => return Err(CapError::NoMemory),
                _ => {}
            },
            Some(false) => {}
        }
        let (g, s) = self.kernel_end(id, rights)?;
        let put = self.change_files(id, |l| l.fs.rhizo_put(Place::Kernel, Kept::Socket(s)));
        if put == Some(Ok(())) {
            return Ok(g);
        }
        // Its end reads as closed; the kernel's goes with the cell.
        self.with_handles(|net, tree, grants| undo_ends(net, tree, grants, &[(g, s)]));
        Err(CapError::NoMemory)
    }

    /// A kernel endpoint with `rights` for cell `id`: the grant and socket
    /// of the cell's end, which the caller puts in its files, and the
    /// kernel's end held for it.
    pub(super) fn kernel_end(&mut self, id: u32, rights: u8) -> Result<(u32, u32), CapError> {
        // The rights of the cell's end.
        const ENDPOINT: Rights = Rights::SEND.union(Rights::RECEIVE).union(Rights::CARRY);
        self.with_handles(|net, tree, grants| {
            let ch = net
                .channels_mut()
                .create(tree, Actor::Host, &|_| Limits::ZERO)?;
            let [mine, kernels] = rhizo_cap::Channels::endpoints(ch);
            let ask = Ask {
                rights: ENDPOINT,
                holder: id,
                label: Label::new(b"kernel")?,
                ..Ask::default()
            };
            let object = Object::Endpoint(mine);
            let made = grants
                .grant(tree, net.channels(), Actor::Host, object, ask)
                .and_then(|g| match net.endpoint(mine, g, ENDPOINT) {
                    Ok(s) => match net.serve(kernels, id, rights) {
                        Ok(()) => Ok((g, s)),
                        Err(_) => {
                            undo_ends(net, tree, grants, &[(g, s)]);
                            Err(CapError::NoMemory)
                        }
                    },
                    Err(_) => {
                        let _ = grants.revoke(tree, Actor::Host, g, &mut |_, _| {});
                        Err(CapError::NoMemory)
                    }
                });
            if made.is_err() {
                net.drop_channel(ch);
            }
            made
        })
    }

    /// Takes and answers the requests waiting on cells' kernel endpoints,
    /// one of each asker in turn: each answered with `done` or with the
    /// error number that refused it, and the endpoints it gives. Past
    /// [`SERVED_MAX`] or [`SERVE_NS`] the rest wait for the next look, which
    /// goes on with the next asker's.
    /// Each is the asker's CPU time (design D1 of `count-answers`).
    #[cold]
    #[inline(never)]
    pub(super) fn serve_requests(&mut self) {
        ASKED.store(false, Ordering::Release);
        // Ends found in the middle of another change of the tree come first
        // (`Host::gather`), here and before each request: a cell that knows
        // of an end asks with the budget it gave back.
        self.settle();
        // Notices between cells raise `ASKED` too (hook H1 of `add-signals`,
        // design D10): the host's loop tests one flag for both.
        if signals::NOTICES.load(Ordering::Relaxed) {
            self.serve_notices();
        }
        // Whether turns wait on accelerator sessions, learned with the last
        // request taken: no more locking for them when none do.
        let mut turns = false;
        let mut take = |net: &mut Net| {
            let asked = net.take_request();
            turns = net.has_turns();
            asked
        };
        let mut served = 0;
        let until = now_ns() + SERVE_NS;
        #[cfg(feature = "ktest")]
        LAST.with(|l| {
            *l = Look {
                late: l.late,
                ..Look::NONE
            };
        });
        #[cfg(feature = "ktest")]
        let mut past = 0;
        // After each request: whether the look ends with it.
        #[cfg_attr(not(feature = "ktest"), allow(unused_mut))]
        let mut ends = |served: usize, now: u64| {
            let late = now >= until;
            #[cfg(feature = "ktest")]
            {
                past += usize::from(late);
                LAST.with(|l| l.late = l.late.max(past));
            }
            late || served == SERVED_MAX
        };
        let mut full = false;
        while !full && let Some(asked) = self.with_handles(|net, _, _| take(net)) {
            self.settle();
            #[cfg(feature = "ktest")]
            LAST.with(|l| (l.cells[served], l.served) = (asked.cell, served + 1));
            served += 1;
            #[cfg(feature = "ktest")]
            {
                let (idle, ready) = self.shared.with(|s| (s.idle, s.sched.runnable()));
                TIMES[8].store(idle.into(), Ordering::Relaxed);
                TIMES[9].store(ready as u64, Ordering::Relaxed);
                time(asked.cell, 3, 0);
            }
            let ((), now) = self.costing(asked.cell, |h| {
                h.serve(&asked);
                #[cfg(feature = "ktest")]
                time(asked.cell, 4, 0);
            });
            #[cfg(feature = "ktest")]
            time(asked.cell, 5, 0);
            full = ends(served, now);
        }
        if full {
            ASKED.store(true, Ordering::Release);
        }
        if turns {
            self.serve_turns();
        }
    }

    /// Answers `asked`, or leaves it waiting.
    fn serve(&mut self, asked: &rhizo_net::Request) {
        let (id, reply, give) = match CellRequest::decode(&asked.bytes) {
            Err((id, rhizo_control::Error::UnknownKind)) => (id, Err(EOPNOTSUPP), Vec::new()),
            Err((id, _)) => (id, Err(EBADMSG), Vec::new()),
            Ok((id, request)) => match self.answer(asked, id, &request) {
                Ok((value, give)) => (id, Ok(value), give),
                Err(WAITS) => {
                    self.with_handles(|net, _, _| {
                        asked.handles.iter().for_each(|&h| net.release(h));
                    });
                    return;
                }
                Err(e) => {
                    // An add its policy refuses has its own record, which
                    // names the module.
                    let told = matches!(request, CellRequest::Add(_))
                        && asked.rights & request.right() != 0;
                    let why = match (e, &request) {
                        (EACCES, _) if !told => Some("EACCES"),
                        // What it was to narrow is as wide as before
                        // (design D1 of `share-narrowed-policies`).
                        (
                            ENOMEM,
                            CellRequest::Narrow { .. }
                            | CellRequest::Reparent { .. }
                            | CellRequest::Promote { .. },
                        ) => Some("ENOMEM"),
                        _ => None,
                    };
                    if let Some(why) = why {
                        let detail = alloc::format!("{} refused: {why}", request.name());
                        let kind = crate::audit::Kind::Tree;
                        crate::audit::caused(kind, asked.cell, 0, detail.as_bytes());
                    }
                    (id, Err(e), Vec::new())
                }
            },
        };
        #[cfg(feature = "ktest")]
        LAST.with(|l| l.refused += usize::from(reply.is_err()));
        let frame = match reply {
            Ok(value) => CellReply::Done(value),
            Err(e) => CellReply::Failed(e),
        }
        .encode(id);
        self.with_handles(|net, _, _| {
            asked.handles.iter().for_each(|&h| net.release(h));
            // A cell that reads no answers loses those past its queue.
            let _ = net.answer(asked.cell, &frame, &give);
        });
    }

    /// What `request` `id` from `asked.cell` gives: a value and endpoint
    /// sockets for the reply, the error number that refused it, or
    /// [`WAITS`] when it is answered later.
    fn answer(
        &mut self,
        asked: &rhizo_net::Request,
        id: u32,
        request: &CellRequest,
    ) -> Result<(u32, Vec<u32>), u16> {
        if asked.rights & request.right() == 0 {
            return Err(EACCES);
        }
        if request
            .sent()
            .iter()
            .any(|&i| usize::from(i) >= asked.handles.len())
        {
            return Err(EBADF);
        }
        let cell = asked.cell;
        match request {
            CellRequest::Spawn(spawn) => self.spawn_for(asked, spawn),
            CellRequest::Add(add) => Ok((self.request_add(cell, id, add)?, Vec::new())),
            CellRequest::Lockfile(lockfile) => {
                Ok((self.request_lockfile(cell, lockfile)?, Vec::new()))
            }
            CellRequest::Approvals => self.approvals_for(cell).map(|()| (0, Vec::new())),
            CellRequest::Answer { id, approve } => self
                .answer_for(cell, *id, *approve)
                .map(|()| (0, Vec::new())),
            CellRequest::Channel { rights } => {
                let ends = self.cell_channel(cell, Rights::from_bits(*rights), cell)?;
                Ok((0, ends.iter().map(|e| e.1).collect()))
            }
            CellRequest::Derive {
                handle,
                rights,
                label,
            } => {
                let g = self.named(asked, handle)?;
                let given = self.derive_for(cell, g, Rights::from_bits(*rights), label)?;
                Ok((0, given.into_iter().collect()))
            }
            CellRequest::Revoke { handle } => {
                let g = self.named(asked, handle)?;
                self.revoke_for(cell, g).map(|()| (0, Vec::new()))
            }
            CellRequest::Narrow {
                cell: l,
                egress: e,
                ceiling: c,
            } => {
                let t = self.controlled(asked, l)?;
                let e = egress(e)?;
                let c = match c {
                    Some(c) => egress(c)?,
                    None => e.clone(),
                };
                self.set_policy(t, e, c, Actor::Cell(cell))
                    .map_err(cap_errno)?;
                Ok((0, Vec::new()))
            }
            CellRequest::Reparent { cell: l, to } => {
                let t = self.controlled(asked, l)?;
                let to = match to {
                    Some(to) => self.controlled(asked, to)?,
                    None => cell,
                };
                self.reparent(t, to, Actor::Cell(cell)).map_err(cap_errno)?;
                Ok((0, Vec::new()))
            }
            CellRequest::Promote { cell: l } => {
                let t = self.controlled(asked, l)?;
                self.reparent(t, rhizo_cap::HOST, Actor::Cell(cell))
                    .map_err(cap_errno)?;
                Ok((0, Vec::new()))
            }
        }
    }

    /// The cell `asked.cell`'s handle `cell/<label>` names, which must
    /// carry the control right (`EACCES` without it or once revoked,
    /// `ENOENT` for no such handle).
    pub(super) fn controlled(
        &mut self,
        asked: &rhizo_net::Request,
        label: &[u8],
    ) -> Result<u32, u16> {
        let g = self.named(asked, &Ref::Cell(label.to_vec()))?;
        let held =
            self.with_handles(|_, _, grants| grants.get(g).map(|x| (x.object(), x.rights())));
        match held {
            Some((Object::Cell(t), r)) if r.contains(Rights::CONTROL) => Ok(t),
            Some((Object::Cell(_), _)) => Err(EACCES),
            _ => Err(ENOENT),
        }
    }

    /// The grant `r` names for `asked.cell`: an endpoint its message
    /// carries (`EBADF` once it reads as closed), or its cell handle
    /// `cell/<label>` (`ENOENT` if it has none, `EACCES` once revoked or
    /// gone with its cell).
    pub(super) fn named(&mut self, asked: &rhizo_net::Request, r: &Ref) -> Result<u32, u16> {
        match r {
            Ref::Sent(i) => {
                let h = *index::get(&asked.handles, usize::from(*i)).ok_or(EBADF)?;
                self.with_handles(|net, _, _| net.endpoint_of(h).map(|(_, g, _)| g))
                    .ok_or(EBADF)
            }
            Ref::Cell(l) => {
                let l = label(l)?;
                if l.as_bytes().is_empty() {
                    return Err(EINVAL);
                }
                let p = path(Place::Cell(l.as_bytes()));
                let entry = self.with_live(asked.cell, |live| live.fs.rhizo_entry(None, &p));
                let Some(Ok(Kept::Grant(g))) = entry else {
                    return Err(ENOENT);
                };
                let held = self.with_handles(|_, _, grants| {
                    grants
                        .entry(asked.cell, l.as_bytes(), g)
                        .is_some_and(|x| matches!(x.object(), Object::Cell(_)))
                });
                if held { Ok(g) } else { Err(EACCES) }
            }
        }
    }

    /// A channel cell `cell` makes (`channel`, or a channel to a child it
    /// asks for): its room counted against the cell's memory until it ends
    /// (design D10), its first end for the cell and its second for `to`
    /// (the cell itself or a child), both granted by the cell with
    /// `rights`. Returns each end's grant and socket, which holds the
    /// reference the reply or the holder's entry passes on.
    pub(super) fn cell_channel(
        &mut self,
        cell: u32,
        rights: Rights,
        to: u32,
    ) -> Result<[(u32, u32); 2], u16> {
        let room = rhizo_cap::ROOM;
        let charged = |l: &mut Live| {
            l.frames
                .charge_queue(room)
                .then(|| held::has_limit(&l.frames))
        };
        let Some(limited) = self.with_live(cell, charged).flatten() else {
            return Err(ENOMEM);
        };
        let made = self.with_handles(|net, tree, grants| {
            let ch = net
                .channels_mut()
                .create(tree, Actor::Cell(cell), &|_| Limits::ZERO)
                .map_err(|e| (cap_errno(e), false))?;
            if limited {
                net.channels_mut().counted(ch);
            }
            // From here the channel's end gives its room back.
            let mut made: Vec<(u32, u32)> = Vec::new();
            for (end, holder) in rhizo_cap::Channels::endpoints(ch)
                .into_iter()
                .zip([cell, to])
            {
                let ask = Ask {
                    rights,
                    holder,
                    ..Ask::default()
                };
                let object = Object::Endpoint(end);
                let one = grants
                    .grant(tree, net.channels(), Actor::Cell(cell), object, ask)
                    .map_err(cap_errno)
                    .and_then(|g| match net.endpoint(end, g, rights) {
                        Ok(s) => Ok((g, s)),
                        Err(_) => {
                            let _ = grants.revoke(tree, Actor::Host, g, &mut |_, _| {});
                            Err(ENOMEM)
                        }
                    });
                match one {
                    Ok(m) => made.push(m),
                    Err(e) => {
                        undo_ends(net, tree, grants, &made);
                        net.drop_channel(ch);
                        return Err((e, true));
                    }
                }
            }
            Ok([made[0], made[1]])
        });
        made.map_err(|(e, created)| {
            if !created {
                self.with_live(cell, |l| l.frames.credit_queue(room));
            }
            e
        })
    }

    /// Cell `cell` derives from its grant `g` one with at most `rights`
    /// (`derive`, design D9): an endpoint given back as a socket, or, with
    /// a `label`, an entry of its `/run/rhizo` (`chan/`, or `cell/` as a
    /// cell handle must be). Returns the socket to give.
    fn derive_for(
        &mut self,
        cell: u32,
        g: u32,
        rights: Rights,
        label_bytes: &[u8],
    ) -> Result<Option<u32>, u16> {
        let l = label(label_bytes)?;
        let object = self
            .with_handles(|_, _, grants| grants.get(g).map(rhizo_cap::Grant::object))
            .ok_or(EBADF)?;
        if !object.rights().contains(rights) {
            return Err(EINVAL);
        }
        let named = !l.as_bytes().is_empty();
        let place = match object {
            Object::Endpoint(_) if !named => None,
            Object::Endpoint(_) => Some(Place::Chan(l.as_bytes())),
            Object::Cell(_) if named => Some(Place::Cell(l.as_bytes())),
            _ => return Err(EINVAL),
        };
        if let Some(p) = place {
            match self.with_live(cell, |live| live.fs.rhizo_entry(None, &path(p)).is_ok()) {
                Some(false) => {}
                Some(true) => return Err(EEXIST),
                None => return Err(ENOENT),
            }
        }
        let (d, s) = self.with_handles(|net, tree, grants| {
            let ask = Ask {
                rights,
                holder: cell,
                label: l.clone(),
                ..Ask::default()
            };
            let d = grants
                .derive(tree, cell, g, ask, &|_| AccelBudget::ZERO)
                .map_err(cap_errno)?;
            match object {
                Object::Endpoint(e) => match net.endpoint(e, d, rights) {
                    Ok(s) => Ok((d, Some(s))),
                    Err(_) => {
                        let _ = grants.revoke(tree, Actor::Host, d, &mut |_, _| {});
                        Err(ENOMEM)
                    }
                },
                _ => Ok((d, None)),
            }
        })?;
        let Some(p) = place else {
            return Ok(s);
        };
        let kept = s.map_or(Kept::Grant(d), Kept::Socket);
        match self.put_entry(cell, p, kept) {
            Some(Ok(())) => Ok(None),
            put => {
                self.with_handles(|net, tree, grants| {
                    let _ = grants.revoke(tree, Actor::Host, d, &mut |id, _| net.grant_gone(id));
                    s.into_iter().for_each(|s| net.release(s));
                });
                Err(match put {
                    Some(Err(e)) => fs_errno(e),
                    _ => ENOENT,
                })
            }
        }
    }

    /// Cell `cell` revokes every grant derived from its grant `g`, which it
    /// keeps (`revoke`, design D9), as [`Host::revoke`] does a grant.
    fn revoke_for(&mut self, cell: u32, g: u32) -> Result<(), u16> {
        let views: Result<_, CapError> = self.with_handles(|net, _, grants| {
            let (mut gone, mut views) = (Vec::new(), Vec::new());
            grants.revoke_derived(cell, g, &mut |id, x| match view_gone(x) {
                Some(v) => views.push(v),
                None => gone.push(id),
            })?;
            gone.into_iter().for_each(|id| net.grant_gone(id));
            Ok(views)
        });
        let views = views.map_err(cap_errno)?;
        if !views.is_empty() {
            self.views_gone(&views);
        }
        Ok(())
    }
}
