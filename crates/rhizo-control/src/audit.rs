//! Audit records (design D18 of `add-cell-hierarchy`): what the kernel
//! refused (denials) and what the host administered, and the ring of
//! [`RING_BYTES`] that keeps records until they leave for the host.
//!
//! The ring never blocks and never grows: a record that does not fit is
//! counted as dropped, and the next one that fits carries the count. Every
//! record takes a sequence number, dropped ones too, so the host also sees
//! the gap. Repeats of a denial, or of a signal of the host, to one cell
//! with the same detail fold: the first of a second goes in at once, the
//! others are counted, and once that second is over one more record carries
//! their count. A cell's denials of one kind past [`NAMED`] different ones
//! in a second fold together, their record naming the last. So the counts
//! of a cell's records add up to its denials, unless records were dropped:
//! a dropped one counts as one, whatever its count. What cells cause fills
//! at most half of the ring. Time is passed in, never read.

use super::{Error, Reader, Writer};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Bytes of records the ring holds that the host has not taken.
pub const RING_BYTES: usize = 64 << 10;
/// Longest detail a record keeps (longer ones are cut).
pub const DETAIL_MAX: usize = 200;
// A fold keeps its detail's length in a byte.
const _: () = assert!(DETAIL_MAX <= u8::MAX as usize);
/// Folds at the same time; one more flushes the oldest.
const FOLDS: usize = 64;
/// Different denials of one kind by one cell in one second that get a fold
/// of their own.
const NAMED: usize = 4;
/// Bytes of the ring that records cells cause may fill: the rest is for
/// what the host does, whatever they do.
const CAUSED_BYTES: usize = RING_BYTES / 2;
const SECOND_NS: u64 = 1_000_000_000;
/// Bytes of a record before its detail.
const HEAD: usize = 41;

/// What a record is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A connection or datagram refused by an egress policy or the floor.
    Egress = 1,
    /// A scoped request reaching outside its subtree, or widening.
    Scope = 2,
    /// A tree request refused: no authority, or not applicable.
    Tree = 3,
    /// A loaded snapshot asked for more than it was given.
    Narrowed = 4,
    /// A template refused publication (it may hold a secret).
    Publish = 5,
    /// A connection to the control channel refused: it did not present
    /// the secret (change `authenticate-control-channel`).
    Auth = 6,
    /// Cells made by the host.
    Created = 16,
    /// A cell ended.
    Ended = 17,
    /// A cell moved in the tree.
    Moved = 18,
    /// A cell's egress policy and ceiling set.
    Policy = 19,
    /// A cell's limits set.
    Limits = 20,
    /// A template published on the host's attestation that it holds no
    /// secret.
    Attested = 21,
    /// A request from a client scoped to a subtree, let through.
    Scoped = 22,
    /// The host's deny floor set: its rules and the endpoints carved out.
    Floor = 23,
    /// A handle the host granted (its object, rights, label, holder and
    /// grant), a label bound at load among them (task 2.7).
    Granted = 24,
    /// A grant the host revoked, with what was derived from it.
    Revoked = 25,
    /// An add of a module waiting for its approver: the operator or the
    /// requester's parent (version 5, design D2 of `add-cell-modules`).
    /// For the operator, the event `rhizo approvals` follows.
    Asked = 26,
    /// A waiting add approved, and by whom.
    Approved = 27,
    /// A waiting add refused: denied (and by whom), past its deadline, or
    /// cancelled when its requester or approver ended or was suspended.
    Refused = 28,
    /// A module added with a policy delegated to it: its entries and
    /// budget (version 5, design D3a of `add-cell-modules`).
    Delegated = 29,
    /// A module the host loaded into the kernel's table: its name,
    /// version, digest, and whether it is unsigned (design D4 of
    /// `add-cell-modules`).
    ModuleLoaded = 30,
    /// A module the host dropped from the table, and the children it
    /// ended (design D4a).
    ModuleUnloaded = 31,
    /// A cell asked the operator for a new module with a lockfile: its
    /// number and size (version 6, design D5 of `add-cell-modules`).
    ModuleRequested = 32,
    /// A cell's deadline expired: its action and the cells it reached
    /// (design D4 of `add-budgets-v2`).
    Expired = 33,
    /// The host sent a cell a signal (version 10, design D9 of
    /// `add-signals`): which, and whether the cell got it, holds it while
    /// suspended, or it was dropped. These fold as denials do, by signal.
    Signaled = 34,
    /// The bytes of a cell or of a template about to leave for the host, or
    /// how many of them may have when that failed (version 14, change
    /// `record-saves-in-the-kernel`).
    Saved = 35,
    /// A volume of the VM's store made or removed (version 16, design D9 of
    /// `add-volumes`).
    Volume = 36,
    /// The host read files of a cell, or their names (version 20, design D8
    /// of `add-web-chat`). These fold: one file can take many requests.
    Read = 37,
}

