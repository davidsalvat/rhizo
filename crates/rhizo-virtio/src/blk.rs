//! A virtio disk (virtio 1.2, section 5.2; design D3 of `add-volumes`).
//!
//! [`VirtioBlk::submit`] starts a request and [`VirtioBlk::poll`] hands
//! over a finished one; neither waits for the device. The caller decides
//! when a request took too long and calls [`VirtioBlk::lose`]: everything
//! in flight then fails and the device is never used again.
//!
//! Data goes through buffers of the driver's own, so the device never
//! reaches other memory, and a request it never answers keeps only its
//! buffer.

use crate::{
    ACKNOWLEDGE, BLOCK_DEVICE, DESC_F_WRITE, DRIVER, DRIVER_OK, DeviceRegisters, FEATURES_OK,
    FRAME, PhysicalMemory, ProbeError, QUEUE_SIZE, Queue, Transport, mmio, negotiate_until, pci,
    ring,
};

/// `VIRTIO_BLK_F_RO`: the device refuses writes.
const F_RO: u32 = 1 << 5;
/// `VIRTIO_BLK_F_FLUSH`: the device takes flush requests.
const F_FLUSH: u32 = 1 << 9;

/// Bytes of a block, the unit of every request.
pub const BLOCK: usize = 4096;
/// Sectors of 512 bytes, the device's unit, in a block.
const SECTORS: u64 = BLOCK as u64 / 512;
/// Most blocks in one request.
pub const REQUEST_MAX: usize = 16;
/// Requests in flight at once.
pub const REQUESTS: usize = 16;
/// Descriptors of a request, at most: header, data, status.
const CHAIN: u16 = 3;
const _: () = assert!(REQUESTS as u16 * CHAIN <= QUEUE_SIZE);
const BUFFER: u64 = (REQUEST_MAX * BLOCK) as u64;
/// Contiguous frames [`VirtioBlk::probe`] takes: the ring, the headers and
/// statuses, the buffers.
pub const FRAMES: usize = 2 + REQUESTS * REQUEST_MAX;

/// Bytes between two requests' headers; the status follows the header.
const HEADER_STRIDE: u64 = 32;
const STATUS_AT: u64 = 16;
const _: () = assert!(REQUESTS as u64 * HEADER_STRIDE <= FRAME);

/// `virtio_blk_req.type`.
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
/// `virtio_blk_req.status` of a request that succeeded, and what the driver
/// leaves there until the device answers (no status has this value).
const S_OK: u8 = 0;
const S_NONE: u8 = 0xff;

/// A request, in blocks of [`BLOCK`] bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op<'a> {
    /// Reads `blocks` blocks from `block`.
    Read { block: u64, blocks: usize },
    /// Writes the blocks of `data`, one after another, from `block`.
    Write {
        block: u64,
        data: &'a [&'a [u8; BLOCK]],
    },
    /// Makes every write that finished before it durable.
    Flush,
}

/// Why a request was not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// [`REQUESTS`] are in flight.
    Busy,
    /// The device was lost.
    Lost,
    /// Not 1 to [`REQUEST_MAX`] blocks, or past the end of the disk.
    Range,
}

/// Names a request in flight, below [`REQUESTS`]. It is free for another
/// once [`VirtioBlk::poll`] returned it.
pub type Tag = usize;

/// A finished request.
#[derive(Debug)]
pub struct Done<'a, M> {
    pub tag: Tag,
    /// Whether the device did it. Whatever it did otherwise is unknown.
    pub ok: bool,
    /// Whether it was a flush. One that failed leaves in doubt every write
    /// that no flush handed over before it covers, whoever asked for either:
    /// the device may report an error to one flush only.
    pub flush: bool,
    /// Blocks it read: 0 if it failed or was no read.
    blocks: usize,
    mem: &'a M,
    buffer: u64,
}

impl<M: PhysicalMemory> Done<'_, M> {
    /// Copies block `index` of what a read that succeeded read. Panics
    /// past what the request asked for, where another's data may be.
    pub fn block(&self, index: usize, out: &mut [u8; BLOCK]) {
        assert!(index < self.blocks, "block {index} of {} read", self.blocks);
        self.mem
            .read_pages(self.buffer + (index * BLOCK) as u64, out);
    }
}

