//! Files read out of the pieces they came in (design D6 of
//! `speed-up-snapshot-transfers`): no run of memory as large as the file,
//! and each piece goes as soon as what it holds is in its place.
//!
//! There is one decoder, [`Snapshot::validated`]. It is given the file's
//! head and sections one after the other, and how many bytes of pages were
//! between them: none for a buffer that holds the whole file.

use super::*;
use core::ops::Range;

/// A file's bytes in pieces, in order.
#[derive(Debug, Default)]
pub struct Pieces {
    /// Each with where it starts; one that was given back is empty.
    pieces: Vec<(usize, Vec<u8>)>,
    /// The bytes that came.
    len: usize,
}

impl Pieces {
    /// Room for `size` bytes in pieces of `piece`, all taken now; `None` if
    /// there is not.
    pub fn with_room(size: usize, piece: usize) -> Option<Self> {
        let mut pieces = Vec::new();
        pieces.try_reserve_exact(size.div_ceil(piece)).ok()?;
        for start in (0..size).step_by(piece) {
            let mut room = Vec::new();
            room.try_reserve_exact(piece.min(size - start)).ok()?;
            pieces.push((start, room));
        }
        Some(Self { pieces, len: 0 })
    }

    /// The bytes that came.
    #[expect(clippy::len_without_is_empty, reason = "nobody asks")]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Adds as much of `bytes` as fits the piece at hand; how much.
    pub fn push(&mut self, bytes: &[u8]) -> usize {
        let at = self.pieces.partition_point(|p| p.0 <= self.len);
        let Some((_, piece)) = at.checked_sub(1).and_then(|i| self.pieces.get_mut(i)) else {
            return 0;
        };
        let n = bytes.len().min(piece.capacity() - piece.len());
        piece.extend_from_slice(&bytes[..n]);
        self.len += n;
        n
    }

    /// Gives `f` the bytes of `range`, a part at a time; `false` if they are
    /// not all here.
    #[must_use]
    pub fn each(&self, range: Range<usize>, mut f: impl FnMut(&[u8])) -> bool {
        let mut at = range.start;
        let first = self.pieces.partition_point(|p| p.0 <= at);
        for (start, piece) in self.pieces.iter().skip(first.saturating_sub(1)) {
            if at >= range.end {
                break;
            }
            let end = piece.len().min(range.end.saturating_sub(*start));
            let Some(part) = at.checked_sub(*start).and_then(|from| piece.get(from..end)) else {
                return false;
            };
            #[cfg(test)]
            READ.set(READ.get() + part.len());
            f(part);
            at = start + end;
        }
        at >= range.end
    }

    /// The `N` bytes at `at`, if they are here.
    pub(crate) fn array<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        let (mut out, mut n) = ([0; N], 0);
        let whole = self.each(at..at.checked_add(N)?, |part| {
            out[n..n + part.len()].copy_from_slice(part);
            n += part.len();
        });
        whole.then_some(out)
    }

    /// Whether the last four bytes are `sum`.
    pub fn end_in(&self, sum: u32) -> bool {
        let at = self.len.checked_sub(CHECKSUM);
        at.and_then(|at| self.array(at)) == Some(sum.to_le_bytes())
    }

    /// Whether they start as a bundle does.
    pub fn is_bundle(&self) -> bool {
        self.array(0).as_ref() == Some(bundle::MAGIC)
    }

    /// Gives back the pieces with a byte from `at` on that end by `to` and
    /// start at `floor` or after it.
    fn give_back(&mut self, floor: usize, at: usize, to: usize) {
        let first = self.pieces.partition_point(|p| p.0 <= at);
        for (start, piece) in self.pieces.iter_mut().skip(first.saturating_sub(1)) {
            if start.saturating_add(piece.len()) > to {
                break;
            }
            if *start >= floor {
                *piece = Vec::new();
            }
        }
    }

    /// Gives back the last `most` pieces, once the file is not to be read on;
    /// returns whether any is left.
    pub fn let_go(&mut self, most: usize) -> bool {
        self.pieces
            .truncate(self.pieces.len().saturating_sub(most.max(1)));
        !self.pieces.is_empty()
    }
}

