//! A snapshot's file read out of the snapshot itself (design D7 of
//! `speed-up-snapshot-transfers`): no run of memory as large as the file.
//! It is read twice, in steps: once for its checksum, which is recorded
//! before any byte leaves, and once as it goes.

use super::*;

/// A page changed between the two readings: the file is not the one whose
/// checksum was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changed;

/// Where in the file, and how far into that part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Everything before the pages.
    Head,
    /// The contents of page `.0`.
    Page(usize),
    Files,
    /// The sections after the files.
    Tail,
    Checksum,
}

/// The file of a snapshot, from [`Snapshot::outgoing`]. Each call is given
/// that snapshot, whose pages nobody writes meanwhile.
#[derive(Debug)]
pub struct Outgoing {
    /// All before the pages, as the file has it.
    head: Vec<u8>,
    /// The sections after the files, as the file has them.
    tail: Vec<u8>,
    len: usize,
    part: Part,
    off: usize,
    /// The checksum of what was read since the start, and the bytes that
    /// left.
    sum: u32,
    sent: usize,
    checksum: Option<[u8; CHECKSUM]>,
}

impl Outgoing {
    /// The file's bytes, its checksum included.
    #[expect(clippy::len_without_is_empty, reason = "a file is never empty")]
    pub fn len(&self) -> usize {
        self.len
    }

    /// The bytes that left.
    pub fn sent(&self) -> usize {
        self.sent
    }

    /// Takes the next `most` bytes into the checksum (`on`: that of bytes
    /// after others, [`crc32c_on`]); the checksum, once all are in it.
    pub fn sum(
        &mut self,
        of: &Snapshot,
        mem: &impl PhysicalMemory,
        on: fn(u32, &[u8]) -> u32,
        most: usize,
    ) -> Option<u32> {
        if self.checksum.is_none() {
            self.read(of, mem, on, most, &mut |b| b.len());
            if self.part == Part::Checksum {
                self.checksum = Some(self.sum.to_le_bytes());
                (self.part, self.off, self.sum) = (Part::Head, 0, 0);
            }
        }
        self.checksum.map(u32::from_le_bytes)
    }

    /// Gives `take` the next `most` bytes at most, until it takes less than
    /// it is given (nothing, where the file has an empty part); returns how
    /// many it took. Only once [`sum`](Self::sum)
    /// gave the checksum, before which nothing goes. The checksum goes last,
    /// and only if what went before it still has it.
    pub fn send(
        &mut self,
        of: &Snapshot,
        mem: &impl PhysicalMemory,
        on: fn(u32, &[u8]) -> u32,
        most: usize,
        take: &mut impl FnMut(&[u8]) -> usize,
    ) -> Result<usize, Changed> {
        let Some(checksum) = self.checksum else {
            return Ok(0);
        };
        let mut n = self.read(of, mem, on, most, take);
        if self.part == Part::Checksum && self.off < CHECKSUM && n < most {
            if self.sum.to_le_bytes() != checksum {
                return Err(Changed);
            }
            let rest = &checksum[self.off..];
            let took = take(&rest[..rest.len().min(most - n)]);
            self.off += took;
            n += took;
        }
        self.sent += n;
        Ok(n)
    }

    /// Gives `take` the bytes from here on, up to the checksum, `most` at
    /// most, until it takes less than it is given; how many it took.
    fn read(
        &mut self,
        of: &Snapshot,
        mem: &impl PhysicalMemory,
        on: fn(u32, &[u8]) -> u32,
        most: usize,
        take: &mut impl FnMut(&[u8]) -> usize,
    ) -> usize {
        let mut n = 0;
        while n < most {
            let mut buffer = [0; 512];
            let left = most - n;
            let from = |b: &'_ [u8], off: usize| b.len().min(off.saturating_add(left));
            let (given, next) = match self.part {
                Part::Head => {
                    let end = from(&self.head, self.off);
                    (&self.head[self.off..end], Part::Page(0))
                }
                Part::Page(i) if i == of.page_count() => {
                    self.part = Part::Files;
                    continue;
                }
                // A record that has no contents in the file.
                Part::Page(i) if self.head[of.records + i * RECORD + REFERS] != 0 => {
                    self.part = Part::Page(i + 1);
                    continue;
                }
                Part::Page(i) => {
                    let page = of.page(i);
                    let left = left.min(page.size.bytes() as usize - self.off);
                    let given = match page.data {
                        Data::Bytes(b) => &b[self.off..self.off + left],
                        Data::Frame(phys) => {
                            let at = phys + self.off as u64;
                            match mem.bytes_at(at, left) {
                                Some(b) => b,
                                None => {
                                    let b = &mut buffer[..left.min(512)];
                                    mem.read_bytes(at, b);
                                    b
                                }
                            }
                        }
                    };
                    (given, Part::Page(i + 1))
                }
                Part::Files => {
                    let files = &of.bytes[of.files_at()..of.sockets_at()];
                    let end = from(files, self.off);
                    (&files[self.off..end], Part::Tail)
                }
                Part::Tail => {
                    let end = from(&self.tail, self.off);
                    (&self.tail[self.off..end], Part::Checksum)
                }
                Part::Checksum => break,
            };
            let took = take(given);
            let full = took == given.len();
            self.sum = on(self.sum, &given[..took]);
            n += took;
            self.off += took;
            let size = match self.part {
                Part::Head => self.head.len(),
                Part::Page(i) => of.page(i).size.bytes() as usize,
                Part::Files => of.sockets_at() - of.files_at(),
                _ => self.tail.len(),
            };
            if self.off == size {
                (self.part, self.off) = (next, 0);
            }
            if !full {
                break;
            }
        }
        n
    }
}

