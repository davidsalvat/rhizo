//! Requests a cell sends on its kernel endpoint, `/run/rhizo/kernel`
//! (design D10 and D14 of `add-cell-hierarchy`), and the kernel's replies.
//!
//! The endpoint is a sequenced-packet channel whose peer is the kernel,
//! acting for the cell: one message is one frame of this protocol's
//! encoding, of [`VERSION`], whose kinds are those below and nothing else
//! (a host request is no cell request). A request names the handles it
//! uses ([`Ref`]) by their position among the channel endpoints its
//! message carries as `SCM_RIGHTS`, or, for a cell handle, which no
//! message carries, by its entry `/run/rhizo/cell/<label>`: never by a
//! number of the kernel's, so it names nothing it does not hold. A reply
//! carries the request's identifier, and the endpoints it gives as
//! `SCM_RIGHTS` beside it.
//!
//! Each request needs one right of the endpoint ([`CellRequest::right`]),
//! granted by the cell's creator. The bytes come from a cell, so decoding
//! checks everything, never panics and never allocates more than it was
//! given (design D3 of `add-control-plane`).

use super::{
    Egress, Error, HEADER_LEN, Limits, MAGIC, OnParentEnd, Reader, VERSION, Writer, rights,
};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Frame kinds of a cell's requests and of their replies.
mod kind {
    pub const SPAWN: u8 = 0x20;
    pub const CHANNEL: u8 = 0x21;
    pub const DERIVE: u8 = 0x22;
    pub const REVOKE: u8 = 0x23;
    pub const NARROW: u8 = 0x24;
    pub const REPARENT: u8 = 0x25;
    pub const PROMOTE: u8 = 0x26;
    pub const ADD: u8 = 0x27;
    pub const APPROVALS: u8 = 0x28;
    pub const ANSWER: u8 = 0x29;
    pub const LOCKFILE: u8 = 0x2a;
    pub const APPROVAL: u8 = 0x30;
    pub const DONE: u8 = 0x81;
    pub const FAILED: u8 = 0x82;
}

/// The rights of a kernel endpoint (design D9), one bit each. A request
/// needs one of them ([`CellRequest::right`]); decoding refuses any other
/// bit where rights of an endpoint are given.
pub mod kernel {
    /// `spawn`: make a child.
    pub const SPAWN: u8 = 1;
    /// `channel`: make a channel.
    pub const CHANNEL: u8 = 1 << 1;
    /// `derive`: make a handle with fewer rights from one held.
    pub const DERIVE: u8 = 1 << 2;
    /// `revoke`: take back what was derived from a handle held.
    pub const REVOKE: u8 = 1 << 3;
    /// `narrow`, `reparent` and `promote`: change where a descendant is in
    /// the tree or narrow what it may reach.
    pub const NARROW: u8 = 1 << 4;
    /// `add`: add a module within the cell's module policy (design D2 of
    /// `add-cell-modules`).
    pub const MODULES: u8 = 1 << 5;
    /// Every right of a kernel endpoint.
    pub const ALL: u8 = SPAWN | CHANNEL | DERIVE | REVOKE | NARROW | MODULES;
}

/// Most bytes of a lockfile a cell asks for a module with
/// ([`CellRequest::Lockfile`], design D5 of `add-cell-modules`).
pub const LOCKFILE_MAX: usize = 16 << 10;

/// Most bytes of lockfiles one `module requests` reply carries: far below a
/// frame's, so that the reply always fits one, and holds the longest.
pub const LOCKFILES_TAKEN: usize = 64 << 10;
const _: () = assert!(lockfile_row(LOCKFILE_MAX) <= LOCKFILES_TAKEN);

/// The bytes of a reply a lockfile of `len` bytes takes: its number, its
/// asker and its length come before it.
const fn lockfile_row(len: usize) -> usize {
    12 + len
}

/// How many of the waiting lockfiles, whose lengths are `waiting` from the
/// oldest, one reply takes: those before the first that does not fit.
pub fn lockfiles_taken(waiting: impl Iterator<Item = usize>) -> usize {
    let mut left = LOCKFILES_TAKEN;
    let fits = |len: &usize| {
        let rest = left.checked_sub(lockfile_row(*len));
        left = rest.unwrap_or(left);
        rest.is_some()
    };
    waiting.take_while(fits).count()
}

/// Whether others may have waited when a reply took lockfiles of these
/// lengths: not while the longest would still have fitted.
pub fn lockfiles_left(taken: impl Iterator<Item = usize>) -> bool {
    taken.map(lockfile_row).sum::<usize>() + lockfile_row(LOCKFILE_MAX) > LOCKFILES_TAKEN
}