#[cfg(test)]
std::thread_local! {
    /// How many bytes were read out of pieces.
    pub(crate) static READ: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    /// How many bytes of records and sections moved for pages split.
    pub(crate) static MOVED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
impl Reading {
    /// Whether the page at hand has a frame that is not all filled.
    pub(crate) fn is_half_filled(&self) -> bool {
        matches!(self.stage, Stage::Pages { filled, .. } if filled > 0)
    }
}

#[cfg(test)]
impl Pieces {
    /// `parts`, one after another.
    pub(crate) fn of(parts: Vec<Vec<u8>>) -> Self {
        let mut pieces = Self::default();
        for part in parts {
            let start = pieces.len;
            pieces.len += part.len();
            pieces.pieces.push((start, part));
        }
        pieces
    }

    /// The bytes the pieces take.
    pub(crate) fn held(&self) -> usize {
        self.pieces.iter().map(|p| p.1.capacity()).sum()
    }
}

/// What reading a file may take.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub machine: Machine,
    /// Whether that many bytes more may be taken, by what is made next.
    pub may: fn(u64) -> bool,
    /// The checksum of a file of an older version, once it is upgraded.
    pub crc: Crc32c,
    /// The checksum of bytes after others ([`crc32c_on`]).
    pub on: fn(u32, &[u8]) -> u32,
    /// Gives a frame of a page back.
    pub release: Release,
    /// The most bytes of the file one step copies or sums.
    pub most: usize,
}

/// A snapshot being read out of [`Pieces`]: first
/// [`together`](Self::together), then [`pages`](Self::pages), each until it
/// returns `false`. Nobody but its holder sees the snapshot until
/// [`finish`](Self::finish). [`let_go`](Self::let_go) ends it before that, a
/// part at a time; dropped, it gives back every frame at once.
///
/// What a file claims takes no memory until the file is seen to hold it.
/// Its records must lie within it before room for them is asked; its
/// sections are what is left of it after them, so both together are never
/// larger than the file. What checking them takes on top is counted from
/// the bytes that are there ([`Snapshot::decode_room`]) and asked for first.
#[derive(Debug)]
pub struct Reading {
    /// Where the file is, its checksum included.
    file: Range<usize>,
    sum: u32,
    stage: Stage,
}

#[derive(Debug)]
enum Stage {
    /// The page records, up to `end`, are looked through from `at` on:
    /// `gap` bytes of pages so far, `based` if one is a base page.
    Records {
        at: usize,
        end: usize,
        gap: usize,
        based: bool,
    },
    /// All but the pages at `skip` is copied together: `bytes` so far, what
    /// comes next at `at`. With `whole`, as a file of the previous version
    /// or a delta is read, nothing is skipped, its checksum neither.
    Together {
        bytes: Vec<u8>,
        at: usize,
        skip: Range<usize>,
        whole: bool,
    },
    /// The pages move into frames: `filled` bytes of page `next` have, and
    /// what follows is at `data`.
    Pages {
        snapshot: Snapshot,
        next: usize,
        filled: usize,
        data: usize,
    },
    /// It was refused, or let go of.
    Over,
}

impl Reading {
    /// Starts to read the snapshot at `file` in `pieces`. `sum` is the
    /// checksum of all of it but its last four bytes: until those are seen
    /// to say the same, no other byte is looked at.
    pub fn open(
        pieces: &Pieces,
        file: Range<usize>,
        sum: u32,
        limits: &Limits,
    ) -> Result<Self, FormatError> {
        let short = FormatError::Truncated;
        if file.len() < HEADER + STATE + CHECKSUM {
            return Err(short);
        }
        let end = file.end - CHECKSUM;
        if pieces.array(end) != Some(sum.to_le_bytes()) {
            return Err(FormatError::Checksum);
        }
        let head: [u8; HEADER] = pieces.array(file.start).ok_or(short)?;
        let stage = if previous(&head)? {
            Self::copying(&file, None, limits)?
        } else {
            on_machine(&head, limits.machine)?;
            let at = file.start + records_at(&head);
            let records = at..at + pages_of(&head) * RECORD;
            if records.end > end {
                return Err(short);
            }
            Stage::Records {
                at,
                end: records.end,
                gap: 0,
                based: false,
            }
        };
        Ok(Self { file, sum, stage })
    }

    /// Room for what of `file` is copied: all but its pages at `skip` and
    /// its checksum, or all of it.
    fn copying(
        file: &Range<usize>,
        skip: Option<Range<usize>>,
        limits: &Limits,
    ) -> Result<Stage, FormatError> {
        let len = match &skip {
            Some(skip) => file.len() - CHECKSUM - skip.len(),
            None => file.len(),
        };
        let mut bytes = Vec::new();
        room(&mut bytes, len, limits.may)?;
        Ok(Stage::Together {
            bytes,
            at: file.start,
            whole: skip.is_none(),
            skip: skip.unwrap_or(file.end..file.end),
        })
    }

