//! Lists in parts (change `list-in-parts`): how the kernel fills one part
//! of a listing, and how it finds the host's numbers of the cells its rows
//! name.

use super::{Body, CellInfo, Error, GrantInfo, UsageInfo, Writer, cell::Approval};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Most bytes of rows in one part.
pub const PART_BYTES: usize = 64 << 10;
/// Most entries the kernel examines for one part.
pub const PART_ENTRIES: usize = 2048;
/// Most room a part asks for at once (see [`Part::fits`]): what one full of
/// plain rows takes.
const ROOM: usize = 10 * PART_BYTES;
/// Room beside what the rows take: a page for each size of block the heap
/// carves pages into.
const SLACK: usize = 64 << 10;

/// The bytes of the largest row a cell can take in a list, its image's
/// name, label and those of its policy at most `label` bytes each, with
/// `rules` egress rules and `entries` in the policy.
pub const fn cell_row_max(label: usize, rules: usize, entries: usize) -> usize {
    let name = 4 + label;
    let tree = 1 + 4 + 4 + name + LIMITS + 1 + 4 + rules * RULE;
    let policy = 2 + POLICY + entries * (2 * name + ALLOW);
    4 + name + 1 + 8 + tree + policy
}
const LIMITS: usize = 24;
const RULE: usize = 10;
/// A policy's fixed bytes, and an entry's.
const POLICY: usize = 4 + 8 + 8 + 4 + 1 + 4;
const ALLOW: usize = 8 + 8 + 4 + 1;

/// A row of a listing.
pub trait Row: Sized {
    /// Writes it as a part carries it, or in more bytes.
    fn write(&self, w: &mut Writer);
    /// The body that lists `rows`.
    fn body(rows: Vec<Self>) -> Body;
}

impl Row for CellInfo {
    fn write(&self, w: &mut Writer) {
        CellInfo::write(self, w, true);
    }
    fn body(rows: Vec<Self>) -> Body {
        Body::List(rows)
    }
}

impl Row for GrantInfo {
    fn write(&self, w: &mut Writer) {
        GrantInfo::write(self, w);
    }
    fn body(rows: Vec<Self>) -> Body {
        Body::Grants(rows)
    }
}

impl Row for (u32, Approval) {
    fn write(&self, w: &mut Writer) {
        self.1.write(w.u32(self.0));
    }
    fn body(rows: Vec<Self>) -> Body {
        Body::Approvals(rows)
    }
}

impl Row for UsageInfo {
    fn write(&self, w: &mut Writer) {
        UsageInfo::write(self, w);
    }
    fn body(rows: Vec<Self>) -> Body {
        Body::Usage(rows)
    }
}

/// Room for a reply that is one run of bytes or of names: the most there is
/// memory for, at most `most` and at least `least`, halving. Ten bytes are
/// looked for for each: a name takes eight with its row and its frame, given
/// that each counts for [`NAME_COST`] more than its length.
pub fn room(most: usize, least: usize) -> Option<usize> {
    let mut wanted = most.max(least);
    loop {
        let mut room: Vec<u8> = Vec::new();
        if room.try_reserve_exact(SLACK + 10 * wanted).is_ok() {
            return Some(wanted);
        }
        if wanted == least {
            return None;
        }
        wanted = (wanted / 2).max(least);
    }
}
/// What a name counts for in [`room`] beside its bytes.
pub const NAME_COST: usize = 64;

/// A listing being made: one part of it, or all of it.
#[derive(Debug)]
pub struct Part<T> {
    pub rows: Vec<T>,
    /// Bytes and entries it may still take; `None`: it is the whole list.
    left: Option<(usize, usize)>,
    /// The first number not examined.
    next: u32,
    full: bool,
    size: Writer,
    /// Of the room last found, what no row took yet.
    spare: usize,
    /// What the rows held take later: their names and the frame.
    owed: usize,
}

impl<T: Row> Part<T> {
    /// The rows numbered from `from` on that fit one part, or all of them.
    pub fn new(from: Option<u32>) -> Self {
        Part {
            rows: Vec::new(),
            left: from.map(|_| (PART_BYTES, PART_ENTRIES)),
            next: from.unwrap_or(0),
            full: false,
            size: Writer::default(),
            spare: 0,
            owed: 0,
        }
    }