/// A virtio disk.
#[derive(Debug)]
pub struct VirtioBlk<R, M> {
    regs: Transport<R>,
    mem: M,
    queue: Queue,
    /// First byte of the headers; the buffers follow their frame.
    headers: u64,
    blocks: u64,
    /// Requests in flight, one bit each.
    busy: u16,
    /// Blocks each request reads.
    reads: [usize; REQUESTS],
    /// Flushes the device has not answered, and those it did but that are
    /// not handed over yet, one bit each.
    flushes: u16,
    held: u16,
    /// For each of the latter, the flushes that were in flight with it and
    /// are not answered.
    after: [u16; REQUESTS],
    lost: bool,
}

const _: () = assert!(REQUESTS == u16::BITS as usize);

impl<R: DeviceRegisters, M: PhysicalMemory> VirtioBlk<R, M> {
    /// Brings up the virtio-mmio disk behind `regs`, with [`FRAMES`]
    /// contiguous frames from `run`. `give_up`, asked while the device has
    /// not answered, says when to stop waiting. On an error the device was
    /// not told of the frames; else they are the driver's for good.
    ///
    /// A disk that cannot flush or is read-only is refused
    /// ([`ProbeError::Features`]).
    pub fn probe(
        regs: R,
        mem: M,
        run: u64,
        give_up: &mut dyn FnMut() -> bool,
    ) -> Result<Self, ProbeError> {
        Self::start(mmio(regs, BLOCK_DEVICE)?, mem, run, give_up)
    }

    /// Brings up the modern virtio-pci disk `transport` reaches, as
    /// [`probe`](Self::probe) does.
    pub fn probe_pci(
        transport: pci::Transport<R>,
        mem: M,
        run: u64,
        give_up: &mut dyn FnMut() -> bool,
    ) -> Result<Self, ProbeError> {
        Self::start(Transport::Pci(transport), mem, run, give_up)
    }

    /// Driver initialization (virtio 1.2, section 3.1.1).
    fn start(
        mut regs: Transport<R>,
        mut mem: M,
        run: u64,
        give_up: &mut dyn FnMut() -> bool,
    ) -> Result<Self, ProbeError> {
        if negotiate_until(&mut regs, F_FLUSH | F_RO, give_up)? != F_FLUSH {
            return Err(ProbeError::Features);
        }
        // The capacity in sectors, in two halves of one value.
        let sectors = loop {
            let high = regs.config32(4);
            let low = regs.config32(0);
            if regs.config32(4) == high {
                break u64::from(high) << 32 | u64::from(low);
            }
            if give_up() {
                return Err(ProbeError::NoAnswer);
            }
        };
        let queue = ring(&mut regs, &mut mem, &mut || Some(run), 0, QUEUE_SIZE)?;
        regs.set_status(ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK);
        Ok(Self {
            regs,
            mem,
            queue,
            headers: run + FRAME,
            blocks: sectors / SECTORS,
            busy: 0,
            reads: [0; REQUESTS],
            flushes: 0,
            held: 0,
            after: [0; REQUESTS],
            lost: false,
        })
    }

    /// Whole blocks the disk holds.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// Starts `op`; [`poll`](Self::poll) hands it back under the tag
    /// returned. Requests may finish in any order: a flush covers the
    /// writes `poll` returned before it was started.
    pub fn submit(&mut self, op: Op<'_>) -> Result<Tag, Refused> {
        let (kind, block, blocks) = match op {
            Op::Read { block, blocks } => (T_IN, block, blocks),
            Op::Write { block, data } => (T_OUT, block, data.len()),
            Op::Flush => (T_FLUSH, 0, 0),
        };
        if self.lost {
            return Err(Refused::Lost);
        }
        let fits = (1..=REQUEST_MAX).contains(&blocks)
            && block
                .checked_add(blocks as u64)
                .is_some_and(|end| end <= self.blocks);
        if kind != T_FLUSH && !fits {
            return Err(Refused::Range);
        }
        let tag = (!self.busy).trailing_zeros() as usize;
        if tag == REQUESTS {
            return Err(Refused::Busy);
        }
        self.busy |= 1 << tag;
        self.reads[tag] = if kind == T_IN { blocks } else { 0 };
        self.flushes |= u16::from(kind == T_FLUSH) << tag;
        let (header, buffer) = (self.header(tag), self.buffer(tag));
        let mut h = [0u8; 16];
        h[..4].copy_from_slice(&kind.to_le_bytes());
        h[8..].copy_from_slice(&(block * SECTORS).to_le_bytes());
        self.mem.write_bytes(header, &h);
        self.mem.write_bytes(header + STATUS_AT, &[S_NONE]);
        let head = tag as u16 * CHAIN;
        let (mem, queue) = (&mut self.mem, &mut self.queue);
        queue.describe_at(mem, head, header, h.len() as u32, 0, true);
        let mut last = head + 1;
        if blocks > 0 {
            let flags = match op {
                Op::Write { data, .. } => {
                    for (b, at) in data.iter().zip((buffer..).step_by(BLOCK)) {
                        mem.write_pages(at, &b[..]);
                    }
                    0
                }
                _ => DESC_F_WRITE,
            };
            let len = (blocks * BLOCK) as u32;
            queue.describe_at(mem, last, buffer, len, flags, true);
            last += 1;
        }
        queue.describe_at(mem, last, header + STATUS_AT, 1, DESC_F_WRITE, false);
        queue.offer(mem, head);
        queue.publish(mem, &mut self.regs);
        Ok(tag)
    }

