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

use crate::{CHECKSUM, Crc32c, FormatError, Release, Snapshot, crc32c_on, u64_at};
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
    let sum = bytes
        .len()
        .checked_sub(CHECKSUM)
        .map(|end| crc(&bytes[..end]));
    let mut reader = Reader::open(bytes, sum.unwrap_or(0), machine)?;
    let sums = Sums {
        whole: crc,
        on: crc32c_on,
    };
    while reader.part(bytes, usize::MAX, sums, |_, _| {}, &mut |_, _| false)? {}
    reader.finish()
}

/// The CRC-32C of bytes, and of bytes after others ([`crc32c_on`]).
#[derive(Debug, Clone, Copy)]
pub struct Sums {
    pub whole: Crc32c,
    pub on: fn(u32, &[u8]) -> u32,
}

/// A bundle being decoded in parts (design D6 of
/// `speed-up-snapshot-transfers`): nobody but its holder sees its members
/// until [`finish`](Self::finish).
#[derive(Debug)]
pub struct Reader {
    machine: Machine,
    count: usize,
    /// Where the next member starts, or goes on.
    at: usize,
    /// The member being copied out: its parent, its end, its bytes so far
    /// and their checksum but for its own.
    copying: Option<(Option<u32>, usize, Vec<u8>, u32)>,
    /// The next page of the last member to move, while some are left.
    moving: Option<usize>,
    members: Vec<(Option<u32>, Snapshot)>,
}

impl Reader {
    /// Checks the header of `bytes`, a bundle whose checksum is `sum` (of
    /// all but its last four bytes).
    pub fn open(bytes: &[u8], sum: u32, machine: Machine) -> Result<Self, BundleError> {
        let bad = |e| Err(BundleError::Bundle(e));
        if bytes.len() < HEADER + CHECKSUM {
            return bad(FormatError::Truncated);
        }
        if &bytes[..8] != MAGIC {
            return bad(FormatError::BadMagic);
        }
        let version = u32_at(bytes, 8);
        if version != VERSION {
            return bad(FormatError::Version(version));
        }
        let found = u16::from_le_bytes([bytes[12], bytes[13]]);
        if found != machine as u16 {
            return bad(FormatError::Machine {
                expected: machine as u16,
                found,
            });
        }
        let end = bytes.len() - CHECKSUM;
        if sum != u32_at(bytes, end) {
            return bad(FormatError::Checksum);
        }
        let count = u32_at(bytes, 16) as usize;
        if bytes[14..16] != [0, 0] || count == 0 || count > CELLS_MAX as usize {
            return bad(FormatError::Truncated);
        }
        if count > (end - HEADER) / MEMBER {
            return bad(FormatError::Truncated);
        }
        Ok(Self {
            machine,
            count,
            at: HEADER,
            copying: None,
            moving: None,
            members: Vec::with_capacity(count),
        })
    }

    /// Decodes up to `most` bytes more of `bytes`, the same as at
    /// [`open`](Self::open); returns whether there is more to do. `settle`
    /// is given each member once it is validated, with the next of its
    /// pages to move, until it returns `false`
    /// ([`Snapshot::into_frames`]). Its frames go back through `release`.
    pub fn part(
        &mut self,
        bytes: &[u8],
        most: usize,
        sums: Sums,
        release: Release,
        settle: &mut impl FnMut(&mut Snapshot, &mut usize) -> bool,
    ) -> Result<bool, BundleError> {
        let end = bytes.len() - CHECKSUM;
        if let (Some(next), Some((_, member))) = (&mut self.moving, self.members.last_mut()) {
            if !settle(member, next) {
                self.moving = None;
            }
            return Ok(true);
        }
        let index = self.members.len();
        if index == self.count {
            return match self.at == end {
                true => Ok(false),
                false => Err(BundleError::Bundle(FormatError::Truncated)),
            };
        }
        let (_, until, member, sum) = match &mut self.copying {
            Some(c) => c,
            None => {
                let (parent, len) = self.member(bytes, index).map_err(BundleError::Bundle)?;
                self.at += MEMBER;
                let member = Vec::with_capacity(len);
                self.copying.insert((parent, self.at + len, member, 0))
            }
        };
        let to = self.at.saturating_add(most).min(*until);
        let part = &bytes[self.at..to];
        // Its last bytes are its checksum.
        let summed = part.len().min(until.saturating_sub(CHECKSUM + self.at));
        *sum = (sums.on)(*sum, &part[..summed]);
        member.extend_from_slice(part);
        self.at = to;
        if to == *until
            && let Some((parent, _, member, sum)) = self.copying.take()
        {
            let base = |_: &_| None::<&Snapshot>;
            let read =
                Snapshot::from_summed(member, Some(sum), self.machine, sums.whole, base, release);
            let snapshot = read.map_err(|e| BundleError::Member(index, e))?;
            self.members.push((parent, snapshot));
            self.moving = Some(0);
        }
        Ok(true)
    }

    /// The parent and the length of member `index`, which starts here.
    fn member(&self, bytes: &[u8], index: usize) -> Result<(Option<u32>, usize), FormatError> {
        let left = (bytes.len() - CHECKSUM - self.at)
            .checked_sub(MEMBER)
            .ok_or(FormatError::Truncated)?;
        let len = u64_at(bytes, self.at + 4);
        if len > left as u64 {
            return Err(FormatError::Truncated);
        }
        let parent = match (index, u32_at(bytes, self.at)) {
            (0, ROOT) => None,
            (i, p) if i > 0 && (p as usize) < i => Some(p),
            _ => return Err(FormatError::BadTree),
        };
        Ok((parent, len as usize))
    }

    /// The members, once no part is left and if their links hold.
    pub fn finish(self) -> Result<Vec<(Option<u32>, Snapshot)>, BundleError> {
        check_links(&self.members).map_err(BundleError::Bundle)?;
        Ok(self.members)
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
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