    /// Reads what is not pages, `limits.most` bytes of it, and once it has
    /// it all checks it, in one step; returns whether there is more to read.
    /// `base` as in [`Snapshot::from_bytes_on`]. Every piece goes once
    /// nothing in it is to be read.
    pub fn together<B: Base>(
        &mut self,
        pieces: &mut Pieces,
        limits: &Limits,
        base: impl FnOnce(&[u8; 64]) -> Option<B>,
    ) -> Result<bool, FormatError> {
        let short = FormatError::Truncated;
        let (bytes, gap) = match &mut self.stage {
            Stage::Records {
                at,
                end,
                gap,
                based,
            } => {
                let mut left = limits.most;
                while *at < *end && left > 0 {
                    let r: [u8; RECORD] = pieces.array(*at).ok_or(short)?;
                    *based |= r[REFERS] == BASE;
                    // A size that is none is refused with the rest.
                    *gap = gap.saturating_add(match r[16] {
                        0 => PageSize::Small.bytes() as usize,
                        1 => PageSize::Large.bytes() as usize,
                        _ => 0,
                    });
                    *at += RECORD;
                    left = left.saturating_sub(RECORD);
                }
                if *at == *end {
                    let past = end.saturating_add(*gap).min(self.file.end - CHECKSUM);
                    let skip = (!*based).then_some(*end..past);
                    self.stage = Self::copying(&self.file, skip, limits)?;
                }
                return Ok(true);
            }
            Stage::Together {
                bytes,
                at,
                skip,
                whole,
            } => {
                if *at == skip.start {
                    *at = skip.end;
                }
                let end = self.file.end - if *whole { 0 } else { CHECKSUM };
                // The pages before the sections are still to be read.
                let (floor, last) = match *at < skip.start {
                    true => (0, skip.start),
                    false => (skip.end, end),
                };
                let to = last.min(at.saturating_add(limits.most));
                if !pieces.each(*at..to, |part| bytes.extend_from_slice(part)) {
                    return Err(short);
                }
                pieces.give_back(floor, *at, to);
                *at = to;
                if to < end {
                    return Ok(true);
                }
                (core::mem::take(bytes), (!*whole).then_some(skip.len()))
            }
            Stage::Pages { .. } => return Ok(false),
            Stage::Over => return Err(short),
        };
        self.stage = Stage::Over;
        let needs = match gap {
            Some(gap) => Snapshot::sections_room(&bytes, gap),
            None => Snapshot::decode_room(&bytes),
        };
        if !(limits.may)(needs) {
            return Err(FormatError::NoMemory);
        }
        let Limits {
            machine,
            crc,
            release,
            ..
        } = *limits;
        self.stage = match gap {
            Some(gap) => {
                let snapshot = Snapshot::validated(bytes, gap, machine, base, release)?;
                Stage::Pages {
                    data: self.file.start + snapshot.records + snapshot.page_count() * RECORD,
                    snapshot,
                    next: 0,
                    filled: 0,
                }
            }
            None => {
                let sum = Some(self.sum);
                let snapshot = Snapshot::from_summed(bytes, sum, machine, crc, base, release)?;
                Stage::Pages {
                    next: snapshot.page_count(),
                    snapshot,
                    filled: 0,
                    data: self.file.end,
                }
            }
        };
        Ok(false)
    }

    /// Whether [`together`](Self::together) is over.
    pub fn is_checked(&self) -> bool {
        matches!(self.stage, Stage::Pages { .. })
    }