/// Most handles one message carries (the channels' bound, design D10): a
/// request names a handle by its position among them, below this.
pub const MESSAGE_HANDLES: u8 = 16;

/// A handle a request names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    /// The channel endpoint at this position among the message's
    /// `SCM_RIGHTS` handles.
    Sent(u8),
    /// The requester's cell handle `/run/rhizo/cell/<label>`.
    Cell(Vec<u8>),
}

/// What a child is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A copy of the requester itself, as it is when the request arrives
    /// (design D13, fork from inside).
    Fork,
    /// A copy of the template the requester's cell handle of this label
    /// names, with the control right on it.
    Template(Vec<u8>),
    /// The program at `path` in the requester's own files, started with
    /// `argv`, on a copy of those files.
    Program { path: Vec<u8>, argv: Vec<Vec<u8>> },
}

/// A handle given to the child, derived with at most `rights` of its
/// own, as its `/run/rhizo` entry `label` (`chan/` for an endpoint,
/// `cell/` for a cell handle).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pass {
    pub handle: Ref,
    pub rights: u16,
    pub label: Vec<u8>,
}

/// A channel between a requester and its new child: the requester's end
/// comes with the reply, the child's is its `chan/<label>`, each with
/// `rights` ([`rights::CHANNEL`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub rights: u16,
    pub label: Vec<u8>,
}

/// A child, made at a cell's request (design D14): placed under the
/// requester, its limits carved from the requester's budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spawn {
    pub source: Source,
    /// Its label in the tree, `[A-Za-z0-9._-]`, which also names the
    /// requester's control handle on it, `cell/<label>`.
    pub label: Vec<u8>,
    pub limits: Limits,
    /// Its egress policy, within the requester's.
    pub egress: Egress,
    /// Its exposure ceiling; `None` takes the egress policy.
    pub ceiling: Option<Egress>,
    pub on_parent_end: OnParentEnd,
    /// The rights of the child's own kernel endpoint, some of the
    /// requester's ([`kernel`]); 0: the child gets none.
    pub kernel: u8,
    /// The handles the child gets, and no other.
    pub pass: Vec<Pass>,
    /// A channel to the child, if asked.
    pub channel: Option<Link>,
}

/// A module added as a child of the requester (design D1 and D2 of
/// `add-cell-modules`): a copy of the module table's template for
/// `module` at a version `version` is a prefix of (in whole parts; empty:
/// any), within the requester's module policy and carved from its module
/// budget, with the module's minimum limits where `limits` asks less. The
/// requester gets its control handle `cell/<label>` and the channel to it
/// `chan/<label>`; the module, the other end as `chan/parent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Add {
    pub module: Vec<u8>,
    pub version: Vec<u8>,
    pub label: Vec<u8>,
    pub limits: Limits,
    /// A module policy delegated to the module (design D3a), its budget
    /// on top of `limits`; `None`: the empty one. Encoded last, and only
    /// when present, so the frame of an add without one is the same as
    /// before the section (an addition to version 5). Boxed: inline, it
    /// made the kernel's spawn path cost more instructions
    /// (`cell.child_spawn_insns`).
    pub delegate: Option<Box<Modules>>,
}

/// A module policy (design D3 of `add-cell-modules`): a budget, who
/// approves, and the entries. Decoding checks only its shape; the kernel
/// refuses, with the reason, labels that are no labels and more entries
/// than a policy holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Modules {
    /// Modules alive at once.
    pub children: u32,
    pub memory: u64,
    pub cpu_ns: u64,
    pub sockets: u32,
    /// The operator approves, not the parent.
    pub host: bool,
    pub entries: Vec<Allow>,
}

/// One entry of a [`Modules`] policy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Allow {
    pub module: Vec<u8>,
    /// A version prefix in whole parts; empty: any.
    pub version: Vec<u8>,
    /// Caps on each module it allows (`u64::MAX`, `u32::MAX`: none).
    pub memory: u64,
    pub cpu_ns: u64,
    pub sockets: u32,
    /// [`allow`] bits.
    pub flags: u8,
}

/// The bits of [`Allow::flags`]; decoding refuses any other.
pub mod allow {
    /// Every add needs approval.
    pub const ASK: u8 = 1;
    /// Egress within the cell's needs no approval.
    pub const EGRESS_GRANTED: u8 = 1 << 1;
    /// Modules loaded unsigned match.
    pub const UNSIGNED: u8 = 1 << 2;
    pub const ALL: u8 = ASK | EGRESS_GRANTED | UNSIGNED;
}

