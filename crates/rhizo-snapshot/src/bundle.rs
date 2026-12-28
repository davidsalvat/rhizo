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

use crate::pieces::{Limits, Pieces, Reading, room};
use crate::{CHECKSUM, Crc32c, FormatError, Snapshot, handles, u64_at};
use alloc::vec::Vec;
use core::ops::Range;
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
    for_machine(bytes, machine).map_err(bad)?;
    let end = bytes.len() - CHECKSUM;
    if crc(&bytes[..end]) != u32_at(bytes, end) {
        return Err(bad(FormatError::Checksum));
    }
    let count = count(bytes, end).map_err(bad)?;
    let mut members = Vec::with_capacity(count);
    let mut at = HEADER;
    for index in 0..count {
        let head = bytes[at..end].first_chunk();
        let (parent, len) = member(head, index, end - at).map_err(bad)?;
        at += MEMBER;
        let member = bytes[at..at + len].to_vec();
        at += len;
        let snapshot = Snapshot::from_bytes(member, machine, crc)
            .map_err(|e| BundleError::Member(index, e))?;
        members.push((parent, snapshot));
    }
    if at != end {
        return Err(bad(FormatError::Truncated));
    }
    check_links(&members, |_| true).map_err(bad)?;
    Ok(members)
}

/// Refuses a bundle starting with `head` that is not one of this version
/// for `machine`.
fn for_machine(head: &[u8], machine: Machine) -> Result<(), FormatError> {
    if &head[..8] != MAGIC {
        return Err(FormatError::BadMagic);
    }
    let version = u32_at(head, 8);
    if version != VERSION {
        return Err(FormatError::Version(version));
    }
    crate::on_machine(head, machine)
}

/// How many members a bundle starting with `head` has, whose checksum is at
/// `end`: no more than a subtree has cells, nor than fit before `end`.
fn count(head: &[u8], end: usize) -> Result<usize, FormatError> {
    let count = u32_at(head, 16) as usize;
    let most = (CELLS_MAX as usize).min((end - HEADER) / MEMBER);
    match head[14..16] == [0, 0] && (1..=most).contains(&count) {
        true => Ok(count),
        false => Err(FormatError::Truncated),
    }
}