impl Snapshot {
    /// The file [`export`](Self::export) makes, to be read in steps.
    pub fn outgoing(&self) -> Outgoing {
        self.file(false)
    }

    /// The file [`export_tracked`](Self::export_tracked) makes, to be read
    /// in steps: the snapshot is marked at once, the file is of before.
    pub fn outgoing_tracked(&mut self, id: Option<u64>, since: Option<u64>) -> Outgoing {
        self.as_tracked(id, since, |s| s.file(since.is_some()))
    }

    /// What the frames it refers to count, but for those kept for nobody,
    /// and how many of them are 2 MiB pages.
    fn counted(&self, frames: &impl Frames) -> (u64, u64) {
        let refers = (0..self.page_count()).filter_map(|i| self.refers_to(i));
        refers
            .filter(|&(phys, _)| !frames.is_kept(phys))
            .fold((0, 0), |(all, large), (_, size)| {
                let more = u64::from(size != PageSize::Small);
                (all + quota::count(size), large + more)
            })
    }

    /// The frames to set aside for a [`second`](Self::second) snapshot
    /// before it is made.
    pub fn second_takes(&self, frames: &impl Frames) -> u64 {
        let (pages, large) = self.counted(frames);
        // A family's pot has the tables of its 2 MiB pages already.
        pages + if self.meter.is_none() { large } else { 0 }
    }

    /// Another snapshot of the same cell, for it to resume from while a save
    /// reads this one, whose pages nobody writes from then on: both refer to
    /// the same frames and are of one family, and the `aside` frames that the
    /// caller set aside are the pot's. Its files section is empty: they are
    /// this one's. `None`, changing nothing, if a frame can take no more
    /// holders or memory cannot hold it.
    pub fn second(&mut self, frames: &mut impl Frames, aside: u64) -> Option<Self> {
        let (files, sockets) = (self.files_at(), self.sockets_at());
        let mut bytes = Vec::new();
        let len = files + 8 + self.bytes.len() - sockets;
        bytes.try_reserve_exact(len).ok()?;
        bytes.extend_from_slice(&self.bytes[..files]);
        bytes.extend_from_slice(&[0; 8]);
        bytes.extend_from_slice(&self.bytes[sockets..]);
        for i in 0..self.page_count() {
            let Some((phys, size)) = self.refers_to(i) else {
                continue;
            };
            // Shared with a cell of no family: the host's, as when a family
            // starts (design D2 of `count-inherited-memory`).
            if self.meter.is_none() && frames.is_shared(phys, size) && !frames.is_kept(phys) {
                frames.keep(phys, size);
            }
            if !frames.try_share(phys, size) {
                let shared = (0..i).filter_map(|i| self.refers_to(i));
                shared.for_each(|(phys, size)| frames.free(phys, size));
                return None;
            }
        }
        let (pages, large) = self.counted(frames);
        let meter = match &self.meter {
            Some(meter) => meter.second(pages, aside),
            None => {
                let (first, second) = Meter::pair(pages, large, aside);
                self.count_by(first);
                Some(second)
            }
        };
        let less = sockets - files - 8;
        Some(Self {
            bytes,
            meter: meter.map(Box::new),
            signals: self.signals - less,
            tree: self.tree - less,
            ..*self
        })
    }

    fn file(&self, diff: bool) -> Outgoing {
        let (kinds, data) = self.kinds(&mut |_, _| false, diff);
        let mut head = Vec::with_capacity(self.records + kinds.len() * RECORD);
        self.put_head(&kinds, &mut head);
        self.unmark(&mut head);
        let tail = self.bytes[self.sockets_at()..].to_vec();
        let files = self.sockets_at() - self.files_at();
        Outgoing {
            len: head.len() + data + files + tail.len() + CHECKSUM,
            head,
            tail,
            part: Part::Head,
            off: 0,
            sum: 0,
            sent: 0,
            checksum: None,
        }
    }
}