/// A request a cell sends on its kernel endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellRequest {
    /// Make a child; replies its identifier as the requester sees it, and
    /// the requester's end of the channel to it if one was asked for.
    Spawn(Spawn),
    /// Make a channel whose ends both go to the requester, each with
    /// `rights` ([`rights::CHANNEL`]); replies the two ends.
    Channel { rights: u16 },
    /// A new handle on the object of `handle`, with at most `rights` of
    /// its own: an endpoint replied, or, with a `label`, an entry of
    /// `/run/rhizo` (`chan/` or `cell/`), as a cell handle must be.
    Derive {
        handle: Ref,
        rights: u16,
        label: Vec<u8>,
    },
    /// Revoke every grant derived from `handle`.
    Revoke { handle: Ref },
    /// Narrow the egress policy and ceiling of the descendant the cell
    /// handle `cell` controls.
    Narrow {
        cell: Vec<u8>,
        egress: Egress,
        ceiling: Option<Egress>,
    },
    /// Move the descendant the cell handle `cell` controls under the cell
    /// the handle `to` controls, or under the requester (`None`).
    Reparent { cell: Vec<u8>, to: Option<Vec<u8>> },
    /// Make the descendant the cell handle `cell` controls a root (design
    /// D2).
    Promote { cell: Vec<u8> },
    /// Add a module; replies the module child's identifier as the
    /// requester sees it.
    Add(Add),
    /// Receive the approval requests of the cell's children whose
    /// approver is their parent, as [`Approval`] messages on a channel at
    /// `/run/rhizo/approvals` (design D2 of `add-cell-modules`).
    Approvals,
    /// Approve or deny the [`Approval`] `id` the cell received.
    Answer { id: u32, approve: bool },
    /// Ask the operator for a new module: a lockfile of at most
    /// [`LOCKFILE_MAX`] bytes, kept by the kernel until the host takes it
    /// (design D5 of `add-cell-modules`); replies the request's number.
    Lockfile(Vec<u8>),
}

/// An add waiting for its approver (design D2 of `add-cell-modules`),
/// sent by the kernel on the approver's `/run/rhizo/approvals` as one
/// frame whose identifier is the approval's: the requester (`cell`, as
/// the approver sees it), the label it asked for, the module and version
/// it would get, the egress the module child would have, and the rest of
/// what approving it grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub cell: u32,
    pub label: Vec<u8>,
    pub module: Vec<u8>,
    pub version: Vec<u8>,
    pub egress: Egress,
    /// `None` only from a kernel of the version before, which does not
    /// say it.
    pub grants: Option<Box<Grants>>,
}

/// What an [`Approval`] grants besides (design D1 of
/// `show-whole-approvals`): the figures are those that will be charged,
/// not those asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grants {
    pub digest: [u8; 64],
    /// The module was loaded without a signature.
    pub unsigned: bool,
    /// The child's, its delegated slice among them.
    pub limits: Limits,
    /// For a file-only module, which makes no child: the module into
    /// whose children its files go (empty: into the requester).
    pub files: Option<Vec<u8>>,
    /// The module policy the child gets.
    pub delegate: Option<Box<Modules>>,
}

impl Approval {
    /// The frame of this approval request, numbered `id`.
    pub fn encode(&self, id: u32) -> Vec<u8> {
        let mut w = Writer::default();
        self.write(&mut w);
        super::encode_frame(kind::APPROVAL, id, &w.0)
    }