/// The parent and the length of member `index`, which starts with `head`,
/// `left` bytes before the checksum.
fn member(
    head: Option<&[u8; MEMBER]>,
    index: usize,
    left: usize,
) -> Result<(Option<u32>, usize), FormatError> {
    let head = head.filter(|_| left >= MEMBER);
    let head = head.ok_or(FormatError::Truncated)?;
    let len = u64_at(head, 4);
    if len > (left - MEMBER) as u64 {
        return Err(FormatError::Truncated);
    }
    let parent = match (index, u32_at(head, 0)) {
        (0, ROOT) => None,
        (i, p) if i > 0 && (p as usize) < i => Some(p),
        _ => return Err(FormatError::BadTree),
    };
    Ok((parent, len as usize))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// A bundle being read out of [`Pieces`], as [`Reading`] reads a file:
/// [`part`](Self::part) until it returns `false`, then
/// [`finish`](Self::finish), or [`let_go`](Self::let_go) at any time.
#[derive(Debug)]
pub struct Reader {
    count: usize,
    /// Where the next member starts.
    at: usize,
    /// The member being read, and its parent.
    member: Option<(Option<u32>, Member)>,
    /// Those read: at most [`CELLS_MAX`], whatever the bundle claims.
    members: Vec<(Option<u32>, Snapshot)>,
    /// All were read, and their links hold.
    whole: bool,
}

/// How far a member is.
#[derive(Debug)]
enum Member {
    /// The checksum of what comes before `at` in `file`.
    Summed {
        file: Range<usize>,
        at: usize,
        sum: u32,
    },
    Read(Reading),
}

impl Reader {
    /// Starts to read the bundle in `pieces`, whose checksum of all but its
    /// last four bytes is `sum`: until those are seen to say the same, no
    /// other byte is looked at.
    pub fn open(pieces: &Pieces, sum: u32, limits: &Limits) -> Result<Self, BundleError> {
        let bad = BundleError::Bundle;
        let head: [u8; HEADER] = pieces.array(0).ok_or(bad(FormatError::Truncated))?;
        if pieces.len() < HEADER + CHECKSUM {
            return Err(bad(FormatError::Truncated));
        }
        if !pieces.end_in(sum) {
            return Err(bad(FormatError::Checksum));
        }
        for_machine(&head, limits.machine).map_err(bad)?;
        let count = count(&head, pieces.len() - CHECKSUM).map_err(bad)?;
        // A place for each takes far more than a member of no bytes does.
        let mut members = Vec::new();
        room(&mut members, count, limits.may).map_err(bad)?;
        Ok(Self {
            count,
            at: HEADER,
            member: None,
            members,
            whole: false,
        })
    }

    /// Reads on in `pieces`, the same as at [`open`](Self::open),
    /// `limits.most` bytes; returns whether there is more to do. `pages`
    /// moves the pages of a member once the rest of it was checked, as
    /// [`Reading::pages`] does.
    pub fn part(
        &mut self,
        pieces: &mut Pieces,
        limits: &Limits,
        pages: impl FnOnce(&mut Reading, &mut Pieces) -> Result<bool, FormatError>,
    ) -> Result<bool, BundleError> {
        let end = pieces.len() - CHECKSUM;
        let index = self.members.len();
        let bad = |e| BundleError::Member(index, e);
        match &mut self.member {
            None if index == self.count => {
                if self.at != end {
                    return Err(BundleError::Bundle(FormatError::Truncated));
                }
                check_links(&self.members, limits.may).map_err(BundleError::Bundle)?;
                self.whole = true;
                return Ok(false);
            }
            None => {
                let head = pieces.array(self.at);
                let (parent, len) =
                    member(head.as_ref(), index, end - self.at).map_err(BundleError::Bundle)?;
                let at = self.at + MEMBER;
                let file = at..at + len;
                self.at = file.end;
                self.member = Some((parent, Member::Summed { file, at, sum: 0 }));
            }
            Some((_, Member::Summed { file, at, sum })) => {
                let last = file.end.saturating_sub(CHECKSUM).max(file.start);
                let to = last.min(at.saturating_add(limits.most));
                if !pieces.each(*at..to, |part| *sum = (limits.on)(*sum, part)) {
                    return Err(bad(FormatError::Truncated));
                }
                *at = to;
                if to == last {
                    let read = Reading::open(pieces, file.clone(), *sum, limits).map_err(bad)?;
                    let parent = self.member.take().and_then(|m| m.0);
                    self.member = Some((parent, Member::Read(read)));
                }
            }
            Some((_, Member::Read(reading))) => {
                let none = |_: &_| None::<&Snapshot>;
                // One or the other in a part.
                if !reading.is_checked() {
                    reading.together(pieces, limits, none).map_err(bad)?;
                } else if !pages(reading, pieces).map_err(bad)?
                    && let Some((parent, Member::Read(reading))) = self.member.take()
                {
                    let whole = reading.finish().ok_or(bad(FormatError::Truncated))?;
                    self.members.push((parent, whole));
                }
            }
        }
        Ok(true)
    }

    /// The members in order, each with the index of its parent, once no part
    /// is left; `None` before.
    pub fn finish(self) -> Option<Vec<(Option<u32>, Snapshot)>> {
        self.whole.then_some(self.members)
    }

    /// Ends it: gives back the frames of the last `most` pages; returns
    /// whether there may be more.
    pub fn let_go(&mut self, most: usize) -> bool {
        self.whole = false;
        if let Some((_, Member::Read(reading))) = &mut self.member
            && reading.let_go(most)
        {
            return true;
        }
        let last = self.members.pop();
        self.member = last.map(|(up, snapshot)| (up, Member::Read(snapshot.into())));
        self.member.is_some()
    }
}

/// Members that were read, to be [let go](Reader::let_go) of.
impl From<Vec<(Option<u32>, Snapshot)>> for Reader {
    fn from(members: Vec<(Option<u32>, Snapshot)>) -> Self {
        Self {
            count: members.len(),
            at: 0,
            member: None,
            members,
            whole: true,
        }
    }
}

/// The links of `members` hold: each one's other end is held by a member,
/// and the messages queued on an end are in one member only. `may` is asked
/// for what looking takes, the handles of one member at a time.
fn check_links(
    members: &[(Option<u32>, Snapshot)],
    may: fn(u64) -> bool,
) -> Result<(), FormatError> {
    let sections = || members.iter().map(|m| m.1.handles_bytes());
    // Each end, and per message its end and the member that holds it.
    let (mut ends, mut queued) = (Vec::new(), Vec::new());
    room(&mut ends, sections().map(handles::most_handles).sum(), may)?;
    room(
        &mut queued,
        sections().map(handles::most_messages).sum(),
        may,
    )?;
    for (index, section) in sections().enumerate() {
        if !may(handles::decode_room(section)) {
            return Err(FormatError::NoMemory);
        }
        let held = members[index].1.handles();
        ends.extend(held.handles.iter().filter_map(|h| h.link));
        queued.extend(held.messages.iter().map(|m| (m.0, index as u32)));
    }
    ends.sort_unstable();
    ends.dedup();
    queued.sort_unstable();
    queued.dedup();
    let lone = ends.iter().any(|l| ends.binary_search(&(l ^ 1)).is_err());
    match lone || queued.windows(2).any(|q| q[0].0 == q[1].0) {
        true => Err(FormatError::BadHandles),
        false => Ok(()),
    }
}
