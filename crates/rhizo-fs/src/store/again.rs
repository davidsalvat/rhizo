//! Writing a volume's last commit again after it is attached (design D4 of
//! `add-volumes`).
//!
//! If a flush failed before the kernel started, the host may show blocks of
//! the last commit that it will never write, and nothing here can tell. So
//! before the first new commit the last one is written again where it is,
//! with the same bytes, and flushed. It is read whole and checked first,
//! then read once more, a piece at a time, each checked and written.

use super::format::{self, Change, Checksum, End, Entry, Log, Refused, Shape};
use super::{Data, Op, REQUEST_MAX};
use crate::{BLOCK, Block};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

/// Why the volume fails if the disk no longer has what was attached.
const CHANGED: &str = "its last commit does not read back as it was";

/// The work, one request at a time.
#[derive(Debug, Clone)]
pub(crate) struct Again {
    crc: Checksum,
    entry: Entry,
    generation: u64,
    end: End,
    /// Whether all of it was checked: pieces read now are written.
    checked: bool,
    /// The next block of the record, by place in the log, and the CRC of
    /// the one before it.
    at: u64,
    chain: Option<u32>,
    /// Places and CRCs of the data that the last block read of the record
    /// speaks of, but those done.
    sums: Vec<(u32, u32)>,
    /// A piece to write, and where.
    piece: Option<(u64, Vec<Data>)>,
    /// Whether the headers were written.
    headers: bool,
    flying: Option<What>,
}

#[derive(Debug, Clone, Copy)]
enum What {
    Record,
    Data,
    Piece,
    Headers,
    Flush,
}

impl Again {
    pub(crate) fn new(crc: Checksum, entry: &Entry, generation: u64, end: &End) -> Self {
        // The first record of a log was flushed, with its data, before the
        // header that names the log: only the header is in doubt.
        let first = end.last_at == 0;
        Self {
            crc,
            entry: entry.clone(),
            generation,
            end: *end,
            checked: first,
            at: if first { end.blocks } else { end.last_at },
            chain: None,
            sums: Vec::new(),
            piece: None,
            headers: false,
            flying: None,
        }
    }

    /// The next request, unless one is in flight.
    pub(crate) fn next(&mut self) -> Option<Op> {
        if self.flying.is_some() {
            return None;
        }
        if self.sums.is_empty() && self.at == self.end.blocks && !self.checked {
            self.checked = true;
            self.at = self.end.last_at;
            self.chain = None;
        }
        let (what, op) = if let Some((at, data)) = self.piece.take() {
            (What::Piece, Op::Write { at, data })
        } else if !self.sums.is_empty() {
            let (at, blocks) = self.data();
            (What::Data, Op::Read { at, blocks })
        } else if self.at < self.end.blocks {
            let (at, blocks) = (self.record(), 1);
            (What::Record, Op::Read { at, blocks })
        } else if !self.headers {
            let (now, before) = (self.generation, self.generation - 1);
            let slots = match now % 2 {
                0 => [now, before],
                _ => [before, now],
            };
            let header = |g| Data(Arc::new(format::header(g, &self.entry.id, self.crc)));
            let data = slots.map(header).to_vec();
            let at = self.entry.start;
            (What::Headers, Op::Write { at, data })
        } else {
            (What::Flush, Op::Flush)
        };
        self.flying = Some(what);
        Some(op)
    }

    /// The place on disk of the record's next block.
    fn record(&self) -> u64 {
        self.entry.start + self.entry.shape.log_at(self.generation % 2) + self.at
    }

    /// The place on disk of the next blocks of data, and how many.
    fn data(&self) -> (u64, usize) {
        let (first, count) = run(&self.sums);
        let at = self.entry.start + self.entry.shape.data_at() + u64::from(first);
        (at, count)
    }

    /// The request ended; `read` gives each block of a read. Whether all is
    /// durable, or why the volume fails.
    pub(crate) fn done(
        &mut self,
        mut read: impl FnMut(usize, &mut Block),
    ) -> Result<bool, &'static str> {
        let mut block = |i| {
            let mut b = Box::new([0; BLOCK]);
            read(i, &mut b);
            b
        };
        let (at, blocks) = match self.flying.take() {
            Some(What::Record) => {
                let b = block(0);
                let log = Log::new(self.crc, &self.entry.id, self.generation);
                let frame = log.frame(&b).ok_or(CHANGED)?;
                let index = (self.at - self.end.last_at) as u32;
                let last = self.at + 1 == self.end.blocks;
                let same = (frame.commit, frame.index) == (self.end.commit, index)
                    && self.chain.is_none_or(|c| c == frame.chain)
                    && (!last || frame.crc == self.end.chain);
                if !same {
                    return Err(CHANGED);
                }
                written(frame.payload, &self.entry.shape, &mut self.sums).map_err(|_| CHANGED)?;
                let at = self.record();
                self.chain = Some(frame.crc);
                self.at += 1;
                (at, vec![b])
            }
            Some(What::Data) => {
                let (at, count) = self.data();
                let blocks: Vec<_> = (0..count).map(block).collect();
                let mut both = self.sums.drain(..count).zip(&blocks);
                if !both.all(|((_, sum), b)| (self.crc)(&b[..]) == sum) {
                    return Err(CHANGED);
                }
                drop(both);
                (at, blocks)
            }
            Some(What::Headers) => {
                self.headers = true;
                return Ok(false);
            }
            Some(What::Flush) => return Ok(true),
            Some(What::Piece) | None => return Ok(false),
        };
        if self.checked {
            let data = blocks.into_iter().map(|b| Data(Arc::new(b))).collect();
            self.piece = Some((at, data));
        }
        Ok(false)
    }
}

/// Adds to `sums` the place and CRC of each block of data that the part
/// `payload` of a record wrote.
pub(super) fn written(
    payload: &[u8],
    shape: &Shape,
    sums: &mut Vec<(u32, u32)>,
) -> Result<(), Refused> {
    for change in format::changes(payload) {
        if let Change::Written { at, sums: new, .. } = change? {
            let new = new
                .chunks_exact(4)
                .map(|s| u32::from_le_bytes(s.try_into().expect("4 bytes")));
            let end = at.checked_add(new.len() as u32);
            format::check(end.is_some_and(|e| e <= shape.data()), "a block's place")?;
            sums.extend((at..).zip(new));
        }
    }
    Ok(())
}

/// The first of `sums`, which has some, and how many follow each other from
/// it on, up to a request's worth.
pub(super) fn run(sums: &[(u32, u32)]) -> (u32, usize) {
    let first = sums[0].0;
    let places = sums.iter().zip(first..).take(REQUEST_MAX);
    let count = places.take_while(|&(&(at, _), next)| at == next).count();
    (first, count)
}
