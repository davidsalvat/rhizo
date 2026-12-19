//! The handles section of format version 12 (design D13 of
//! `add-cell-hierarchy`): one record per handle the cell holds, and the
//! messages queued on the endpoints of the channels a snapshot (or a
//! bundle of a subtree) keeps whole. Version 13 adds views (D11).
//!
//! ```text
//! handles  count u32, then per handle: kind u8 (0 cell, 1 channel
//!          endpoint, 2 view), rights u16, label length u8, socket u32 (an
//!          endpoint: the index of the socket record its descriptor or
//!          entry holds; a view: the index of its live mount point among
//!          those of the files section, in the order of their inodes; a
//!          cell handle: u32::MAX), link u32 (an endpoint of a channel kept
//!          whole: channel << 1 | side, channels numbered from 0 in the
//!          snapshot or its bundle; u32::MAX: none), boot u64 and key u64
//!          (a cell handle or a view: where the kernel that took the
//!          snapshot finds it again; 0 and 0 otherwise), label bytes
//!                                                (28 bytes and the label)
//! messages count u32, then per message, oldest first on each endpoint:
//!          link u32 (the endpoint it waits on), length u32, bytes
//! ```
//!
//! The section carries no authority: a record names no kernel object.
//! The kernel that took the snapshot finds a cell handle or a view again
//! by its key (derived from a secret no snapshot holds) and an endpoint by
//! its socket record's park; anyone else drops every record unless the
//! host binds its label, and rebuilds only the channels whose two ends the
//! snapshot (or its bundle) holds.

use alloc::vec::Vec;
use rhizo_cap::limits::{
    CHANNELS_MAX, HANDLES_MAX, LABEL_MAX, MESSAGE_MAX, QUEUE_BYTES_MAX, QUEUE_MESSAGES_MAX,
};
use rhizo_cap::{Label, Object, Rights};
use rhizo_net::{Family, Record, Type};

/// No socket record, no link.
const NONE: u32 = u32::MAX;
/// Bytes of a record before its label.
const RECORD: usize = 28;

/// What a handle is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A cell (`/run/rhizo/cell/<label>`).
    Cell,
    /// A channel endpoint (a descriptor, or `/run/rhizo/chan/<label>`).
    Endpoint,
    /// A live view, mounted in the cell's files (version 13).
    View,
}

impl Kind {
    /// Every right a handle of this kind may hold.
    fn rights(self) -> Rights {
        match self {
            Kind::Cell => Object::Cell(0).rights(),
            Kind::Endpoint => Object::Endpoint(0).rights(),
            Kind::View => Object::View(0).rights(),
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

/// The handles section: the records, then the messages queued on linked
/// endpoints, each `(link, bytes)`, oldest first on each.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Handles {
    pub handles: Vec<Handle>,
    pub messages: Vec<(u32, Vec<u8>)>,
}

impl Handles {
    /// Whether there is nothing: no handle, no message.
    pub fn is_empty(&self) -> bool {
        self.handles.is_empty() && self.messages.is_empty()
    }
}

/// Bytes of the empty section, its length included.
pub(crate) const EMPTY: usize = 8 + 8;

/// Appends the section for `h` (its length first) to `out`.
pub(crate) fn encode(h: &Handles, out: &mut Vec<u8>) {
    let len = 8
        + h.handles
            .iter()
            .map(|x| RECORD + x.label.as_bytes().len())
            .sum::<usize>()
        + h.messages.iter().map(|m| 8 + m.1.len()).sum::<usize>();
    out.reserve(8 + len);
    out.extend_from_slice(&(len as u64).to_le_bytes());
    out.extend_from_slice(&(h.handles.len() as u32).to_le_bytes());
    for x in &h.handles {
        let label = x.label.as_bytes();
        out.push(match x.kind {
            Kind::Cell => 0,
            Kind::Endpoint => 1,
            Kind::View => 2,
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
    }
    out.extend_from_slice(&(h.messages.len() as u32).to_le_bytes());
    for (link, bytes) in &h.messages {
        out.extend_from_slice(&link.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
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

/// Decodes a section's contents (without its length) for a snapshot whose
/// socket records are `sockets` and whose files hold `mounts` live mount
/// points; `None` if anything in it is malformed (the bytes are
/// untrusted): a kind, right or label out of range, a cell handle without
/// a label or with a socket, link or no key, an endpoint whose socket
/// record is missing, of another type or named twice, or with a key, a
/// view whose mount point is missing or named twice, or with a link or no
/// key; more records than a cell holds; a message on an endpoint no
/// record names, past a message's or a queue's bounds; bytes left over.
pub(crate) fn decode(b: &[u8], sockets: &[Record], mounts: usize) -> Option<Handles> {
    let mut r = Reader(b);
    let count = r.u32()? as usize;
    if count > (HANDLES_MAX + CHANNELS_MAX) as usize {
        return None;
    }
    let mut handles = Vec::with_capacity(count);
    let mut named = alloc::vec![false; sockets.len()];
    let mut mounted: Vec<u32> = Vec::new();
    for _ in 0..count {
        let kind = match r.u8()? {
            0 => Kind::Cell,
            1 => Kind::Endpoint,
            2 => Kind::View,
            _ => return None,
        };
        let rights = Rights::from_bits(r.u16()?);
        let label_len = r.u8()? as usize;
        let (socket, link) = (r.u32()?, r.u32()?);
        let (boot, key) = (r.u64()?, r.u64()?);
        let label = Label::new(r.take(label_len)?).ok()?;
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
            Kind::View => {
                let first = (socket as usize) < mounts && !mounted.contains(&socket);
                mounted.push(socket);
                first && link == NONE && parked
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
    // Each message takes at least its eight bytes of header.
    if n > r.0.len() / 8 {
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
    if !r.0.is_empty() {
        return None;
    }
    Some(Handles { handles, messages })
}