impl Kind {
    pub const ALL: [Kind; 28] = [
        Kind::Egress,
        Kind::Scope,
        Kind::Tree,
        Kind::Narrowed,
        Kind::Publish,
        Kind::Auth,
        Kind::Created,
        Kind::Ended,
        Kind::Moved,
        Kind::Policy,
        Kind::Limits,
        Kind::Attested,
        Kind::Scoped,
        Kind::Floor,
        Kind::Granted,
        Kind::Revoked,
        Kind::Asked,
        Kind::Approved,
        Kind::Refused,
        Kind::Delegated,
        Kind::ModuleLoaded,
        Kind::ModuleUnloaded,
        Kind::ModuleRequested,
        Kind::Expired,
        Kind::Signaled,
        Kind::Saved,
        Kind::Volume,
        Kind::Read,
    ];

    /// Whether it is a refusal (these fold).
    pub fn is_denial(self) -> bool {
        (self as u8) < 16
    }

    /// Whether repeats of it by one cell in one second fold: denials, and
    /// what a script of the host's does by the thousand: signals, and reads
    /// of files.
    fn folds(self) -> bool {
        self.is_denial() || matches!(self, Kind::Signaled | Kind::Read)
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|k| *k as u8 == code)
    }

    /// Its name, in the host's log and `rhizo audit tail --kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Egress => "egress-denied",
            Kind::Scope => "scope-denied",
            Kind::Tree => "tree-denied",
            Kind::Narrowed => "load-narrowed",
            Kind::Publish => "publish-refused",
            Kind::Auth => "auth-refused",
            Kind::Created => "created",
            Kind::Ended => "ended",
            Kind::Moved => "moved",
            Kind::Policy => "policy",
            Kind::Limits => "limits",
            Kind::Attested => "publish-attested",
            Kind::Scoped => "scoped",
            Kind::Floor => "floor",
            Kind::Granted => "granted",
            Kind::Revoked => "revoked",
            Kind::Asked => "approval-asked",
            Kind::Approved => "approved",
            Kind::Refused => "approval-refused",
            Kind::Delegated => "delegated",
            Kind::ModuleLoaded => "module-loaded",
            Kind::ModuleUnloaded => "module-unloaded",
            Kind::ModuleRequested => "module-requested",
            Kind::Expired => "expired",
            Kind::Signaled => "signaled",
            Kind::Saved => "saved",
            Kind::Volume => "volume",
            Kind::Read => "files-read",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }
}

/// One audit record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The kernel's sequence number, from 1, counting dropped records.
    pub seq: u64,
    /// The kernel's time, in nanoseconds since it booted.
    pub ns: u64,
    pub kind: Kind,
    /// The cell, and the root of its domain (0: none, or none the host
    /// can name).
    pub cell: u32,
    pub domain: u32,
    /// How many times it happened: 1, or for a folded record its repeats
    /// in that second after the first, or the denials of this kind by this
    /// cell past the first few different ones.
    pub count: u32,
    /// Records dropped, the ring being full, since the record before.
    pub dropped: u64,
    /// What, for people (at most [`DETAIL_MAX`] bytes).
    pub detail: Vec<u8>,
}