    /// Its fields, as the frame and the host's list of approvals carry
    /// them.
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.cell)
            .bytes(&self.label)
            .bytes(&self.module)
            .bytes(&self.version)
            .egress(&self.egress);
        let Some(g) = &self.grants else { return };
        w.0.extend_from_slice(&g.digest);
        w.u8(g.unsigned as u8).limits(&g.limits);
        w.u8(g.files.is_some() as u8);
        if let Some(into) = &g.files {
            w.bytes(into);
        }
        w.u8(g.delegate.is_some() as u8);
        if let Some(m) = &g.delegate {
            w.modules(m);
        }
    }

    /// The fields in `r`, of the `current` version or the one before.
    pub(crate) fn read(r: &mut Reader<'_>, current: bool) -> Result<Self, Error> {
        Ok(Approval {
            cell: r.u32()?,
            label: r.bytes()?,
            module: r.bytes()?,
            version: r.bytes()?,
            egress: r.egress()?,
            grants: match current {
                true => Some(Box::new(Grants {
                    digest: r.take(64)?.try_into().expect("64 bytes"),
                    unsigned: r.flag()?,
                    limits: r.limits()?,
                    files: r.flag()?.then(|| r.bytes()).transpose()?,
                    delegate: match r.flag()? {
                        true => Some(Box::new(r.modules()?)),
                        false => None,
                    },
                })),
                false => None,
            },
        })
    }

    /// The approval request in `message`, one whole frame, with its
    /// number.
    pub fn decode(message: &[u8]) -> Result<(u32, Self), Error> {
        let (kind, id, payload) = frame(message).map_err(|(_, e)| e)?;
        if kind != kind::APPROVAL {
            return Err(Error::UnknownKind);
        }
        let mut r = Reader(payload);
        let a = Approval::read(&mut r, true)?;
        r.end()?;
        Ok((id, a))
    }
}

impl CellRequest {
    /// The right of the kernel endpoint this request needs ([`kernel`]).
    pub fn right(&self) -> u8 {
        match self {
            CellRequest::Spawn(_) => kernel::SPAWN,
            CellRequest::Channel { .. } => kernel::CHANNEL,
            CellRequest::Derive { .. } => kernel::DERIVE,
            CellRequest::Revoke { .. } => kernel::REVOKE,
            CellRequest::Narrow { .. }
            | CellRequest::Reparent { .. }
            | CellRequest::Promote { .. } => kernel::NARROW,
            CellRequest::Add(_) | CellRequest::Lockfile(_) => kernel::MODULES,
            CellRequest::Approvals | CellRequest::Answer { .. } => kernel::SPAWN,
        }
    }

    /// Its name, in the record of its refusal.
    pub fn name(&self) -> &'static str {
        match self {
            CellRequest::Spawn(_) => "spawn",
            CellRequest::Channel { .. } => "channel",
            CellRequest::Derive { .. } => "derive",
            CellRequest::Revoke { .. } => "revoke",
            CellRequest::Narrow { .. } => "narrow",
            CellRequest::Reparent { .. } => "reparent",
            CellRequest::Promote { .. } => "promote",
            CellRequest::Add(_) => "add",
            CellRequest::Approvals => "approvals",
            CellRequest::Answer { .. } => "answer",
            CellRequest::Lockfile(_) => "lockfile",
        }
    }

    /// The positions among the message's handles this request names:
    /// each must be below the number of handles the message carries.
    pub fn sent(&self) -> Vec<u8> {
        let refs: Vec<&Ref> = match self {
            CellRequest::Spawn(s) => s.pass.iter().map(|p| &p.handle).collect(),
            CellRequest::Derive { handle, .. } | CellRequest::Revoke { handle } => {
                alloc::vec![handle]
            }
            _ => Vec::new(),
        };
        refs.into_iter()
            .filter_map(|r| match r {
                Ref::Sent(h) => Some(*h),
                Ref::Cell(_) => None,
            })
            .collect()
    }

    /// The frame of this request, with identifier `id`.
    pub fn encode(&self, id: u32) -> Vec<u8> {
        let mut w = Writer::default();
        let kind = match self {
            CellRequest::Spawn(s) => {
                match &s.source {
                    Source::Fork => w.u8(0),
                    Source::Template(t) => w.u8(1).bytes(t),
                    Source::Program { path, argv } => w.u8(2).bytes(path).list(argv, |w, a| {
                        w.bytes(a);
                    }),
                };
                w.bytes(&s.label)
                    .limits(&s.limits)
                    .egress(&s.egress)
                    .ceiling(&s.ceiling)
                    .u8(s.on_parent_end as u8)
                    .u8(s.kernel)
                    .list(&s.pass, |w, p| {
                        w.handle(&p.handle).u16(p.rights).bytes(&p.label);
                    });
                match &s.channel {
                    None => w.u8(0),
                    Some(l) => w.u8(1).u16(l.rights).bytes(&l.label),
                };
                kind::SPAWN
            }
            CellRequest::Channel { rights } => {
                w.u16(*rights);
                kind::CHANNEL
            }
            CellRequest::Derive {
                handle,
                rights,
                label,
            } => {
                w.handle(handle).u16(*rights).bytes(label);
                kind::DERIVE
            }
            CellRequest::Revoke { handle } => {
                w.handle(handle);
                kind::REVOKE
            }
            CellRequest::Narrow {
                cell,
                egress,
                ceiling,
            } => {
                w.bytes(cell).egress(egress).ceiling(ceiling);
                kind::NARROW
            }
            CellRequest::Reparent { cell, to } => {
                w.bytes(cell);
                match to {
                    None => w.u8(0),
                    Some(t) => w.u8(1).bytes(t),
                };
                kind::REPARENT
            }
            CellRequest::Promote { cell } => {
                w.bytes(cell);
                kind::PROMOTE
            }
            CellRequest::Add(a) => {
                w.bytes(&a.module)
                    .bytes(&a.version)
                    .bytes(&a.label)
                    .limits(&a.limits);
                if let Some(m) = &a.delegate {
                    w.modules(m);
                }
                kind::ADD
            }
            CellRequest::Approvals => kind::APPROVALS,
            CellRequest::Answer { id, approve } => {
                w.u32(*id).u8(*approve as u8);
                kind::ANSWER
            }
            CellRequest::Lockfile(lockfile) => {
                w.bytes(lockfile);
                kind::LOCKFILE
            }
        };
        super::encode_frame(kind, id, &w.0)
    }

    /// The request in `message`, one whole frame, with its identifier; or
    /// why it is refused, with the identifier when its header had one:
    /// [`Error::Version`] for another version, [`Error::UnknownKind`] for
    /// a kind no cell sends, [`Error::Malformed`] for anything else that
    /// does not read as a request, handles named past
    /// [`MESSAGE_HANDLES`] and rights outside their kind's included.
    pub fn decode(message: &[u8]) -> Result<(u32, Self), (u32, Error)> {
        let (kind, id, payload) = frame(message)?;
        let mut r = Reader(payload);
        let request = read(kind, &mut r)
            .and_then(|q| r.end().map(|()| q))
            .map_err(|e| (id, e))?;
        Ok((id, request))
    }
}

