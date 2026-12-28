//! The handles section of format version 12 (design D13 of
//! `add-cell-hierarchy`): one record per handle the cell holds, and the
//! messages queued on the endpoints of the channels a snapshot (or a
//! bundle of a subtree) keeps whole. Version 13 adds views (D11), version
//! 15 the cell's model sessions (design D10 of `add-accelerators`),
//! version 17 the messages waiting on them, version 20 volumes on disk
//! (design D8 of `add-volumes`).
//!
//! ```text
//! handles  count u32, then per handle: kind u8 (0 cell, 1 channel
//!          endpoint, 2 view, 3 volume on disk (version 20)), rights u16, label length u8, socket u32 (an
//!          endpoint: the index of the socket record its descriptor or
//!          entry holds; a view or a volume: the index of its live mount point among
//!          those of the files section, in the order of their inodes; a
//!          cell handle: u32::MAX), link u32 (an endpoint of a channel kept
//!          whole: channel << 1 | side, channels numbered from 0 in the
//!          snapshot or its bundle; u32::MAX: none), boot u64 and key u64
//!          (a cell handle, a view or a volume: where the kernel that took
//!          the snapshot finds it again; 0 and 0 otherwise), label bytes
//!                                                (28 bytes and the label),
//!          and for a volume its identity [16] and commit u64 (the one that
//!          holds every change made to it when the snapshot was taken)
//! messages count u32, then per message, oldest first on each endpoint:
//!          link u32 (the endpoint it waits on), length u32, bytes
//! sessions (version 15, only when there is one) count u32, then per model
//!          session: label length u8, socket u32 (the index of the socket
//!          record of the cell's end of the session), model [32] (the
//!          model's fingerprint), temperature u32 (thousandths), seed u64,
//!          tokens u32, KV pages u32, label bytes, the token ids (u32
//!          each), then each KV page as the address of a page record of
//!          the snapshot (u64 each, increasing)
//! queues   (version 17, only when a session has a message waiting) count
//!          u32, then per message, oldest first on each session and way:
//!          session u32 (its place among the sessions), way u8 (0: a turn
//!          of the cell the kernel has not answered, 1: an answer the cell
//!          has not read), length u32, bytes
//! ```
//!
//! A section with no session ends after its messages, as a version-14
//! section does: a version-14 snapshot reads as having no session. One
//! whose sessions have no message waiting ends after them, as a
//! version-16 section does: a version-16 snapshot reads as having none.
//!
//! The section carries no authority: a record names no kernel object.
//! The kernel that took the snapshot finds a cell handle or a view again
//! by its key (derived from a secret no snapshot holds) and an endpoint by
//! its socket record's park; anyone else drops every record unless the
//! host binds its label, and rebuilds only the channels whose two ends the
//! snapshot (or its bundle) holds. A model session likewise names no
//! accelerator: it is restored only under a label the host binds to a
//! handle it holds ([`Handles::keep_bound_sessions`]), and otherwise reads
//! as closed, its KV pages dropped.

use alloc::vec::Vec;
use rhizo_cap::limits::{
    CHANNELS_MAX, DESCRIPTORS_MAX, HANDLES_MAX, LABEL_MAX, MESSAGE_MAX, QUEUE_BYTES_MAX,
    QUEUE_MESSAGES_MAX,
};
use rhizo_cap::{Label, Object, Rights};
use rhizo_fs::store::format::Id;
use rhizo_net::{Family, Record, Type};

/// No socket record, no link.
const NONE: u32 = u32::MAX;
/// Bytes of a record before its label.
const RECORD: usize = 28;
/// Bytes of a volume's record after its label.
const VOLUME: usize = 24;
/// Bytes of a session record before its label, tokens and KV pages.
const SESSION: usize = 57;
/// Bytes of a waiting message before its bytes: session, way, length.
const QUEUED: usize = 9;

/// What a handle is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A cell (`/run/rhizo/cell/<label>`).
    Cell,
    /// A channel endpoint (a descriptor, or `/run/rhizo/chan/<label>`).
    Endpoint,
    /// A live view, mounted in the cell's files (version 13).
    View,
    /// A view of a volume on disk (version 20): its identity, and the
    /// commit that holds every change made to it when the snapshot was
    /// taken.
    Volume { id: Id, commit: u64 },
}