    /// The next finished request, if there is one. A flush that succeeded
    /// comes after every flush that was in flight as the device answered
    /// it: if one of those failed, that is known first. A device that hands
    /// back what was not in flight is lost, as nothing it says can be
    /// trusted; a lost device's requests are handed over as failed.
    ///
    /// A read that says it wrote less than was asked failed, whatever its
    /// status: the rest of its buffer is what an earlier request left. The
    /// VMMs count the data and the status byte. Cloud Hypervisor answers a
    /// short read `S_OK` with what it read, and Firecracker an error. QEMU
    /// always counts the whole buffer, so this cannot see one there; its
    /// backend for files reads on, or fills the rest with zeros at the end
    /// of the file, or fails.
    pub fn poll(&mut self) -> Option<Done<'_, M>> {
        if self.busy == 0 {
            return None;
        }
        let (tag, ok) = loop {
            if let Some(tag) = self.settled() {
                break (tag, true);
            }
            let (tag, ok) = self.answer()?;
            if self.flushes & 1 << tag == 0 {
                break (tag, ok);
            }
            self.flushes &= !(1 << tag);
            for after in &mut self.after {
                *after &= !(1 << tag);
            }
            self.held |= 1 << tag;
            self.after[tag] = self.flushes;
            if !ok {
                break (tag, false);
            }
        };
        let flush = self.held & 1 << tag != 0;
        self.held &= !(1 << tag);
        self.busy &= !(1 << tag);
        Some(Done {
            tag,
            ok,
            flush,
            blocks: if ok { self.reads[tag] } else { 0 },
            buffer: self.buffer(tag),
            mem: &self.mem,
        })
    }

    /// A flush that succeeded and waits for no other.
    fn settled(&self) -> Option<Tag> {
        let settled = |&tag: &Tag| self.held & 1 << tag != 0 && self.after[tag] == 0;
        (0..REQUESTS).find(|tag| !self.lost && settled(tag))
    }

    /// The next request the device answered, and whether it did it; of a
    /// lost one, the next in flight.
    fn answer(&mut self) -> Option<(Tag, bool)> {
        let answer = match self.lost {
            true => None,
            false => self
                .queue
                .take_entry(&self.mem, &mut self.regs)?
                .map(|(head, len)| (usize::from(head / CHAIN), len as usize)),
        };
        Some(match answer {
            Some((tag, len)) => {
                let mut status = [0];
                self.mem
                    .read_bytes(self.header(tag) + STATUS_AT, &mut status);
                let whole = self.reads[tag] == 0 || len > self.reads[tag] * BLOCK;
                (tag, status[0] == S_OK && whole)
            }
            None => {
                self.lost = true;
                (self.busy.trailing_zeros() as usize, false)
            }
        })
    }

    /// Gives the device up: [`poll`](Self::poll) hands over every request
    /// in flight as failed, and no other is started. The device may still
    /// write to their buffers, which are not used again.
    pub fn lose(&mut self) {
        self.lost = true;
    }

    fn header(&self, tag: Tag) -> u64 {
        self.headers + tag as u64 * HEADER_STRIDE
    }

    fn buffer(&self, tag: Tag) -> u64 {
        self.headers + FRAME + tag as u64 * BUFFER
    }
}

#[cfg(test)]
mod tests;