/// The bytes of a record before its detail.
#[allow(clippy::too_many_arguments)]
fn head(
    seq: u64,
    ns: u64,
    kind: Kind,
    cell: u32,
    domain: u32,
    count: u32,
    dropped: u64,
    len: usize,
) -> [u8; HEAD] {
    let mut h = [0; HEAD];
    h[0..8].copy_from_slice(&seq.to_le_bytes());
    h[8..16].copy_from_slice(&ns.to_le_bytes());
    h[16] = kind as u8;
    h[17..21].copy_from_slice(&cell.to_le_bytes());
    h[21..25].copy_from_slice(&domain.to_le_bytes());
    h[25..29].copy_from_slice(&count.to_le_bytes());
    h[29..37].copy_from_slice(&dropped.to_le_bytes());
    h[37..41].copy_from_slice(&(len as u32).to_le_bytes());
    h
}

impl Record {
    pub(super) fn write(&self, w: &mut Writer) {
        let r = self;
        w.0.extend_from_slice(&head(
            r.seq,
            r.ns,
            r.kind,
            r.cell,
            r.domain,
            r.count,
            r.dropped,
            r.detail.len(),
        ));
        w.0.extend_from_slice(&r.detail);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Record {
            seq: r.u64()?,
            ns: r.u64()?,
            kind: Kind::from_code(r.u8()?).ok_or(Error::Malformed)?,
            cell: r.u32()?,
            domain: r.u32()?,
            count: r.u32()?,
            dropped: r.u64()?,
            detail: r.bytes()?,
        })
    }
}

/// Repeats of one denial by one cell in one second, after the first, or
/// all those past [`NAMED`] different ones.
#[derive(Debug)]
struct Fold {
    kind: Kind,
    cell: u32,
    domain: u32,
    second: u64,
    /// Whether the host caused it.
    host: bool,
    /// Those no record carries yet.
    count: u32,
    /// Whether it holds what has no fold of its own.
    rest: bool,
    /// Its detail (the last one's, for the rest), its first `len` bytes:
    /// kept in place, so that a denial takes no allocation of its own and a
    /// fold holds none while it waits.
    detail: [u8; DETAIL_MAX],
    len: u8,
}

impl Fold {
    fn detail(&self) -> &[u8] {
        &self.detail[..usize::from(self.len)]
    }

    fn set_detail(&mut self, detail: &[u8]) {
        self.detail[..detail.len()].copy_from_slice(detail);
        self.len = detail.len() as u8;
    }
}

/// The records the host has not taken, at most [`RING_BYTES`] of them.
#[derive(Debug)]
pub struct Ring {
    /// Records as their payloads, each after its length (`u16`); room for
    /// [`RING_BYTES`] taken once, at the first record.
    bytes: VecDeque<u8>,
    /// The last sequence number given.
    seq: u64,
    /// Records dropped since the last that went in.
    dropped: u64,
    folds: Vec<Fold>,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

/// `detail` in pieces that each fit a record, cut after a comma where there
/// is one.
pub fn pieces(detail: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut left = Some(detail);
    core::iter::from_fn(move || {
        let rest = left.take()?;
        if rest.len() <= DETAIL_MAX {
            return Some(rest);
        }
        let comma = rest[..DETAIL_MAX].iter().rposition(|&b| b == b',');
        let (piece, after) = rest.split_at(comma.map_or(DETAIL_MAX, |at| at + 1));
        left = Some(after);
        Some(piece)
    })
}

impl Ring {
    pub const fn new() -> Self {
        Self {
            bytes: VecDeque::new(),
            seq: 0,
            dropped: 0,
            folds: Vec::new(),
        }
    }

    /// Records `kind` about `cell` of domain `domain` at `now` (ns), which
    /// the host caused. It never waits: if the ring is full, the record is
    /// counted as dropped, and this returns `false`.
    pub fn record(&mut self, now: u64, kind: Kind, cell: u32, domain: u32, detail: &[u8]) -> bool {
        self.put(now, true, kind, cell, domain, detail)
    }

