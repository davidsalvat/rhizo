//! Lists in parts (change `list-in-parts`): how the kernel fills one part
//! of a listing, and how it finds the host's numbers of the cells its rows
//! name.

use super::{Body, CellInfo, Error, GrantInfo, Writer, cell::Approval};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Most bytes of rows in one part.
pub const PART_BYTES: usize = 64 << 10;
/// Most entries the kernel examines for one part.
pub const PART_ENTRIES: usize = 2048;
/// What a part may take while it is made beside the table of its rows: what
/// they hold, their names, and the frame they leave in. Checked before the
/// first row and as the table grows, so that no row runs out of memory.
const ROOM: usize = 10 * PART_BYTES;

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
        }
    }

    /// Examines the entry numbered `id`, above those before, whose `row` is
    /// `None` when the listing does not show it. Returns `false`, the entry
    /// left for the next part, once this one is full; refused, with nothing
    /// taken, when memory cannot hold a part.
    pub fn offer(&mut self, id: u32, row: impl FnOnce() -> Option<T>) -> Result<bool, Error> {
        if self.full || matches!(self.left, Some((_, 0))) {
            self.full = true;
            return Ok(false);
        }
        if self.left.is_some() && self.rows.len() == self.rows.capacity() {
            let mut room: Vec<u8> = Vec::new();
            self.rows
                .try_reserve(1)
                .and_then(|()| room.try_reserve_exact(ROOM))
                .map_err(|_| Error::NoMemory)?;
        }
        let row = row();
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

    /// The reply: the whole list, or the part with how far it goes. `end`
    /// is above every number there is.
    pub fn body(self, end: u32) -> Body {
        let body = T::body(self.rows);
        match self.left {
            None => body,
            Some(_) => Body::Part {
                next: self.next,
                end: if self.full { end } else { 0 },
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

/// How far the host's reading of a listing is.
#[derive(Debug, Default)]
pub struct Progress {
    /// Where the next part starts.
    pub from: u32,
    end: u32,
}

impl Progress {
    /// A part said `next` and `end`: whether another is to be asked for.
    /// The first `end` stays the listing's, so that it ends though cells
    /// keep starting; the least one, as a kernel entering module children
    /// first says the highest there may be.
    pub fn more(&mut self, next: u32, end: u32) -> bool {
        if end != 0 && (self.end == 0 || end < self.end) {
            self.end = end;
        }
        // One that did not get further, past the start, would not end.
        let further = next > self.from || (next == 0 && self.from == 0);
        self.from = next;
        end != 0 && next < self.end && further
    }
}
