//! Bundles: the snapshots of a subtree of cells in one file (design D13 of
//! `add-cell-hierarchy`, subtree snapshots), so that a multi-cell agent
//! travels whole with the channels between its members.
//!
//! ```text
//! header   "RHZBNDL1", version u32, machine u16, 2 zero bytes,
//!          members u32                                     (20 bytes)
//! members  per member, parents before their children: parent u32 (the
//!          index of the member it is placed under; u32::MAX for member 0,
//!          the subtree's root, and only for it), length u64, then the
//!          member's exported snapshot (its own checksum included)
//! checksum CRC-32C of everything before it (4 bytes)
//! ```
//!
//! A channel both of whose ends members hold is named by the same link in
//! their handles sections (`channel << 1 | side`, channels numbered from 0
//! in the bundle), and the messages queued on each end are in the section
//! of exactly one member that holds it. Every value is little endian.

use crate::{CHECKSUM, Crc32c, FormatError, Snapshot, u64_at};
use alloc::vec::Vec;
use rhizo_cap::limits::CELLS_MAX;
use rhizo_cell::elf::Machine;

/// The first bytes of every bundle (a snapshot's are its own).
pub const MAGIC: &[u8; 8] = b"RHZBNDL1";
/// Bundle format version written and read by this code.
pub const VERSION: u32 = 1;
const HEADER: usize = 20;
/// Bytes before a member's snapshot: its parent and length.
const MEMBER: usize = 12;
/// No parent: the subtree's root.
const ROOT: u32 = u32::MAX;

/// Why bytes are not a bundle this kernel can load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleError {
    /// The bundle itself: its header, checksum, member table or links.
    Bundle(FormatError),
    /// Member `index`'s snapshot.
    Member(usize, FormatError),
}

/// Encodes the exported snapshots `members` of a subtree, each with the
/// index of the member it is placed under (`None` for the first, the
/// root, and only for it; parents before children), for `machine`; `crc`
/// computes the checksum.
pub fn encode(machine: Machine, members: &[(Option<u32>, Vec<u8>)], crc: Crc32c) -> Vec<u8> {
    let len = HEADER + members.iter().map(|m| MEMBER + m.1.len()).sum::<usize>() + CHECKSUM;
    let mut b = Vec::with_capacity(len);
    b.extend_from_slice(MAGIC);
    b.extend_from_slice(&VERSION.to_le_bytes());
    b.extend_from_slice(&(machine as u16).to_le_bytes());
    b.extend_from_slice(&[0, 0]);
    b.extend_from_slice(&(members.len() as u32).to_le_bytes());
    for (parent, bytes) in members {
        b.extend_from_slice(&parent.unwrap_or(ROOT).to_le_bytes());
        b.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        b.extend_from_slice(bytes);
    }
    let sum = crc(&b);
    b.extend_from_slice(&sum.to_le_bytes());
    b
}

/// The bytes decoding `bytes`, a bundle, takes at most besides them: a copy
/// of each member, and what decoding its files takes
/// ([`Snapshot::decode_room`]).
pub fn decode_room(bytes: &[u8]) -> u64 {
    let mut room = bytes.len() as u64;
    let mut rest = bytes.get(HEADER..).unwrap_or_default();
    while let Some((head, members)) = rest.split_at_checked(MEMBER) {
        let len = u64_at(head, 4).min(members.len() as u64) as usize;
        let (member, after) = members.split_at(len);
        room += Snapshot::decode_room(member);
        rest = after;
    }
    room
}

/// Decodes and validates a bundle for `machine`: its header and checksum,
/// then each member as [`Snapshot::from_bytes`] does, then the tree and
/// the links between members (a link whose other end no member holds, or
/// the messages of one end in two members, are refused). Returns the members in order, each with the index of its
/// parent.
pub fn decode(
    bytes: &[u8],
    machine: Machine,
    crc: Crc32c,
) -> Result<Vec<(Option<u32>, Snapshot)>, BundleError> {
    let bad = BundleError::Bundle;
    if bytes.len() < HEADER + CHECKSUM {
        return Err(bad(FormatError::Truncated));
    }
    if &bytes[..8] != MAGIC {
        return Err(bad(FormatError::BadMagic));
    }
    let word =
        |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let version = word(8);
    if version != VERSION {
        return Err(bad(FormatError::Version(version)));
    }
    let found = u16::from_le_bytes([bytes[12], bytes[13]]);
    if found != machine as u16 {
        return Err(bad(FormatError::Machine {
            expected: machine as u16,
            found,
        }));
    }
    let end = bytes.len() - CHECKSUM;
    if crc(&bytes[..end]) != word(end) {
        return Err(bad(FormatError::Checksum));
    }
    let count = word(16) as usize;
    if bytes[14..16] != [0, 0] || count == 0 || count > CELLS_MAX as usize {
        return Err(bad(FormatError::Truncated));
    }
    if count > (end - HEADER) / MEMBER {
        return Err(bad(FormatError::Truncated));
    }
    let mut members = Vec::with_capacity(count);
    let mut at = HEADER;
    for index in 0..count {
        if end - at < MEMBER {
            return Err(bad(FormatError::Truncated));
        }
        let parent = word(at);
        let mut l = [0; 8];
        l.copy_from_slice(&bytes[at + 4..at + 12]);
        let len = u64::from_le_bytes(l);
        at += MEMBER;
        if len > (end - at) as u64 {
            return Err(bad(FormatError::Truncated));
        }
        let parent = match (index, parent) {
            (0, ROOT) => None,
            (i, p) if i > 0 && (p as usize) < i => Some(p),
            _ => return Err(bad(FormatError::BadTree)),
        };
        let member = bytes[at..at + len as usize].to_vec();
        at += len as usize;
        let snapshot = Snapshot::from_bytes(member, machine, crc)
            .map_err(|e| BundleError::Member(index, e))?;
        members.push((parent, snapshot));
    }
    if at != end {
        return Err(bad(FormatError::Truncated));
    }
    check_links(&members).map_err(bad)?;
    Ok(members)
}

/// The links of `members` hold: each one's other end is held by a member,
/// and the messages queued on an end are in one member only.
fn check_links(members: &[(Option<u32>, Snapshot)]) -> Result<(), FormatError> {
    let handles: Vec<_> = members.iter().map(|m| m.1.handles()).collect();
    let mut links: Vec<u32> = handles
        .iter()
        .flat_map(|h| h.handles.iter().filter_map(|x| x.link))
        .collect();
    links.sort_unstable();
    links.dedup();
    if links.iter().any(|l| links.binary_search(&(l ^ 1)).is_err()) {
        return Err(FormatError::BadHandles);
    }
    // Per end, the member holding its messages (each member's section
    // keeps them within a queue's bounds).
    let mut queues: Vec<(u32, usize)> = Vec::new();
    for (index, h) in handles.iter().enumerate() {
        for (link, _) in &h.messages {
            match queues.iter().find(|q| q.0 == *link) {
                Some(q) if q.1 != index => return Err(FormatError::BadHandles),
                Some(_) => {}
                None => queues.push((*link, index)),
            }
        }
    }
    Ok(())
}
