//! Physical frame allocator: one bit per 4 KiB frame, next-fit search.
//!
//! A set bit means the frame is **free**, so an all-zero bitmap (for example
//! one in `.bss`) already means "everything in use" and costs nothing to
//! initialize. Callers mark RAM regions free
//! ([`FrameAllocator::add_free_region`]) and re-reserve what must never be
//! handed out ([`FrameAllocator::reserve`]). Range operations work on whole
//! 64-bit words. The search order depends only on the calls made, so
//! allocation is deterministic.
//!
//! With a second bitmap ([`FrameAllocator::track_touched`]), it also keeps
//! one bit per 2 MiB block, set when a frame in it is freed: the blocks to
//! report to the host once they are all free (design D8 of
//! `park-idle-cells`, [`FrameAllocator::take_reportable`]). A block is
//! reportable only once its frames are all free, so marking it when one is
//! freed rather than handed out reports the same blocks, at no cost to
//! allocation. The reports made as frames are freed take only blocks that
//! stayed free over a whole period between two of them (a third bitmap,
//! [`FrameAllocator::take_aged`]): a block freed again since the last one
//! is likely to be handed out again soon, and the host would have to back
//! it anew.

use crate::{FRAME_SIZE, align_down, align_up};

const BITS: usize = 64;
/// Frames in a block reported to the host: 2 MiB.
pub const BLOCK_FRAMES: usize = (crate::LARGE_PAGE_SIZE / FRAME_SIZE) as usize;
/// Bitmap words of one block.
const BLOCK_WORDS: usize = BLOCK_FRAMES / BITS;
/// Bitmap words below the highest free frame that
/// [`alloc_contiguous_high`](FrameAllocator::alloc_contiguous_high) looks
/// at before it looks from the bottom: 32 MiB of frames (1 MiB in host
/// tests, so that short sequences pass it).
const HIGH_WORDS: usize = if cfg!(test) { 4 } else { 128 };

/// Bit `i` of the result is set if bits `i..i + count` of `word` all are
/// (`count` from 1 to 64): a few shifts, not a pass over the bits.
fn run_of(word: u64, count: usize) -> u64 {
    let (mut x, mut have) = (word, 1);
    while have < count {
        let step = (count - have).min(have);
        x &= x >> step;
        have += step;
    }
    x
}

/// Bitmap allocator for 4 KiB physical frames.
#[derive(Debug)]
pub struct FrameAllocator<'a> {
    bitmap: &'a mut [u64],
    /// Number of frames covered by the bitmap (frame `i` is at `i * 4096`).
    frames: usize,
    /// Frames made available by `add_free_region` (net of reservations).
    usable: usize,
    free: usize,
    /// Frame index where the next search starts: just past the last frame
    /// handed out, or the lowest frame freed since, so freed frames are
    /// reused before frames never handed out (design D1 of
    /// `reuse-freed-frames`).
    hint: usize,
    /// Bitmap words above this one hold no free frame (where
    /// [`alloc_high`](Self::alloc_high) starts looking).
    top: usize,
    /// One bit per block: a frame in it was freed since it was last
    /// reported, or since the last [`settle_aged`](Self::settle_aged)
    /// (empty: not tracked).
    touched: &'a mut [u64],
    /// One bit per block: a frame in it was freed before the last
    /// [`settle_aged`](Self::settle_aged), and it was not reported since.
    aged: &'a mut [u64],
    /// Frames freed since the last [`take_reportable`](Self::take_reportable).
    freed: usize,
    /// One bit per block: the host used a report of it at least once
    /// (empty: not tracked; [`note_reported`](Self::note_reported)).
    reported: &'a mut [u64],
}

/// The free frames in whole free blocks ([`FrameAllocator::free_blocks`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeBlocks {
    /// Frames of blocks whose frames are all free.
    pub whole: usize,
    /// Of those, frames of blocks freed since their last report: what a
    /// report would take next.
    pub reportable: usize,
}

impl<'a> FrameAllocator<'a> {
    /// Creates an allocator for `frames` frames with every frame in use.
    ///
    /// # Panics
    /// If `bitmap` holds fewer than `frames` bits.
    pub fn new(bitmap: &'a mut [u64], frames: usize) -> Self {
        bitmap.fill(0);
        Self::from_zeroed(bitmap, frames)
    }

    /// Like [`new`](Self::new), but skips clearing `bitmap`, which must
    /// already be all zeros (for example, a static in `.bss`).
    ///
    /// # Panics
    /// If `bitmap` holds fewer than `frames` bits.
    pub fn from_zeroed(bitmap: &'a mut [u64], frames: usize) -> Self {
        assert!(bitmap.len() * BITS >= frames, "bitmap too small");
        Self {
            bitmap,
            frames,
            usable: 0,
            free: 0,
            hint: 0,
            top: 0,
            touched: &mut [],
            aged: &mut [],
            freed: 0,
            reported: &mut [],
        }
    }

    /// Keeps two bits per 2 MiB block in `touched` (all zeros: no block
    /// touched yet): in its first half, set when a frame of the block is
    /// freed; in its second, once that was before the last
    /// [`settle_aged`](Self::settle_aged).
    ///
    /// # Panics
    /// If either half of `touched` holds fewer bits than there are blocks.
    pub fn track_touched(&mut self, touched: &'a mut [u64]) {
        assert!(
            touched.len() / 2 * BITS >= self.frames.div_ceil(BLOCK_FRAMES),
            "touched bitmap too small"
        );
        let (touched, aged) = touched.split_at_mut(touched.len() / 2);
        self.touched = touched;
        self.aged = aged;
    }

    /// Keeps one bit per 2 MiB block in `reported` (all zeros): set by
    /// [`note_reported`](Self::note_reported) (design D2 of
    /// `report-what-stays-free`).
    ///
    /// # Panics
    /// If `reported` holds fewer bits than there are blocks.
    pub fn track_reported(&mut self, reported: &'a mut [u64]) {
        assert!(
            reported.len() * BITS >= self.frames.div_ceil(BLOCK_FRAMES),
            "reported bitmap too small"
        );
        self.reported = reported;
    }

    /// Notes that the host used a report of the block at `addr`; returns
    /// whether it had used one before. `false` when not tracked.
    pub fn note_reported(&mut self, addr: u64) -> bool {
        let block = (addr / FRAME_SIZE) as usize / BLOCK_FRAMES;
        self.reported.get_mut(block / BITS).is_some_and(|word| {
            let before = *word & (1 << (block % BITS)) != 0;
            *word |= 1 << (block % BITS);
            before
        })
    }