    /// Moves `limits.most` bytes of the pages into frames, once
    /// [`together`](Self::together) is over; returns whether there are more.
    /// `NoMemory` once `frames` or `limits` give no more. A 2 MiB page goes
    /// into 512 frames of 4 KiB when no run of frames is free, and with it
    /// all that follow, as
    /// [`Snapshot::restore_page`] maps it.
    pub fn pages(
        &mut self,
        pieces: &mut Pieces,
        limits: &Limits,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<bool, FormatError> {
        let Stage::Pages {
            snapshot,
            next,
            filled,
            data,
        } = &mut self.stage
        else {
            return Err(FormatError::Truncated);
        };
        let from = *data;
        let mut left = limits.most;
        while *next < snapshot.page_count() && left > 0 {
            let at = snapshot.records + *next * RECORD;
            let large = snapshot.bytes[at + 16] == 1;
            let size = if large { LARGE } else { FRAME_SIZE };
            if *filled == 0 {
                let frame = match (limits.may)(size) {
                    true if large => frames.alloc_large(),
                    true => frames.alloc(),
                    false => None,
                };
                match frame {
                    // Its record names it before it is filled: whatever ends
                    // the reading finds it there.
                    Some(phys) => {
                        snapshot.bytes[at + 8..at + 16].copy_from_slice(&phys.to_le_bytes());
                        snapshot.bytes[at + REFERS] = 1;
                        snapshot.frames += 1;
                    }
                    // A step of its own: it moves the records and sections.
                    None if large => {
                        snapshot.split_large(at, limits)?;
                        break;
                    }
                    None => return Err(FormatError::NoMemory),
                }
            }
            let n = left.min(size as usize - *filled);
            let mut to = u64_at(&snapshot.bytes, at + 8) + *filled as u64;
            let whole = pieces.each(*data..*data + n, |part| {
                match (to | part.len() as u64).is_multiple_of(FRAME_SIZE) {
                    true => mem.write_pages(to, part),
                    false => mem.write_bytes(to, part),
                }
                to += part.len() as u64;
            });
            if !whole {
                return Err(FormatError::Truncated);
            }
            *data += n;
            *filled += n;
            left -= n;
            if *filled == size as usize {
                (*next, *filled) = (*next + 1, 0);
            }
        }
        pieces.give_back(0, from, *data);
        if *next < snapshot.page_count() {
            return Ok(true);
        }
        // The sections after the pages were read before them.
        pieces.give_back(0, *data, self.file.end);
        Ok(false)
    }

    /// The snapshot, once no page is left; `None` before.
    pub fn finish(self) -> Option<Snapshot> {
        match self.stage {
            Stage::Pages { snapshot, next, .. } if next == snapshot.page_count() => Some(snapshot),
            _ => None,
        }
    }

    /// Ends it: gives back the frames of its last `most` pages; returns
    /// whether there may be more.
    pub fn let_go(&mut self, most: usize) -> bool {
        if let Stage::Pages {
            snapshot,
            next,
            filled,
            ..
        } = &mut self.stage
        {
            // The page at hand may have its frame, and only then counts, or
            // a part of one page would get nowhere.
            let has = *next < snapshot.page_count() && snapshot.refers_to(*next).is_some();
            let last = *next + usize::from(has);
            (*next, *filled) = (snapshot.let_go(last, most.max(1)), 0);
            if *next > 0 {
                return true;
            }
        }
        self.stage = Stage::Over;
        false
    }
}

/// A snapshot that was read, to be [let go](Reading::let_go) of.
impl From<Snapshot> for Reading {
    fn from(snapshot: Snapshot) -> Self {
        Self {
            file: 0..0,
            sum: 0,
            stage: Stage::Pages {
                next: snapshot.page_count(),
                snapshot,
                filled: 0,
                data: 0,
            },
        }
    }
}

/// Makes room in `list` for `more`, once `may` says yes to their bytes.
pub(crate) fn room<T>(
    list: &mut Vec<T>,
    more: usize,
    may: fn(u64) -> bool,
) -> Result<(), FormatError> {
    match may((more * size_of::<T>()) as u64) && list.try_reserve_exact(more).is_ok() {
        true => Ok(()),
        false => Err(FormatError::NoMemory),
    }
}

impl Snapshot {
    /// Gives back the frames of the `most` pages before page `below`, the
    /// last first; returns below which page there may be more.
    pub fn let_go(&mut self, below: usize, most: usize) -> usize {
        let first = below.saturating_sub(most);
        for i in (first..below).rev() {
            if let Some((phys, size)) = self.refers_to(i) {
                self.bytes[self.records + i * RECORD + REFERS] = GIVEN;
                self.frames -= 1;
                (self.release)(phys, size, self.meter.as_deref());
            }
        }
        first
    }

    /// Makes the record of each 2 MiB page from the one at `at` on 512
    /// records of 4 KiB pages. All at once: the sections after them, which
    /// hold the files, move once in a load.
    #[cold]
    fn split_large(&mut self, at: usize, limits: &Limits) -> Result<(), FormatError> {
        let end = self.records + self.page_count() * RECORD;
        let records = self.bytes[at..end].chunks_exact(RECORD);
        let pages = records.filter(|r| r[16] == 1).count() * (ENTRIES - 1);
        let more = pages * RECORD;
        let mut bytes = Vec::new();
        room(&mut bytes, self.bytes.len() + more, limits.may)?;
        bytes.extend_from_slice(&self.bytes[..at]);
        for r in self.bytes[at..end].chunks_exact(RECORD) {
            if r[16] != 1 {
                bytes.extend_from_slice(r);
                continue;
            }
            for from in (0..LARGE).step_by(FRAME_SIZE as usize) {
                bytes.extend_from_slice(&(u64_at(r, 0) + from).to_le_bytes());
                bytes.extend_from_slice(&(u64_at(r, 8) + from).to_le_bytes());
                bytes.push(0);
                bytes.extend_from_slice(&r[17..]);
            }
        }
        bytes.extend_from_slice(&self.bytes[end..]);
        #[cfg(test)]
        MOVED.set(MOVED.get() + bytes.len());
        let pages = (self.page_count() + pages) as u32;
        bytes[16..20].copy_from_slice(&pages.to_le_bytes());
        self.bytes = bytes;
        self.files += more;
        self.signals += more;
        self.tree += more;
        Ok(())
    }
}