    /// Examines the entry numbered `id`, above those before: `heap` is what
    /// its `row` holds on the heap, `None` when the listing does not show
    /// it. Returns `false`, the entry left for the next part, once this one
    /// is full or memory holds no more; refused when it holds not one row.
    pub fn offer(
        &mut self,
        id: u32,
        heap: Option<usize>,
        row: impl FnOnce() -> T,
    ) -> Result<bool, Error> {
        self.full |= matches!(self.left, Some((_, 0)));
        if !self.full
            && self.left.is_some()
            && let Some(heap) = heap
            && !self.fits(heap)
        {
            if self.rows.is_empty() {
                return Err(Error::NoMemory);
            }
            self.full = true;
        }
        if self.full {
            return Ok(false);
        }
        let row = heap.map(|_| row());
        if let Some((bytes, entries)) = &mut self.left {
            *entries -= 1;
            if let Some(row) = &row {
                self.size.0.clear();
                row.write(&mut self.size);
                let size = self.size.0.len();
                // The first always goes: a part gets further than the last.
                if size > *bytes && !self.rows.is_empty() {
                    self.full = true;
                    return Ok(false);
                }
                *bytes = bytes.saturating_sub(size);
            }
        }
        self.rows.extend(row);
        self.next = id.saturating_add(1);
        Ok(true)
    }

    /// Leaves what is left for the next part, as its time is over.
    pub fn stop(&mut self) {
        self.full = true;
    }

    /// Whether memory holds one more row, with `heap` bytes of its own, and
    /// what the part takes until it is sent. Rows are made of many small
    /// allocations that cannot fail, so their room is found first: a block
    /// of that size, allocated and given back, and looked for again once
    /// the rows took it. When there is little, a smaller part goes.
    fn fits(&mut self, heap: usize) -> bool {
        if self.rows.len() == self.rows.capacity() {
            if self.rows.try_reserve(1).is_err() && self.rows.try_reserve_exact(1).is_err() {
                return false;
            }
            self.spare = 0;
        }
        // Blocks are up to twice what is asked for. The names take 8 bytes
        // each; the frame is written in a vector that doubles as it grows,
        // then copied once: five times its bytes, at most 100 of them a
        // row's beside what it holds.
        let (own, later) = (2 * heap, 5 * (heap + 100) + 3 * 8);
        if self.spare < own + later {
            let mut more = ROOM.max(own + later);
            loop {
                let mut room: Vec<u8> = Vec::new();
                if room.try_reserve_exact(SLACK + self.owed + more).is_ok() {
                    break;
                }
                if more == own + later {
                    return false;
                }
                more = (more / 2).max(own + later);
            }
            self.spare = more;
        }
        self.spare -= own + later;
        self.owed += later;
        true
    }

    /// The reply: the whole list, or the part with how far it goes. `end`
    /// is above every number there is, `left_out` how many module children
    /// memory had no room to enter.
    pub fn body(self, end: u32, left_out: u32) -> Body {
        let body = T::body(self.rows);
        match self.left {
            None => body,
            Some(_) => Body::Part {
                next: self.next,
                end: if self.full { end } else { 0 },
                left_out,
                body: Box::new(body),
            },
        }
    }
}

/// The host's numbers of the kernel's cells that some rows name, found in
/// one pass over the host's table.
#[derive(Debug)]
pub struct Names(Vec<(u32, u32)>);

impl Names {
    /// Those of `cells`, none found yet.
    pub fn new(cells: impl Iterator<Item = u32> + Clone) -> Result<Self, Error> {
        let mut names = Vec::new();
        names
            .try_reserve_exact(cells.clone().count())
            .map_err(|_| Error::NoMemory)?;
        names.extend(cells.filter(|&c| c != 0).map(|c| (c, 0)));
        names.sort_unstable();
        names.dedup();
        Ok(Names(names))
    }

    /// Kernel cell `cell` is the host's `id`.
    pub fn found(&mut self, cell: u32, id: u32) {
        if let Ok(i) = self.0.binary_search_by_key(&cell, |n| n.0) {
            self.0[i].1 = id;
        }
    }

    /// The host's number of kernel cell `cell` (0 if it was not found).
    pub fn host(&self, cell: u32) -> u32 {
        let i = self.0.binary_search_by_key(&cell, |n| n.0);
        i.map_or(0, |i| self.0[i].1)
    }
}

/// Most parts in a row that may send the host back to the start: twice what
/// entering 262,144 module children takes, more than a kernel's table holds.
const STARTS: usize = 2 * (1 << 18) / PART_ENTRIES;

/// How far the host's reading of a listing is.
#[derive(Debug, Default)]
pub struct Progress {
    /// Where the next part starts.
    pub from: u32,
    end: u32,
    /// Parts that sent it back to the start.
    starts: usize,
}

impl Progress {
    /// A part said `next` and `end`: whether another is to be asked for.
    /// The first `end` stays the listing's, so that it ends though cells
    /// keep starting; the least one, as a kernel entering module children
    /// first says the highest there may be. Refused when the listing would
    /// not end: the part got no further, or the start was all of too many.
    pub fn more(&mut self, next: u32, end: u32) -> Result<bool, Error> {
        if end != 0 && (self.end == 0 || end < self.end) {
            self.end = end;
        }
        if end == 0 || next >= self.end {
            return Ok(false);
        }
        self.starts += usize::from(next == 0);
        if self.starts > STARTS || (next <= self.from && (next, self.from) != (0, 0)) {
            return Err(Error::Malformed);
        }
        self.from = next;
        Ok(true)
    }
}