    /// The free frames that lie in whole free blocks, and those of them a
    /// report would take next: what is free in blocks partly in use is
    /// [`free_frames`](Self::free_frames) less `whole`.
    pub fn free_blocks(&self) -> FreeBlocks {
        let mut counts = FreeBlocks {
            whole: 0,
            reportable: 0,
        };
        for block in 0..self.frames / BLOCK_FRAMES {
            let words = block * BLOCK_WORDS..(block + 1) * BLOCK_WORDS;
            if !self.bitmap[words].iter().all(|&x| x == u64::MAX) {
                continue;
            }
            counts.whole += BLOCK_FRAMES;
            let (w, bit) = (block / BITS, 1 << (block % BITS));
            let touched = self.touched.get(w).is_some_and(|&t| t & bit != 0)
                || self.aged.get(w).is_some_and(|&a| a & bit != 0);
            if touched {
                counts.reportable += BLOCK_FRAMES;
            }
        }
        counts
    }

    /// Notes that frames `[first, last)` were freed.
    #[inline(always)]
    fn touch(&mut self, first: usize, last: usize) {
        for block in first / BLOCK_FRAMES..last.div_ceil(BLOCK_FRAMES) {
            if let Some(word) = self.touched.get_mut(block / BITS) {
                *word |= 1 << (block % BITS);
            }
        }
    }

    /// Frames freed since the last [`take_reportable`](Self::take_reportable),
    /// [`take_aged`](Self::take_aged) or [`settle_aged`](Self::settle_aged).
    pub fn freed_since_report(&self) -> usize {
        self.freed
    }

    /// Takes out of the free frames up to `out.len()` blocks that are free
    /// and were touched since their last report, writing their addresses to
    /// `out`, and returns how many: they are handed out to no one until
    /// [`return_reported`](Self::return_reported) gives them back. Their
    /// touched bits are cleared, and the count of frames freed starts
    /// again.
    pub fn take_reportable(&mut self, out: &mut [u64]) -> usize {
        self.take(out, false)
    }

    /// [`take_reportable`](Self::take_reportable), of the blocks that were
    /// freed before the last [`settle_aged`](Self::settle_aged) and not
    /// since: free over a whole period. A block freed again since is left
    /// out, as memory being reused (design D8 of `park-idle-cells`).
    pub fn take_aged(&mut self, out: &mut [u64]) -> usize {
        self.take(out, true)
    }

    /// Whether a block was freed since its last report or the last
    /// [`settle_aged`](Self::settle_aged).
    pub fn touched_any(&self) -> bool {
        self.touched.iter().any(|&w| w != 0)
    }

    /// Starts a new period of [`take_aged`](Self::take_aged): the blocks
    /// freed since the last one are due at the next, unless freed again.
    /// The count of frames freed starts again.
    pub fn settle_aged(&mut self) {
        self.freed = 0;
        for (a, t) in self.aged.iter_mut().zip(self.touched.iter_mut()) {
            *a |= *t;
            *t = 0;
        }
    }

    fn take(&mut self, out: &mut [u64], aged_only: bool) -> usize {
        self.freed = 0;
        let blocks = self.frames / BLOCK_FRAMES;
        let mut n = 0;
        for w in 0..self.touched.len() {
            let mut bits = match aged_only {
                true => self.aged[w] & !self.touched[w],
                false => self.aged[w] | self.touched[w],
            };
            while bits != 0 && n < out.len() {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let block = w * BITS + bit;
                let words = block * BLOCK_WORDS..(block + 1) * BLOCK_WORDS;
                if block < blocks && self.bitmap[words.clone()].iter().all(|&x| x == u64::MAX) {
                    self.bitmap[words].fill(0);
                    self.free -= BLOCK_FRAMES;
                    self.touched[w] &= !(1 << bit);
                    self.aged[w] &= !(1 << bit);
                    out[n] = (block * BLOCK_FRAMES) as u64 * FRAME_SIZE;
                    n += 1;
                }
            }
        }
        n
    }

    /// Gives back a block [`take_reportable`](Self::take_reportable) took,
    /// free and untouched.
    pub fn return_reported(&mut self, addr: u64) {
        let first = (addr / FRAME_SIZE) as usize;
        assert!(
            first.is_multiple_of(BLOCK_FRAMES) && first + BLOCK_FRAMES <= self.frames,
            "returning block {addr:#x}"
        );
        assert!(
            self.bitmap[first / BITS..first / BITS + BLOCK_WORDS]
                .iter()
                .all(|&x| x == 0),
            "returning block {addr:#x} with free frames"
        );
        self.update_range(first, first + BLOCK_FRAMES, true);
        self.free += BLOCK_FRAMES;
        self.hint = self.hint.min(first);
        self.top = self.top.max((first + BLOCK_FRAMES - 1) / BITS);
    }

    /// Marks the frames fully inside `[start, end)` as free.
    pub fn add_free_region(&mut self, start: u64, end: u64) {
        let first = (align_up(start, FRAME_SIZE) / FRAME_SIZE) as usize;
        let last = ((align_down(end, FRAME_SIZE) / FRAME_SIZE) as usize).min(self.frames);
        let changed = self.update_range(first, last, true);
        self.usable += changed;
        self.free += changed;
        if first < last {
            self.top = self.top.max((last - 1) / BITS);
        }
    }

    /// Marks every frame touching `[start, end)` as permanently in use.
    pub fn reserve(&mut self, start: u64, end: u64) {
        let first = (align_down(start, FRAME_SIZE) / FRAME_SIZE) as usize;
        let last = ((align_up(end, FRAME_SIZE) / FRAME_SIZE) as usize).min(self.frames);
        let changed = self.update_range(first, last, false);
        self.usable -= changed;
        self.free -= changed;
    }

    /// Hands out the frames from the first 2 MiB block that starts at or after
    /// `addr` before those below it, so that where the kernel ends within a
    /// block does not decide where its cells' memory lies in one.
    pub fn start_after(&mut self, addr: u64) {
        self.hint = (align_up(addr, crate::LARGE_PAGE_SIZE) / FRAME_SIZE) as usize;
    }