    /// As [`record`](Self::record), but caused by a cell, or by a stranger
    /// at the control channel: dropped once the ring is half full, so that
    /// none can displace what the host does.
    pub fn caused(&mut self, now: u64, kind: Kind, cell: u32, domain: u32, detail: &[u8]) {
        self.put(now, false, kind, cell, domain, detail);
    }

    /// Whether the record is in, or counted in a fold.
    fn put(
        &mut self,
        now: u64,
        host: bool,
        kind: Kind,
        cell: u32,
        domain: u32,
        detail: &[u8],
    ) -> bool {
        let detail = &detail[..detail.len().min(DETAIL_MAX)];
        self.expire(now);
        if kind.folds() {
            let (mut named, mut at) = (0, None);
            for (k, f) in self.folds.iter().enumerate() {
                if (f.host, f.kind, f.cell) != (host, kind, cell) {
                    continue;
                }
                named += usize::from(!f.rest);
                // The rest, unless one of its own is found.
                if !f.rest && f.detail() == detail {
                    at = Some(k);
                    break;
                }
                at = if f.rest { Some(k) } else { at };
            }
            if let Some(k) = at {
                let f = &mut self.folds[k];
                f.count = f.count.saturating_add(1);
                if f.rest {
                    f.set_detail(detail);
                }
                return true;
            }
            let rest = kind.is_denial() && named == NAMED;
            if self.folds.len() == FOLDS {
                let oldest = self.folds.remove(0);
                self.flush(&oldest, now);
            }
            if self.folds.try_reserve(FOLDS - self.folds.len()).is_ok() {
                let mut f = Fold {
                    kind,
                    cell,
                    domain,
                    second: now / SECOND_NS,
                    host,
                    count: u32::from(rest),
                    rest,
                    detail: [0; DETAIL_MAX],
                    len: 0,
                };
                f.set_detail(detail);
                self.folds.push(f);
                if rest {
                    return true;
                }
            }
        }
        self.push(now, host, kind, cell, domain, 1, detail)
    }

    /// Whether a record waits for the host at `now`.
    pub fn pending(&self, now: u64) -> bool {
        !self.bytes.is_empty()
            || self
                .folds
                .iter()
                .any(|f| f.count > 0 && f.second < now / SECOND_NS)
    }

    /// The oldest record not taken, folded counts of past seconds first
    /// put in.
    pub fn take(&mut self, now: u64) -> Option<Record> {
        self.expire(now);
        let len = u16::from_le_bytes([self.bytes.pop_front()?, self.bytes.pop_front()?]) as usize;
        let payload: Vec<u8> = self.bytes.drain(..len).collect();
        // The ring holds only what `push` wrote.
        Record::read(&mut Reader(&payload, true)).ok()
    }

    /// Puts in the counts of folds whose second is over.
    fn expire(&mut self, now: u64) {
        let second = now / SECOND_NS;
        while let Some(k) = self.folds.iter().position(|f| f.second < second) {
            let f = self.folds.remove(k);
            self.flush(&f, now);
        }
    }

    fn flush(&mut self, f: &Fold, now: u64) {
        if f.count > 0 {
            self.push(now, f.host, f.kind, f.cell, f.domain, f.count, f.detail());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        now: u64,
        host: bool,
        kind: Kind,
        cell: u32,
        domain: u32,
        count: u32,
        detail: &[u8],
    ) -> bool {
        self.seq += 1;
        let size = HEAD + detail.len();
        if self.bytes.capacity() < RING_BYTES
            && self
                .bytes
                .try_reserve_exact(RING_BYTES - self.bytes.len())
                .is_err()
        {
            self.dropped += 1;
            return false;
        }
        let room = if host { RING_BYTES } else { CAUSED_BYTES };
        if self.bytes.len() + 2 + size > room {
            self.dropped += 1;
            return false;
        }
        let h = head(
            self.seq,
            now,
            kind,
            cell,
            domain,
            count,
            self.dropped,
            detail.len(),
        );
        self.bytes.extend((size as u16).to_le_bytes());
        self.bytes.extend(h);
        self.bytes.extend(detail.iter().copied());
        self.dropped = 0;
        true
    }
}