impl Kind {
    /// Every right a handle of this kind may hold.
    fn rights(self) -> Rights {
        match self {
            Kind::Cell => Object::Cell(0).rights(),
            Kind::Endpoint => Object::Endpoint(0).rights(),
            Kind::View | Kind::Volume { .. } => Object::View(0).rights(),
        }
    }
    /// Whether it is on a live view, of files in memory or of a volume.
    pub fn is_view(self) -> bool {
        matches!(self, Kind::View | Kind::Volume { .. })
    }
    /// Bytes its record has after the label.
    fn tail(self) -> usize {
        match self {
            Kind::Volume { .. } => VOLUME,
            _ => 0,
        }
    }
}

/// One handle as a snapshot keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handle {
    pub kind: Kind,
    pub rights: Rights,
    /// The label the granter chose (empty for an endpoint received as
    /// `SCM_RIGHTS` and for an owner's view of its own files); never empty
    /// for a cell handle, whose entry it names.
    pub label: Label,
    /// An endpoint: the socket record its descriptor or entry holds. A
    /// view: its live mount point's place among the files'.
    pub socket: Option<u32>,
    /// An endpoint of a channel kept whole: `channel << 1 | side`.
    pub link: Option<u32>,
    /// A cell handle or a view: the boot that took the snapshot and the
    /// key under which it finds the handle again.
    pub park: Option<(u64, u64)>,
}

/// One model session as a snapshot keeps it (version 15): what a broker
/// with the same model needs to continue it, or to compute it again from
/// its tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The label of the accelerator handle it was opened under.
    pub label: Label,
    /// The socket record of the cell's end of the session.
    pub socket: u32,
    /// The model's fingerprint.
    pub model: [u8; 32],
    /// Sampling: temperature in thousandths, and the sampler's seed.
    pub temperature: u32,
    pub seed: u64,
    /// The token ids of its context.
    pub tokens: Vec<u32>,
    /// Its KV blocks, as the addresses of the snapshot's page records that
    /// hold them, increasing: by reference, like any page.
    pub kv: Vec<u64>,
    /// The turns the cell sent that the kernel had not answered, oldest
    /// first (version 17): a snapshot loaded elsewhere takes them again.
    pub turns: Vec<Vec<u8>>,
    /// The answers the cell had not read, oldest first (version 17).
    pub answers: Vec<Vec<u8>>,
}

impl Session {
    /// Its two queues, turns (way 0) then answers (way 1).
    fn queues(&self) -> [&Vec<Vec<u8>>; 2] {
        [&self.turns, &self.answers]
    }
}

/// The handles section: the records, then the messages queued on linked
/// endpoints, each `(link, bytes)`, oldest first on each, then the model
/// sessions (version 15).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Handles {
    pub handles: Vec<Handle>,
    pub messages: Vec<(u32, Vec<u8>)>,
    pub sessions: Vec<Session>,
}

impl Handles {
    /// The bytes `messages` messages of `bytes` bytes in all take at most
    /// once here, as [`decode_room`] counts them.
    pub fn messages_room(messages: usize, bytes: usize) -> u64 {
        (2 * bytes + messages * MESSAGE_ROOM) as u64
    }

    /// Whether there is nothing: no handle, no message, no session.
    pub fn is_empty(&self) -> bool {
        self.handles.is_empty() && self.messages.is_empty() && self.sessions.is_empty()
    }

    /// Keeps the sessions whose label `bound` accepts, the labels the host
    /// bound to accelerator handles it holds (spec `snapshots`, loaded
    /// snapshots carry no accelerator authority); the others read as
    /// closed, and their KV pages are dropped with them.
    pub fn keep_bound_sessions(&mut self, bound: impl Fn(&[u8]) -> bool) {
        self.sessions.retain(|s| bound(s.label.as_bytes()));
    }
}

/// Bytes of the empty section, its length included.
pub(crate) const EMPTY: usize = 8 + 8;

/// The length of what [`encode`] appends for `h`.
pub(crate) fn encoded_len(h: &Handles) -> usize {
    8 + 8
        + h.handles
            .iter()
            .map(|x| RECORD + x.label.as_bytes().len() + x.kind.tail())
            .sum::<usize>()
        + h.messages.iter().map(|m| 8 + m.1.len()).sum::<usize>()
        + if h.sessions.is_empty() {
            0
        } else {
            4 + h
                .sessions
                .iter()
                .map(|x| SESSION + x.label.as_bytes().len() + 4 * x.tokens.len() + 8 * x.kv.len())
                .sum::<usize>()
        }
        + match queued(h) {
            0 => 0,
            _ => {
                4 + h
                    .sessions
                    .iter()
                    .flat_map(Session::queues)
                    .flatten()
                    .map(|m| QUEUED + m.len())
                    .sum::<usize>()
            }
        }
}