    /// Allocates one frame and returns its physical address.
    pub fn alloc(&mut self) -> Option<u64> {
        if self.free == 0 {
            return None;
        }
        let start = self.hint.min(self.frames) / BITS;
        let words = self.bitmap.len();
        for i in (start..words).chain(0..start) {
            let word = self.bitmap[i];
            if word != 0 {
                let frame = i * BITS + word.trailing_zeros() as usize;
                if frame < self.frames {
                    self.bitmap[i] = word & (word - 1);
                    self.free -= 1;
                    self.hint = frame + 1;
                    return Some(frame as u64 * FRAME_SIZE);
                }
            }
        }
        None
    }

    /// Allocates the highest free frame. The kernel heap takes its pages
    /// here, so the pages it keeps cluster at the top of memory instead of
    /// splitting the free runs that large allocations need (design D8 of
    /// `add-smp-boot`).
    pub fn alloc_high(&mut self) -> Option<u64> {
        if self.free == 0 {
            return None;
        }
        for i in (0..=self.top.min(self.bitmap.len() - 1)).rev() {
            let mut word = self.bitmap[i];
            // Bits past the last managed frame are never set; skip them anyway.
            while word != 0 {
                let bit = BITS - 1 - word.leading_zeros() as usize;
                let frame = i * BITS + bit;
                if frame < self.frames {
                    self.bitmap[i] &= !(1 << bit);
                    self.free -= 1;
                    self.top = i;
                    return Some(frame as u64 * FRAME_SIZE);
                }
                word &= !(1 << bit);
            }
        }
        None
    }

    /// `count` contiguous frames, the highest run free within the
    /// [`HIGH_WORDS`] bitmap words from the highest free frame down, else as
    /// [`alloc_contiguous`](Self::alloc_contiguous): the kernel heap's runs
    /// beside its pages at the top of memory, not in the 2 MiB blocks cells
    /// free and reports give back. Bounded whatever the memory's size.
    pub fn alloc_contiguous_high(&mut self, count: usize) -> Option<u64> {
        if count == 0 || count > self.free {
            return None;
        }
        // Full words at the top, left by other allocations, are passed
        // once: the next search starts below them, as `alloc_high`'s.
        self.top = self.top.min(self.bitmap.len() - 1);
        while self.top > 0 && self.bitmap[self.top] == 0 {
            self.top -= 1;
        }
        let mut run = 0; // free frames counted down from `end`
        let mut end = 0; // one past the run's highest frame
        for w in (0..=self.top).rev().take(HIGH_WORDS) {
            let word = self.bitmap[w];
            // Free frames at the top of the word continue the run above.
            let top = (!word).leading_zeros() as usize;
            if run == 0 {
                end = (w + 1) * BITS;
            }
            let start = if run + top >= count {
                Some(end - count)
            } else if count <= BITS && run_of(word, count) != 0 {
                // A run within the word: the highest one.
                Some(w * BITS + (BITS - 1 - run_of(word, count).leading_zeros() as usize))
            } else {
                None
            };
            if let Some(start) = start {
                self.update_range(start, start + count, false);
                self.free -= count;
                return Some(start as u64 * FRAME_SIZE);
            }
            if word == u64::MAX {
                run += BITS;
            } else {
                run = word.trailing_ones() as usize;
                end = w * BITS + run;
            }
        }
        self.alloc_contiguous(count)
    }

    /// Allocates `count` physically contiguous frames and returns the address
    /// of the first one. Returns `None` if no free run of that length exists.
    pub fn alloc_contiguous(&mut self, count: usize) -> Option<u64> {
        if count == 1 {
            return self.alloc();
        }
        if count == 0 || count > self.free {
            return None;
        }
        let start = self
            .find_run(self.hint.min(self.frames), self.frames, count)
            .or_else(|| self.find_run(0, (self.hint + count - 1).min(self.frames), count))?;
        self.update_range(start, start + count, false);
        self.free -= count;
        self.hint = start + count;
        Some(start as u64 * FRAME_SIZE)
    }

    /// Allocates 512 contiguous frames aligned to 2 MiB (one large page) and
    /// returns the address of the first. Each candidate block is eight whole
    /// bitmap words, so the search compares words, not bits.
    pub fn alloc_large(&mut self) -> Option<u64> {
        const WORDS: usize = (crate::LARGE_PAGE_SIZE / FRAME_SIZE) as usize / BITS;
        let blocks = self.frames / (WORDS * BITS);
        if blocks == 0 || self.free < WORDS * BITS {
            return None;
        }
        let start = (self.hint / (WORDS * BITS)).min(blocks);
        let block = (start..blocks).chain(0..start).find(|&b| {
            self.bitmap[b * WORDS..(b + 1) * WORDS]
                .iter()
                .all(|&w| w == u64::MAX)
        })?;
        self.bitmap[block * WORDS..(block + 1) * WORDS].fill(0);
        self.free -= WORDS * BITS;
        self.hint = (block + 1) * WORDS * BITS;
        Some((block * WORDS * BITS) as u64 * FRAME_SIZE)
    }

    /// Frees one frame previously returned by [`alloc`](Self::alloc).
    ///
    /// # Panics
    /// If `addr` is unaligned, outside the managed range, or not allocated.
    pub fn free(&mut self, addr: u64) {
        self.free_contiguous(addr, 1);
    }

    /// Frees `count` contiguous frames starting at `addr`.
    ///
    /// # Panics
    /// Same conditions as [`free`](Self::free), for any frame of the run.
    pub fn free_contiguous(&mut self, addr: u64, count: usize) {
        assert!(
            addr.is_multiple_of(FRAME_SIZE),
            "freeing unaligned frame {addr:#x}"
        );
        let first = (addr / FRAME_SIZE) as usize;
        assert!(
            first
                .checked_add(count)
                .is_some_and(|end| end <= self.frames),
            "freeing frame {addr:#x} outside managed memory"
        );
        if count == 1 {
            // Most frees: one bit.
            let (word, bit) = (first / BITS, 1u64 << (first % BITS));
            if self.bitmap[word] & bit != 0 {
                panic!("double free of frame {addr:#x}");
            }
            self.bitmap[word] |= bit;
            let block = first / BLOCK_FRAMES;
            if let Some(word) = self.touched.get_mut(block / BITS) {
                *word |= 1 << (block % BITS);
            }
        } else {
            // A word at a time (change `fast-frame-free`): a 2 MiB page is
            // checked and freed in eight steps, not 512.
            let free =
                words(first, first + count).find_map(|(i, mask)| match self.bitmap[i] & mask {
                    0 => None,
                    hit => Some(i * BITS + hit.trailing_zeros() as usize),
                });
            if let Some(frame) = free {
                panic!("double free of frame {:#x}", frame as u64 * FRAME_SIZE);
            }
            self.update_range(first, first + count, true);
            self.touch(first, first + count);
        }
        self.free += count;
        self.freed += count;
        self.hint = self.hint.min(first);
        self.top = self.top.max((first + count - 1) / BITS);
    }