impl Writer {
    fn handle(&mut self, h: &Ref) -> &mut Self {
        match h {
            Ref::Sent(at) => self.u8(0).u8(*at),
            Ref::Cell(label) => self.u8(1).bytes(label),
        }
    }

    pub(crate) fn modules(&mut self, m: &Modules) -> &mut Self {
        self.u32(m.children)
            .u64(m.memory)
            .u64(m.cpu_ns)
            .u32(m.sockets)
            .u8(m.host as u8)
            .list(&m.entries, |w, e| {
                w.bytes(&e.module)
                    .bytes(&e.version)
                    .u64(e.memory)
                    .u64(e.cpu_ns)
                    .u32(e.sockets)
                    .u8(e.flags);
            })
    }
}

impl Reader<'_> {
    pub(crate) fn modules(&mut self) -> Result<Modules, Error> {
        Ok(Modules {
            children: self.u32()?,
            memory: self.u64()?,
            cpu_ns: self.u64()?,
            sockets: self.u32()?,
            host: self.flag()?,
            entries: self.list(|r| {
                Ok(Allow {
                    module: r.bytes()?,
                    version: r.bytes()?,
                    memory: r.u64()?,
                    cpu_ns: r.u64()?,
                    sockets: r.u32()?,
                    flags: match r.u8()? {
                        f if f & !allow::ALL == 0 => f,
                        _ => return Err(Error::Malformed),
                    },
                })
            })?,
        })
    }
}

/// The kind, identifier and payload of `message`, which must be exactly
/// one frame of [`VERSION`].
fn frame(message: &[u8]) -> Result<(u8, u32, &[u8]), (u32, Error)> {
    let Some((header, payload)) = message.split_at_checked(HEADER_LEN) else {
        return Err((0, Error::Malformed));
    };
    if header[..2] != MAGIC {
        return Err((0, Error::Malformed));
    }
    let id = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    if header[2] != VERSION {
        return Err((id, Error::Version));
    }
    if len as usize != payload.len() {
        return Err((id, Error::Malformed));
    }
    Ok((header[3], id, payload))
}

/// A handle a request names.
fn handle(r: &mut Reader<'_>) -> Result<Ref, Error> {
    Ok(match r.u8()? {
        0 => match r.u8()? {
            h if h < MESSAGE_HANDLES => Ref::Sent(h),
            _ => return Err(Error::Malformed),
        },
        1 => Ref::Cell(r.bytes()?),
        _ => return Err(Error::Malformed),
    })
}