/// Appends the section for `h` (its length first) to `out`.
pub(crate) fn encode(h: &Handles, out: &mut Vec<u8>) {
    let len = encoded_len(h);
    out.reserve(len);
    out.extend_from_slice(&((len - 8) as u64).to_le_bytes());
    out.extend_from_slice(&(h.handles.len() as u32).to_le_bytes());
    for x in &h.handles {
        let label = x.label.as_bytes();
        out.push(match x.kind {
            Kind::Cell => 0,
            Kind::Endpoint => 1,
            Kind::View => 2,
            Kind::Volume { .. } => 3,
        });
        out.extend_from_slice(&x.rights.bits().to_le_bytes());
        // At most LABEL_MAX bytes.
        out.push(label.len() as u8);
        out.extend_from_slice(&x.socket.unwrap_or(NONE).to_le_bytes());
        out.extend_from_slice(&x.link.unwrap_or(NONE).to_le_bytes());
        let (boot, key) = x.park.unwrap_or((0, 0));
        out.extend_from_slice(&boot.to_le_bytes());
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(label);
        if let Kind::Volume { id, commit } = x.kind {
            out.extend_from_slice(&id);
            out.extend_from_slice(&commit.to_le_bytes());
        }
    }
    out.extend_from_slice(&(h.messages.len() as u32).to_le_bytes());
    for (link, bytes) in &h.messages {
        out.extend_from_slice(&link.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    if h.sessions.is_empty() {
        return; // as version 14 wrote it
    }
    out.extend_from_slice(&(h.sessions.len() as u32).to_le_bytes());
    for x in &h.sessions {
        let label = x.label.as_bytes();
        // At most LABEL_MAX bytes.
        out.push(label.len() as u8);
        out.extend_from_slice(&x.socket.to_le_bytes());
        out.extend_from_slice(&x.model);
        out.extend_from_slice(&x.temperature.to_le_bytes());
        out.extend_from_slice(&x.seed.to_le_bytes());
        out.extend_from_slice(&(x.tokens.len() as u32).to_le_bytes());
        out.extend_from_slice(&(x.kv.len() as u32).to_le_bytes());
        out.extend_from_slice(label);
        for t in &x.tokens {
            out.extend_from_slice(&t.to_le_bytes());
        }
        for v in &x.kv {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    let n = queued(h);
    if n == 0 {
        return; // as version 16 wrote it
    }
    out.extend_from_slice(&(n as u32).to_le_bytes());
    for (i, x) in h.sessions.iter().enumerate() {
        for (way, queue) in x.queues().into_iter().enumerate() {
            for m in queue {
                out.extend_from_slice(&(i as u32).to_le_bytes());
                out.push(way as u8);
                out.extend_from_slice(&(m.len() as u32).to_le_bytes());
                out.extend_from_slice(m);
            }
        }
    }
}

/// The messages waiting on the sessions of `h`.
fn queued(h: &Handles) -> usize {
    h.sessions
        .iter()
        .map(|x| x.turns.len() + x.answers.len())
        .sum()
}

/// Reads `bytes` in order; every read is checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

/// What decoding takes besides twice the section's bytes, each on the high
/// side ([`decode_room`]): a handle with its label; a message, the queue it
/// is counted in included; a session with its label; and a message waiting
/// on one, its place in the queue included.
const HANDLE_ROOM: usize = 192;
const MESSAGE_ROOM: usize = 96;
const SESSION_ROOM: usize = 320;
const QUEUED_ROOM: usize = 128;

/// How many handles section `b`, one that was checked, has.
pub(crate) fn most_handles(b: &[u8]) -> usize {
    Reader(b).u32().unwrap_or(0) as usize
}

/// How many messages section `b` has at most: each has a header.
pub(crate) fn most_messages(b: &[u8]) -> usize {
    b.len() / 8
}

/// The bytes [`decode`] takes at most in memory for `b`. One walk that
/// allocates nothing; of a damaged section, what decoding takes before it
/// finds the damage.
pub(crate) fn decode_room(b: &[u8]) -> u64 {
    let mut room = 2 * b.len();
    let mut walk = || -> Option<()> {
        let mut r = Reader(b);
        let handles = r.u32()? as usize;
        if handles > (HANDLES_MAX + CHANNELS_MAX) as usize {
            return None;
        }
        room += handles * HANDLE_ROOM;
        for _ in 0..handles {
            let record = r.take(RECORD)?;
            let volume = if record[0] == 3 { VOLUME } else { 0 };
            r.take(record[3] as usize + volume)?;
        }
        let n = r.u32()? as usize;
        if n > r.0.len() / 8 || n > handles * QUEUE_MESSAGES_MAX as usize {
            return None;
        }
        room += n * MESSAGE_ROOM;
        for _ in 0..n {
            r.u32()?; // link
            let len = r.u32()? as usize;
            r.take(len)?;
        }
        let n = r.u32()? as usize;
        if n > DESCRIPTORS_MAX as usize {
            return None;
        }
        room += n * SESSION_ROOM;
        for _ in 0..n {
            let label = r.u8()? as usize;
            r.take(SESSION - 9)?;
            let (tokens, pages) = (r.u32()? as usize, r.u32()? as usize);
            r.take(label + 4 * tokens + 8 * pages)?;
        }
        let n = r.u32()? as usize;
        room += n.min(r.0.len() / QUEUED) * QUEUED_ROOM;
        None
    };
    walk();
    room as u64
}

/// Decodes a section's contents (without its length) for a snapshot whose
/// socket records are `sockets`, whose files hold `mounts` live mount
/// points and whose page records are at the addresses `page` accepts;
/// `None` if anything in it is malformed (the bytes are
/// untrusted): a kind, right or label out of range, a cell handle without
/// a label or with a socket, link or no key, an endpoint whose socket
/// record is missing, of another type or named twice, or with a key, a
/// view whose mount point is missing or named twice, or with a link or no
/// key, or of a volume without a label; more records than a cell holds; a message on an endpoint no
/// record names, past a message's or a queue's bounds; a session count of
/// 0 (no session is written as none) or past a cell's descriptors, a
/// session whose label is empty or too long, whose socket record is
/// missing, of another type or named twice (by a handle too), or whose KV
/// pages are not increasing page records; a waiting message on a session
/// that does not exist or of another way, out of the order they are
/// written in, past a message's bound, or
/// past a queue's bounds on its session and way, or a count of 0 (none
/// is written as none); bytes left over.
pub(crate) fn decode(
    b: &[u8],
    sockets: &[Record],
    mounts: usize,
    page: impl Fn(u64) -> bool,
) -> Option<Handles> {
    let mut r = Reader(b);
    let count = r.u32()? as usize;
    if count > (HANDLES_MAX + CHANNELS_MAX) as usize {
        return None;
    }
    let mut handles = Vec::with_capacity(count);
    let mut named = alloc::vec![false; sockets.len()];
    let mut mounted: Vec<u32> = Vec::new();
    for _ in 0..count {
        let mut kind = match r.u8()? {
            0 => Kind::Cell,
            1 => Kind::Endpoint,
            2 => Kind::View,
            3 => Kind::Volume {
                id: Id::default(),
                commit: 0,
            },
            _ => return None,
        };
        let rights = Rights::from_bits(r.u16()?);
        let label_len = r.u8()? as usize;
        let (socket, link) = (r.u32()?, r.u32()?);
        let (boot, key) = (r.u64()?, r.u64()?);
        let label = Label::new(r.take(label_len)?).ok()?;
        if let Kind::Volume { id, commit } = &mut kind {
            *id = r.take(id.len())?.try_into().ok()?;
            *commit = r.u64()?;
        }
        if label_len > LABEL_MAX || !kind.rights().contains(rights) {
            return None;
        }
        let parked = (boot, key) != (0, 0);
        let ok = match kind {
            Kind::Cell => label_len > 0 && socket == NONE && link == NONE && parked,
            Kind::Endpoint => {
                let record = sockets.get(socket as usize)?;
                let first = !core::mem::replace(named.get_mut(socket as usize)?, true);
                first && (record.family, record.ty) == (Family::Unix, Type::SeqPacket) && !parked
            }
            Kind::View | Kind::Volume { .. } => {
                let first = (socket as usize) < mounts && !mounted.contains(&socket);
                mounted.push(socket);
                let named = kind == Kind::View || label_len > 0;
                first && link == NONE && parked && named
            }
        };
        if !ok {
            return None;
        }
        handles.push(Handle {
            kind,
            rights,
            label,
            socket: (socket != NONE).then_some(socket),
            link: (link != NONE).then_some(link),
            park: parked.then_some((boot, key)),
        });
    }
    let n = r.u32()? as usize;
    // Each message takes at least its eight bytes of header, and waits on
    // an endpoint, on which few do.
    if n > r.0.len() / 8 || n > handles.len() * QUEUE_MESSAGES_MAX as usize {
        return None;
    }
    let mut messages: Vec<(u32, Vec<u8>)> = Vec::with_capacity(n);
    // Per link: messages and bytes so far.
    let mut queues: Vec<(u32, u32, u32)> = Vec::new();
    for _ in 0..n {
        let (link, len) = (r.u32()?, r.u32()?);
        if len > MESSAGE_MAX || !handles.iter().any(|h| h.link == Some(link)) {
            return None;
        }
        let bytes = r.take(len as usize)?;
        let q = match queues.iter().position(|q| q.0 == link) {
            Some(i) => &mut queues[i],
            None => {
                queues.push((link, 0, 0));
                queues.last_mut()?
            }
        };
        q.1 += 1;
        q.2 += len;
        if q.1 > QUEUE_MESSAGES_MAX || q.2 > QUEUE_BYTES_MAX {
            return None;
        }
        messages.push((link, bytes.to_vec()));
    }
    let mut sessions = Vec::new();
    if !r.0.is_empty() {
        let n = r.u32()? as usize;
        if n == 0 || n > DESCRIPTORS_MAX as usize {
            return None;
        }
        sessions.reserve_exact(n.min(r.0.len() / SESSION));
        for _ in 0..n {
            let label_len = r.u8()? as usize;
            let socket = r.u32()?;
            let model: [u8; 32] = r.take(32)?.try_into().ok()?;
            let temperature = r.u32()?;
            let seed = r.u64()?;
            let (tokens, pages) = (r.u32()? as usize, r.u32()? as usize);
            let label = Label::new(r.take(label_len)?).ok()?;
            // Checked against what is left before anything is allocated.
            if label_len == 0
                || label_len > LABEL_MAX
                || tokens.checked_mul(4)?.checked_add(pages.checked_mul(8)?)? > r.0.len()
            {
                return None;
            }
            let record = sockets.get(socket as usize)?;
            let first = !core::mem::replace(named.get_mut(socket as usize)?, true);
            if !first || (record.family, record.ty) != (Family::Unix, Type::SeqPacket) {
                return None;
            }
            // Exactly: they are within the bytes left.
            let tokens: Vec<_> = (0..tokens).map(|_| r.u32().unwrap_or(0)).collect();
            let kv: Vec<_> = (0..pages).map(|_| r.u64().unwrap_or(0)).collect();
            if !kv.windows(2).all(|w| w[0] < w[1]) || !kv.iter().all(|&v| page(v)) {
                return None;
            }
            sessions.push(Session {
                label,
                socket,
                model,
                temperature,
                seed,
                tokens,
                kv,
                turns: Vec::new(),
                answers: Vec::new(),
            });
        }
    }
    if !r.0.is_empty() {
        let n = r.u32()? as usize;
        // Each message takes at least its header.
        if n == 0 || n > r.0.len() / QUEUED {
            return None;
        }
        // In the order they are written: one encoding each.
        let mut last = (0, 0);
        for _ in 0..n {
            let (i, way, len) = (r.u32()? as usize, r.u8()?, r.u32()?);
            if (i, way) < last {
                return None;
            }
            last = (i, way);
            let s = sessions.get_mut(i)?;
            let queue = match way {
                0 => &mut s.turns,
                1 => &mut s.answers,
                _ => return None,
            };
            let bytes: usize = queue.iter().map(Vec::len).sum();
            if len > MESSAGE_MAX
                || queue.len() >= QUEUE_MESSAGES_MAX as usize
                || bytes + len as usize > QUEUE_BYTES_MAX as usize
            {
                return None;
            }
            queue.push(r.take(len as usize)?.to_vec());
        }
    }
    if !r.0.is_empty() {
        return None;
    }
    Some(Handles {
        handles,
        messages,
        sessions,
    })
}