    /// Returns whether the frame at `addr` is currently in use (or reserved).
    pub fn is_allocated(&self, addr: u64) -> bool {
        let frame = (addr / FRAME_SIZE) as usize;
        frame >= self.frames || !self.is_free(frame)
    }

    /// Number of frames that were made available for allocation.
    pub fn usable_frames(&self) -> usize {
        self.usable
    }

    /// Number of frames currently free.
    pub fn free_frames(&self) -> usize {
        self.free
    }

    /// Sets (`free = true`) or clears the bits of frames `[first, last)`,
    /// a word at a time. Returns how many bits changed.
    fn update_range(&mut self, first: usize, last: usize, free: bool) -> usize {
        let mut changed = 0;
        for (i, mask) in words(first, last) {
            let word = &mut self.bitmap[i];
            let before = *word;
            *word = if free { before | mask } else { before & !mask };
            changed += (before ^ *word).count_ones() as usize;
        }
        changed
    }

    fn find_run(&self, from: usize, to: usize, count: usize) -> Option<usize> {
        let mut frame = from;
        while frame + count <= to {
            if frame.is_multiple_of(BITS) && self.bitmap[frame / BITS] == 0 {
                frame += BITS;
                continue;
            }
            if !self.is_free(frame) {
                frame += 1;
                continue;
            }
            match (frame..frame + count).find(|&f| !self.is_free(f)) {
                None => return Some(frame),
                Some(used) => frame = used + 1,
            }
        }
        None
    }

    fn is_free(&self, frame: usize) -> bool {
        self.bitmap[frame / BITS] & (1 << (frame % BITS)) != 0
    }
}