/// The rights of a channel's end, none outside [`rights::CHANNEL`].
fn channel_rights(r: &mut Reader<'_>) -> Result<u16, Error> {
    match r.u16()? {
        x if x & !rights::CHANNEL == 0 => Ok(x),
        _ => Err(Error::Malformed),
    }
}

/// The request of `kind` in `r`.
fn read(kind: u8, r: &mut Reader<'_>) -> Result<CellRequest, Error> {
    Ok(match kind {
        kind::SPAWN => CellRequest::Spawn(Spawn {
            source: match r.u8()? {
                0 => Source::Fork,
                1 => Source::Template(r.bytes()?),
                2 => Source::Program {
                    path: r.bytes()?,
                    argv: r.list(Reader::bytes)?,
                },
                _ => return Err(Error::Malformed),
            },
            label: r.bytes()?,
            limits: r.limits()?,
            egress: r.egress()?,
            ceiling: r.ceiling()?,
            on_parent_end: match r.u8()? {
                0 => OnParentEnd::Cascade,
                1 => OnParentEnd::Promote,
                _ => return Err(Error::Malformed),
            },
            kernel: match r.u8()? {
                k if k & !kernel::ALL == 0 => k,
                _ => return Err(Error::Malformed),
            },
            pass: r.list(|r| {
                Ok(Pass {
                    handle: handle(r)?,
                    rights: r.u16()?,
                    label: r.bytes()?,
                })
            })?,
            channel: if r.flag()? {
                Some(Link {
                    rights: channel_rights(r)?,
                    label: r.bytes()?,
                })
            } else {
                None
            },
        }),
        kind::CHANNEL => CellRequest::Channel {
            rights: channel_rights(r)?,
        },
        kind::DERIVE => CellRequest::Derive {
            handle: handle(r)?,
            rights: r.u16()?,
            label: r.bytes()?,
        },
        kind::REVOKE => CellRequest::Revoke { handle: handle(r)? },
        kind::NARROW => CellRequest::Narrow {
            cell: r.bytes()?,
            egress: r.egress()?,
            ceiling: r.ceiling()?,
        },
        kind::REPARENT => CellRequest::Reparent {
            cell: r.bytes()?,
            to: if r.flag()? { Some(r.bytes()?) } else { None },
        },
        kind::PROMOTE => CellRequest::Promote { cell: r.bytes()? },
        kind::ADD => CellRequest::Add(Add {
            module: r.bytes()?,
            version: r.bytes()?,
            label: r.bytes()?,
            limits: r.limits()?,
            delegate: match r.0.is_empty() {
                true => None,
                false => Some(Box::new(r.modules()?)),
            },
        }),
        kind::APPROVALS => CellRequest::Approvals,
        kind::ANSWER => CellRequest::Answer {
            id: r.u32()?,
            approve: r.flag()?,
        },
        kind::LOCKFILE => CellRequest::Lockfile(r.bytes()?),
        _ => return Err(Error::UnknownKind),
    })
}

/// The kernel's answer to a [`CellRequest`], with the request's
/// identifier, and the handles it gives as `SCM_RIGHTS` beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellReply {
    /// Done: for a `spawn` or an `add`, the child's identifier as the
    /// requester sees it (its `getpid`), 0 for every other request.
    Done(u32),
    /// Refused or failed, changing nothing (design D19), with the Linux
    /// error number that says why (`EACCES` for a missing right, `EMLINK`
    /// past the depth or a chain, `EMFILE` past the handles, `EBADMSG`
    /// for a malformed request, ...).
    Failed(u16),
}

impl CellReply {
    /// The frame of this reply to request `id`.
    pub fn encode(&self, id: u32) -> Vec<u8> {
        let mut w = Writer::default();
        let kind = match *self {
            CellReply::Done(v) => {
                w.u32(v);
                kind::DONE
            }
            CellReply::Failed(errno) => {
                w.u16(errno);
                kind::FAILED
            }
        };
        super::encode_frame(kind, id, &w.0)
    }

    /// The reply in `message`, one whole frame, with its identifier.
    pub fn decode(message: &[u8]) -> Result<(u32, Self), Error> {
        let (kind, id, payload) = frame(message).map_err(|(_, e)| e)?;
        let mut r = Reader(payload);
        let reply = match kind {
            kind::DONE => CellReply::Done(r.u32()?),
            kind::FAILED => CellReply::Failed(r.u16()?),
            _ => return Err(Error::UnknownKind),
        };
        r.end()?;
        Ok((id, reply))
    }
}

#[cfg(test)]
#[path = "cell_tests.rs"]
pub(crate) mod cell_requests;