/// The bitmap words holding frames `[first, last)`, each with the mask of
/// those frames' bits.
fn words(first: usize, last: usize) -> impl Iterator<Item = (usize, u64)> {
    let mut frame = first;
    core::iter::from_fn(move || {
        if frame >= last {
            return None;
        }
        let bit = frame % BITS;
        let n = (BITS - bit).min(last - frame);
        let mask = if n == BITS {
            u64::MAX
        } else {
            ((1u64 << n) - 1) << bit
        };
        let word = frame / BITS;
        frame += n;
        Some((word, mask))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::HashSet;

    const MIB: u64 = 1024 * 1024;

    fn allocator(bitmap: &mut [u64], frames: usize) -> FrameAllocator<'_> {
        FrameAllocator::new(bitmap, frames)
    }

    /// An allocator of 16 MiB (eight blocks), all free from 2 MiB up,
    /// tracking touched blocks.
    fn tracking<'a>(bits: &'a mut [u64], touched: &'a mut [u64]) -> FrameAllocator<'a> {
        let mut fa = allocator(bits, 4096);
        fa.add_free_region(2 * MIB, 16 * MIB);
        fa.track_touched(touched);
        fa
    }

    #[test]
    fn contiguous_high_takes_the_highest_free_run() {
        let mut bits = [0u64; 64];
        let mut fa = allocator(&mut bits, 4000);
        fa.add_free_region(0, 4000 * FRAME_SIZE);
        // Holes: frames 3990..4000 and 3900..3950 free, 3950..3990 in use.
        fa.reserve(3950 * FRAME_SIZE, 3990 * FRAME_SIZE);
        let a = fa.alloc_contiguous_high(10).unwrap();
        assert_eq!(a, 3990 * FRAME_SIZE, "the top run, exactly");
        let b = fa.alloc_contiguous_high(20).unwrap();
        assert_eq!(b, 3930 * FRAME_SIZE, "the next run down, its top");
        let c = fa.alloc_contiguous_high(100).unwrap();
        assert_eq!(c, 3830 * FRAME_SIZE, "across whole words");
        assert!(fa.alloc_contiguous_high(4000).is_none());
        for (at, n) in [(a, 10), (b, 20), (c, 100)] {
            assert!((0..n).all(|i| fa.is_allocated(at + i * FRAME_SIZE)));
        }
        assert_eq!(fa.free_frames(), 4000 - 40 - 130);
    }

    #[test]
    fn contiguous_high_keeps_runs_high_past_its_words() {
        // Runs only, well past the window: each next one is still
        // the highest free, right under the one before.
        let frames = 4 * HIGH_WORDS * BITS;
        let mut bits = std::vec![0u64; frames / BITS];
        let mut fa = allocator(&mut bits, frames);
        fa.add_free_region(0, frames as u64 * FRAME_SIZE);
        let mut next = frames as u64 * FRAME_SIZE;
        for _ in 0..3 * HIGH_WORDS * BITS / 16 {
            next -= 16 * FRAME_SIZE;
            assert_eq!(fa.alloc_contiguous_high(16), Some(next));
        }
    }

    #[test]
    fn contiguous_high_looks_low_past_its_words() {
        // Below the top 128 words, every other frame in use; under them,
        // free memory: a run comes from the bottom, as the low search's.
        let frames = 2 * HIGH_WORDS * BITS;
        let mut bits = std::vec![0u64; frames / BITS];
        let mut fa = allocator(&mut bits, frames);
        fa.add_free_region(0, frames as u64 * FRAME_SIZE);
        for f in (frames / 2..frames).step_by(2) {
            fa.reserve(f as u64 * FRAME_SIZE, (f + 1) as u64 * FRAME_SIZE);
        }
        assert_eq!(fa.alloc_contiguous_high(2), Some(0));
    }

    #[test]
    fn report_takes_freed_blocks_once() {
        let (mut bits, mut touched) = ([0u64; 64], [0u64; 2]);
        let mut fa = tracking(&mut bits, &mut touched);
        let mut out = [0u64; 8];
        assert_eq!(fa.take_reportable(&mut out), 0, "nothing touched yet");
        // Frames in the blocks at 2 and 4 MiB, and a large page at 6 MiB.
        let frames: Vec<u64> = (0..600).map(|_| fa.alloc().unwrap()).collect();
        let large = fa.alloc_large().unwrap();
        assert_eq!(large, 6 * MIB);
        assert_eq!(fa.take_reportable(&mut out), 0, "nothing free again");
        for &f in &frames {
            fa.free(f);
        }
        fa.free_contiguous(large, BLOCK_FRAMES);
        assert_eq!(fa.freed_since_report(), 600 + BLOCK_FRAMES);
        let free = fa.free_frames();
        let n = fa.take_reportable(&mut out);
        assert_eq!(&out[..n], &[2 * MIB, 4 * MIB, 6 * MIB]);
        assert_eq!(
            fa.free_frames(),
            free - 3 * BLOCK_FRAMES,
            "held while reported"
        );
        assert_eq!(fa.freed_since_report(), 0);
        for &b in &out[..n] {
            fa.return_reported(b);
        }
        assert_eq!(fa.free_frames(), free);
        assert_eq!(fa.freed_since_report(), 0, "giving back frees nothing");
        assert_eq!(fa.take_reportable(&mut out), 0, "reported once");
    }

    #[test]
    fn report_skips_blocks_in_use_and_stops_at_room() {
        let (mut bits, mut touched) = ([0u64; 64], [0u64; 2]);
        let mut fa = tracking(&mut bits, &mut touched);
        let kept = fa.alloc().unwrap(); // 2 MiB block stays in use
        let blocks: Vec<u64> = (0..3).map(|_| fa.alloc_large().unwrap()).collect();
        for &b in &blocks {
            fa.free_contiguous(b, BLOCK_FRAMES);
        }
        let mut one = [0u64; 1];
        assert_eq!(fa.take_reportable(&mut one), 1);
        assert_eq!(one[0], blocks[0]);
        let mut out = [0u64; 8];
        let n = fa.take_reportable(&mut out);
        assert_eq!(
            &out[..n],
            &blocks[1..],
            "the others next time, not the used one"
        );
        for &b in one.iter().chain(&out[..n]) {
            fa.return_reported(b);
        }
        // Handed out again, then freed: reportable again.
        let again = fa.alloc_large().unwrap();
        fa.free_contiguous(again, BLOCK_FRAMES);
        assert_eq!(fa.take_reportable(&mut out), 1);
        assert_eq!(out[0], again);
        fa.return_reported(again);
        fa.free(kept);
        assert_eq!(fa.take_reportable(&mut out), 1);
        assert_eq!(out[0], 2 * MIB);
    }

    /// Design D2 of `report-what-stays-free`: a block the host used a
    /// report of before counts as reported again, once handed out and
    /// freed again; the count of whole free blocks leaves out blocks partly
    /// in use and tells reported blocks from those to report.
    #[test]
    fn blocks_reported_again_and_whole_free_blocks_are_counted() {
        let (mut bits, mut touched, mut reported) = ([0u64; 64], [0u64; 2], [0u64; 1]);
        let mut fa = tracking(&mut bits, &mut touched);
        fa.track_reported(&mut reported);
        let free = |fa: &FrameAllocator<'_>| fa.free_blocks();
        // 2 to 16 MiB free: 7 whole blocks, none freed yet.
        let all = free(&fa);
        assert_eq!(
            all,
            FreeBlocks {
                whole: 7 * BLOCK_FRAMES,
                reportable: 0
            }
        );
        let kept = fa.alloc().unwrap(); // the block at 2 MiB, partly in use
        let large = fa.alloc_large().unwrap();
        fa.free_contiguous(large, BLOCK_FRAMES);
        assert_eq!(
            free(&fa),
            FreeBlocks {
                whole: 6 * BLOCK_FRAMES,
                reportable: BLOCK_FRAMES
            },
            "one block partly in use, one to report"
        );
        assert_eq!(fa.free_frames() - free(&fa).whole, BLOCK_FRAMES - 1);
        let mut out = [0u64; 8];
        assert_eq!(fa.take_reportable(&mut out), 1);
        fa.return_reported(out[0]);
        assert!(!fa.note_reported(out[0]), "its first report");
        assert_eq!(free(&fa).reportable, 0, "reported");
        // Handed out and freed again: reported a second time.
        let again = fa.alloc_large().unwrap();
        assert_eq!(again, large);
        fa.free_contiguous(again, BLOCK_FRAMES);
        assert_eq!(fa.take_reportable(&mut out), 1);
        fa.return_reported(out[0]);
        assert!(fa.note_reported(out[0]), "reported again");
        fa.free(kept);
        assert_eq!(free(&fa).whole, 7 * BLOCK_FRAMES);
    }

    /// Design D8 of `park-idle-cells`: the reports made as frames are
    /// freed leave out a block freed again since the last one, which is
    /// being reused, and take one that stayed free over a whole period.
    #[test]
    fn a_block_reused_since_the_last_period_is_not_reported() {
        let (mut bits, mut touched) = ([0u64; 64], [0u64; 2]);
        let mut fa = tracking(&mut bits, &mut touched);
        let mut out = [0u64; 8];
        let (a, b) = (fa.alloc_large().unwrap(), fa.alloc_large().unwrap());
        fa.free_contiguous(a, BLOCK_FRAMES);
        fa.free_contiguous(b, BLOCK_FRAMES);
        assert_eq!(fa.take_aged(&mut out), 0, "both freed in this period");
        assert!(fa.touched_any());
        fa.settle_aged();
        assert_eq!(fa.freed_since_report(), 0, "a period counts afresh");
        assert!(!fa.touched_any(), "nothing freed in the new period");
        // `a` handed out and freed again, as a benchmark's rounds do; `b`
        // left alone.
        assert_eq!(fa.alloc_large(), Some(a));
        fa.free_contiguous(a, BLOCK_FRAMES);
        assert_eq!(fa.freed_since_report(), BLOCK_FRAMES);
        assert_eq!(fa.take_aged(&mut out), 1);
        assert_eq!(out[0], b, "only the block free over the whole period");
        fa.return_reported(b);
        fa.settle_aged();
        assert_eq!(fa.take_aged(&mut out), 1, "`a`, once left alone");
        assert_eq!(out[0], a);
        fa.return_reported(a);
        fa.settle_aged();
        assert_eq!(fa.take_aged(&mut out), 0, "each reported once");
        assert_eq!(fa.take_reportable(&mut out), 0);
        // A report on request takes what was freed in this period too.
        let c = fa.alloc_large().unwrap();
        fa.free_contiguous(c, BLOCK_FRAMES);
        assert_eq!(fa.take_reportable(&mut out), 1);
        assert_eq!(out[0], c);
    }

    #[test]
    fn without_tracking_nothing_is_reported() {
        let mut bits = [0u64; 64];
        let mut fa = allocator(&mut bits, 4096);
        fa.add_free_region(2 * MIB, 16 * MIB);
        let f = fa.alloc_large().unwrap();
        fa.free_contiguous(f, BLOCK_FRAMES);
        assert_eq!(fa.take_reportable(&mut [0; 8]), 0);
    }

    #[test]
    fn only_free_regions_are_allocated() {
        let mut bits = [0u64; 64];
        let mut fa = allocator(&mut bits, 4096); // 16 MiB
        fa.add_free_region(MIB, 2 * MIB);
        fa.add_free_region(4 * MIB, 4 * MIB + 3 * FRAME_SIZE);
        assert_eq!(fa.usable_frames(), 256 + 3);

        let mut seen = HashSet::new();
        while let Some(addr) = fa.alloc() {
            assert_eq!(addr % FRAME_SIZE, 0);
            assert!(
                (MIB..2 * MIB).contains(&addr)
                    || (4 * MIB..4 * MIB + 3 * FRAME_SIZE).contains(&addr)
            );
            assert!(seen.insert(addr), "frame {addr:#x} returned twice");
        }
        assert_eq!(seen.len(), 259);
        assert_eq!(fa.free_frames(), 0);
    }

    #[test]
    fn partial_frames_are_not_usable_and_reservations_round_outward() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.add_free_region(100, 5 * FRAME_SIZE + 10); // frames 1..5
        assert_eq!(fa.usable_frames(), 4);
        fa.reserve(2 * FRAME_SIZE + 1, 3 * FRAME_SIZE + 1); // frames 2 and 3
        assert_eq!(fa.usable_frames(), 2);
        let a = fa.alloc().unwrap();
        let b = fa.alloc().unwrap();
        assert_eq!((a, b), (FRAME_SIZE, 4 * FRAME_SIZE));
        assert_eq!(fa.alloc(), None);
    }

    #[test]
    fn high_frames_come_from_the_top_and_leave_runs_whole() {
        let mut bits = [0u64; 4];
        let mut fa = allocator(&mut bits, 200);
        fa.add_free_region(FRAME_SIZE, 190 * FRAME_SIZE); // frames 1..190
        assert_eq!(fa.alloc_high(), Some(189 * FRAME_SIZE));
        assert_eq!(fa.alloc_high(), Some(188 * FRAME_SIZE));
        let low = fa.alloc().unwrap();
        assert_eq!(low, FRAME_SIZE, "single frames still come from the bottom");
        fa.free(189 * FRAME_SIZE);
        assert_eq!(fa.alloc_high(), Some(189 * FRAME_SIZE), "freed top reused");
        // Everything between stays one run.
        assert_eq!(fa.alloc_contiguous(186), Some(2 * FRAME_SIZE));
        assert_eq!(fa.alloc_high(), None);
        assert_eq!(fa.free_frames(), 0);
    }

    #[test]
    fn freed_frame_is_reused() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.add_free_region(0, 4 * FRAME_SIZE);
        let all: Vec<_> = std::iter::from_fn(|| fa.alloc()).collect();
        assert_eq!(all.len(), 4);
        fa.free(all[2]);
        assert_eq!(fa.alloc(), Some(all[2]));
    }

    #[test]
    fn contiguous_runs() {
        let mut bits = [0u64; 2];
        let mut fa = allocator(&mut bits, 128);
        fa.add_free_region(0, 128 * FRAME_SIZE);
        fa.reserve(3 * FRAME_SIZE, 4 * FRAME_SIZE); // hole at frame 3
        let run = fa.alloc_contiguous(4).unwrap();
        assert_eq!(run, 4 * FRAME_SIZE, "run must skip the hole");
        for i in 0..4 {
            assert!(fa.is_allocated(run + i * FRAME_SIZE));
        }
        assert_eq!(fa.alloc_contiguous(200), None);
        fa.free_contiguous(run, 4);
        assert!(!fa.is_allocated(run));
    }

    #[test]
    fn large_blocks_are_aligned_whole_and_freed_as_runs() {
        let mut bits = [0u64; 64]; // 16 MiB
        let mut fa = allocator(&mut bits, 4096);
        fa.add_free_region(MIB, 7 * MIB); // whole 2 MiB blocks: [2, 4) and [4, 6)
        fa.reserve(4 * MIB + 5 * FRAME_SIZE, 4 * MIB + 6 * FRAME_SIZE);
        let free = fa.free_frames();
        let a = fa.alloc_large().unwrap();
        assert_eq!(a, 2 * MIB, "[4, 6) has a reserved frame");
        assert_eq!(fa.free_frames(), free - 512);
        assert_eq!(fa.alloc_large(), None);
        // Single frames still come from the partial blocks around it.
        let one = fa.alloc().unwrap();
        assert!(!(2 * MIB..4 * MIB).contains(&one));
        fa.free_contiguous(a, 512);
        assert_eq!(fa.alloc_large(), Some(2 * MIB));
    }

    #[test]
    fn search_wraps_around_after_the_hint() {
        let mut bits = [0u64; 4];
        let mut fa = allocator(&mut bits, 200);
        fa.add_free_region(0, 200 * FRAME_SIZE);
        let all: Vec<_> = std::iter::from_fn(|| fa.alloc()).collect();
        assert_eq!(all.len(), 200);
        assert_eq!(
            all[199],
            199 * FRAME_SIZE,
            "frames are handed out in address order"
        );
        // Free one frame far below the hint (which now points past the end).
        fa.free(3 * FRAME_SIZE);
        assert_eq!(fa.alloc(), Some(3 * FRAME_SIZE));
        fa.free(130 * FRAME_SIZE);
        fa.free(131 * FRAME_SIZE);
        assert_eq!(fa.alloc_contiguous(2), Some(130 * FRAME_SIZE));
    }

    #[test]
    fn frames_before_the_first_whole_block_come_last() {
        let mut bits = [0u64; 32]; // 8 MiB
        let mut fa = allocator(&mut bits, 2048);
        fa.add_free_region(MIB, 8 * MIB);
        let kernel_end = 3 * MIB + 5 * FRAME_SIZE;
        fa.reserve(MIB, kernel_end);
        let free = fa.free_frames();
        assert_eq!(free as u64, (8 * MIB - kernel_end) / FRAME_SIZE);
        fa.start_after(kernel_end);
        assert_eq!(fa.free_frames(), free);
        let large = fa.alloc_large();
        assert_eq!(large, Some(4 * MIB), "the block found without it");
        fa.free_contiguous(4 * MIB, 512);

        let all: Vec<_> = std::iter::from_fn(|| fa.alloc()).collect();
        let whole = (4 * MIB..8 * MIB).step_by(FRAME_SIZE as usize);
        let before = (kernel_end..4 * MIB).step_by(FRAME_SIZE as usize);
        assert!(all.iter().copied().eq(whole.chain(before)));
        assert_eq!(fa.free_frames(), 0);
    }

    #[test]
    fn memory_that_ends_before_a_whole_block_is_handed_out() {
        let mut bits = [0u64; 32];
        let mut fa = allocator(&mut bits, 2048);
        // Below the first boundary after the kernel, and frames managed.
        for end in [4 * MIB - FRAME_SIZE, 8 * MIB] {
            fa.add_free_region(3 * MIB, 3 * MIB + 8 * FRAME_SIZE);
            fa.start_after(end);
            assert_eq!(fa.alloc_contiguous(2), Some(3 * MIB));
            fa.start_after(end);
            let rest: Vec<_> = std::iter::from_fn(|| fa.alloc()).collect();
            assert!((2..8).map(|i| 3 * MIB + i * FRAME_SIZE).eq(rest));
            fa.free_contiguous(3 * MIB, 8);
        }
    }

    #[test]
    fn freed_frames_are_reused_before_untouched_ones() {
        let mut bits = [0u64; 8];
        let mut fa = allocator(&mut bits, 512);
        fa.add_free_region(0, 512 * FRAME_SIZE);
        for _ in 0..100 {
            fa.alloc().unwrap();
        }
        fa.free(40 * FRAME_SIZE);
        fa.free(7 * FRAME_SIZE);
        assert_eq!(
            fa.alloc(),
            Some(7 * FRAME_SIZE),
            "the lowest freed frame first"
        );
        assert_eq!(fa.alloc(), Some(40 * FRAME_SIZE));
        assert_eq!(
            fa.alloc(),
            Some(100 * FRAME_SIZE),
            "then frames never handed out"
        );
        fa.free_contiguous(10 * FRAME_SIZE, 3);
        assert_eq!(fa.alloc_contiguous(3), Some(10 * FRAME_SIZE));
    }

    #[test]
    fn contiguous_requests_at_the_edge_of_free_memory() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.add_free_region(10 * FRAME_SIZE, 14 * FRAME_SIZE);
        assert_eq!(fa.alloc_contiguous(5), None, "more than is free");
        assert_eq!(fa.alloc_contiguous(0), None);
        assert_eq!(
            fa.alloc_contiguous(4),
            Some(10 * FRAME_SIZE),
            "exactly what is free"
        );
        assert_eq!(fa.free_frames(), 0);
    }

    #[test]
    fn usable_and_free_counts_follow_regions_and_reservations() {
        let mut bits = [0u64; 2];
        let mut fa = allocator(&mut bits, 128);
        fa.add_free_region(0, 100 * FRAME_SIZE);
        fa.add_free_region(50 * FRAME_SIZE, 120 * FRAME_SIZE); // overlaps
        assert_eq!((fa.usable_frames(), fa.free_frames()), (120, 120));
        fa.reserve(60 * FRAME_SIZE, 70 * FRAME_SIZE);
        assert_eq!((fa.usable_frames(), fa.free_frames()), (110, 110));
        // Free runs are now frames 0..60 and 70..120; 64 fits in neither.
        assert_eq!(fa.alloc_contiguous(64), None);
        assert_eq!(fa.alloc_contiguous(50), Some(0));
        assert_eq!((fa.usable_frames(), fa.free_frames()), (110, 60));
    }

    #[test]
    #[should_panic(expected = "double free of frame 0x1000")]
    fn double_free_panics() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.add_free_region(FRAME_SIZE, 2 * FRAME_SIZE);
        let f = fa.alloc().unwrap();
        fa.free(f);
        fa.free(f);
    }

    #[test]
    #[should_panic(expected = "double free of frame 0x64000")]
    fn double_free_inside_a_run_names_its_lowest_free_frame() {
        let mut bits = [0u64; 4];
        let mut fa = allocator(&mut bits, 256);
        fa.add_free_region(0, 256 * FRAME_SIZE);
        // A run across three bitmap words, frames 60 to 139.
        let run = fa.alloc_contiguous(140).unwrap();
        fa.free(100 * FRAME_SIZE);
        fa.free(130 * FRAME_SIZE);
        fa.free_contiguous(run + 60 * FRAME_SIZE, 80);
    }

    #[test]
    fn runs_across_words_free_every_frame_once() {
        let mut bits = [0u64; 4];
        let mut fa = allocator(&mut bits, 256);
        fa.add_free_region(0, 256 * FRAME_SIZE);
        let run = fa.alloc_contiguous(200).unwrap();
        fa.free_contiguous(run + 3 * FRAME_SIZE, 190);
        assert_eq!(fa.free_frames(), 56 + 190);
        assert!(fa.is_allocated(run + 2 * FRAME_SIZE));
        assert!(!fa.is_allocated(run + 3 * FRAME_SIZE));
        assert!(!fa.is_allocated(run + 192 * FRAME_SIZE));
        assert!(fa.is_allocated(run + 193 * FRAME_SIZE));
    }

    #[test]
    #[should_panic(expected = "unaligned")]
    fn unaligned_free_panics() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.free(123);
    }

    #[test]
    #[should_panic(expected = "outside managed memory")]
    fn out_of_range_free_panics() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.free(64 * FRAME_SIZE);
    }

    #[test]
    fn reserved_frames_are_never_freed_back_into_use() {
        let mut bits = [0u64; 1];
        let mut fa = allocator(&mut bits, 64);
        fa.add_free_region(0, 64 * FRAME_SIZE);
        fa.reserve(0, 16 * FRAME_SIZE);
        let got: Vec<_> = std::iter::from_fn(|| fa.alloc()).collect();
        assert!(got.iter().all(|&a| a >= 16 * FRAME_SIZE));
    }

    #[derive(Debug, Clone)]
    enum Op {
        Alloc(usize),
        High,
        Free(usize),
    }

    proptest! {
        /// Takes of runs and of single frames from the top, and frees, as
        /// a pass over every frame finds them each time (a wrong start
        /// shows only from the second call on).
        #[test]
        fn high_takes_and_frees_match_a_plain_search(
            ops in proptest::collection::vec((0u8..6, 1usize..64, any::<u16>()), 1..400),
        ) {
            // Three windows of memory, so runs pass the window's end.
            let frames = 3 * HIGH_WORDS * BITS;
            let mut used = std::vec![false; frames];
            let mut held: std::vec::Vec<(usize, usize)> = std::vec::Vec::new();
            let mut bits = std::vec![0u64; frames / BITS];
            let mut fa = allocator(&mut bits, frames);
            fa.add_free_region(0, frames as u64 * FRAME_SIZE);
            for (kind, count, pick) in ops {
                if kind == 5 {
                    if !held.is_empty() {
                        let (s, count) = held.swap_remove(pick as usize % held.len());
                        fa.free_contiguous(s as u64 * FRAME_SIZE, count);
                        used[s..s + count].iter_mut().for_each(|u| *u = false);
                    }
                    continue;
                }
                let count = if kind == 4 { 1 } else { count };
                let free_run = |s: usize| s + count <= frames && !used[s..s + count].contains(&true);
                let got = if kind == 4 {
                    // The highest free frame of all.
                    let plain = (0..frames).rev().find(|&s| free_run(s));
                    let got = fa.alloc_high();
                    prop_assert_eq!(got, plain.map(|s| s as u64 * FRAME_SIZE));
                    got
                } else {
                    // The highest run starting in the window's words from
                    // the highest free frame down; else any free run.
                    let top = (0..frames).rev().find(|&f| !used[f]).map(|f| f / BITS);
                    let low = top.map(|t| (t + 1).saturating_sub(HIGH_WORDS) * BITS);
                    let plain = low.and_then(|low| (low..frames).rev().find(|&s| free_run(s)));
                    let got = fa.alloc_contiguous_high(count);
                    match plain {
                        Some(s) => prop_assert_eq!(got, Some(s as u64 * FRAME_SIZE)),
                        None => prop_assert_eq!(
                            got.is_some(),
                            (0..frames).any(&free_run)
                        ),
                    }
                    got
                };
                if let Some(at) = got {
                    let s = (at / FRAME_SIZE) as usize;
                    prop_assert!(free_run(s));
                    used[s..s + count].iter_mut().for_each(|u| *u = true);
                    held.push((s, count));
                }
            }
        }
    }

    proptest! {
        /// The highest free run of `count`, as a pass over every frame
        /// finds it, while memory fits the words it looks at (256 frames
        /// in host tests).
        #[test]
        fn contiguous_high_matches_a_plain_search(
            used in proptest::collection::vec(any::<bool>(), 1..=256),
            count in 1usize..100,
        ) {
            let frames = used.len();
            let mut bits = std::vec![0u64; frames.div_ceil(64)];
            let mut fa = allocator(&mut bits, frames);
            fa.add_free_region(0, frames as u64 * FRAME_SIZE);
            for (f, &u) in used.iter().enumerate() {
                if u {
                    fa.reserve(f as u64 * FRAME_SIZE, (f + 1) as u64 * FRAME_SIZE);
                }
            }
            let plain = (0..=frames.saturating_sub(count))
                .rev()
                .find(|&s| s + count <= frames && !used[s..s + count].contains(&true));
            let got = fa.alloc_contiguous_high(count);
            prop_assert_eq!(got, plain.map(|s| s as u64 * FRAME_SIZE));
            if let Some(at) = got {
                prop_assert!((0..count as u64).all(|i| fa.is_allocated(at + i * FRAME_SIZE)));
            }
        }
    }

    proptest! {
        #[test]
        fn random_sequences_keep_invariants(
            ops in proptest::collection::vec(
                prop_oneof![
                    (1usize..8).prop_map(Op::Alloc),
                    Just(Op::High),
                    (0usize..64).prop_map(Op::Free),
                ],
                1..200,
            ),
            reserved_start in 0u64..64,
            reserved_len in 0u64..16,
        ) {
            let mut bits = [0u64; 4];
            let mut fa = FrameAllocator::new(&mut bits, 256);
            fa.add_free_region(0, 256 * FRAME_SIZE);
            let reserved = reserved_start..reserved_start + reserved_len;
            fa.reserve(reserved.start * FRAME_SIZE, reserved.end * FRAME_SIZE);

            let mut live: Vec<(u64, usize)> = Vec::new();
            let mut owned: HashSet<u64> = HashSet::new();
            for op in ops {
                match op {
                    Op::Alloc(n) => {
                        if let Some(addr) = fa.alloc_contiguous(n) {
                            prop_assert_eq!(addr % FRAME_SIZE, 0);
                            for i in 0..n as u64 {
                                let frame = addr + i * FRAME_SIZE;
                                prop_assert!(!reserved.contains(&(frame / FRAME_SIZE)));
                                prop_assert!(owned.insert(frame), "duplicate frame");
                            }
                            live.push((addr, n));
                        }
                    }
                    Op::High => match fa.alloc_high() {
                        Some(addr) => {
                            prop_assert!(!reserved.contains(&(addr / FRAME_SIZE)));
                            prop_assert!(owned.insert(addr), "duplicate frame");
                            live.push((addr, 1));
                        }
                        None => prop_assert_eq!(fa.free_frames(), 0),
                    },
                    Op::Free(i) if !live.is_empty() => {
                        let (addr, n) = live.swap_remove(i % live.len());
                        fa.free_contiguous(addr, n);
                        for k in 0..n as u64 {
                            owned.remove(&(addr + k * FRAME_SIZE));
                        }
                    }
                    Op::Free(_) => {}
                }
                prop_assert_eq!(fa.free_frames() + owned.len(), fa.usable_frames());
            }
        }
    }
}
