//! What a save holds while it reads a cell's own pages (design D7 of
//! `speed-up-snapshot-transfers`), and how the cell goes on meanwhile.

#![cfg_attr(
    not(any(feature = "control", feature = "ktest")),
    allow(dead_code, reason = "used by the control kernel and in-kernel tests")
)]

use super::*;
use rhizo_snapshot::outgoing::{Changed, Outgoing};

/// Most bytes of the file that a step reads.
const STEP: usize = 256 << 10;
/// Most pages whose frames a step gives back.
const FREED_PAGES: usize = 4096;

/// The file of a save, and what it holds of the snapshot it is read from.
#[derive(Debug)]
pub struct Saved {
    file: Outgoing,
    /// The snapshot, once it is not the cell's any more: a template's, or of
    /// a cell resumed or killed since. Else the cell has it, suspended.
    own: Option<Snapshot>,
    /// Frames set aside for the pages that the cell, resumed meanwhile,
    /// copies as it writes them.
    aside: u64,
}

impl Saved {
    /// A save of the suspended cell of `snapshot`, which `file` makes the
    /// file of. `None` if memory cannot hold what the cell needs to go on
    /// before the save ends.
    pub fn of_cell(
        snapshot: &mut Snapshot,
        file: impl FnOnce(&mut Snapshot) -> Outgoing,
    ) -> Option<Self> {
        let aside = snapshot.second_takes(&KernelFrames);
        if !image::admit(aside * FRAME_SIZE) {
            return None;
        }
        // Twice: the file's head as well.
        let Some(_room) = hold(2 * beside_files(snapshot)) else {
            memory::RESERVE.release(aside);
            return None;
        };
        Some(Self {
            file: file(snapshot),
            own: None,
            aside,
        })
    }

    /// A save of a template, whose snapshot is the save's. `None` if memory
    /// cannot hold it.
    pub fn of_template(snapshot: Snapshot) -> Option<Self> {
        let _room = hold(beside_files(&snapshot))?;
        Some(Self {
            file: snapshot.outgoing(),
            own: Some(snapshot),
            aside: 0,
        })
    }

    /// The file's bytes, and those that left.
    pub fn len(&self) -> usize {
        self.file.len()
    }

    pub fn sent(&self) -> usize {
        self.file.sent()
    }

    /// Whether the cell still has the snapshot.
    #[cfg(feature = "control")]
    pub fn is_theirs(&self) -> bool {
        self.own.is_none()
    }

    /// The bytes it holds alone, for the host to see.
    pub fn held_bytes(&self) -> u64 {
        self.own.as_ref().map_or(0, Snapshot::held_bytes)
    }

    /// Reads on for the checksum until `until_ns`, a step at least, from
    /// `theirs` while the cell has the snapshot; the checksum once all is
    /// read.
    pub fn sum(&mut self, theirs: Option<&Snapshot>, until_ns: u64) -> Option<u32> {
        let of = self.own.as_ref().or(theirs)?;
        loop {
            let sum = (self.file).sum(of, &DirectMap, crate::arch::mem::crc32c_on, STEP);
            if sum.is_some() || now_ns() >= until_ns {
                return sum;
            }
        }
    }

    /// Gives `take` the next bytes, a step at most.
    pub fn send(
        &mut self,
        theirs: Option<&Snapshot>,
        take: &mut impl FnMut(&[u8]) -> usize,
    ) -> Result<usize, Changed> {
        let of = self.own.as_ref().or(theirs).ok_or(Changed)?;
        let crc = crate::arch::mem::crc32c_on;
        self.file.send(of, &DirectMap, crc, STEP, take)
    }

    /// The cell was resumed from its own snapshot, or ended: the save has
    /// `whole`. What is still set aside was for pages that are the save's
    /// now.
    pub fn keep(&mut self, whole: Snapshot) {
        self.own = Some(whole);
        self.settle();
    }

    /// The resume from `own` was refused: the cell has `whole` again, and the
    /// save sets aside what it did.
    pub fn undo(&mut self, own: Snapshot, whole: &Snapshot) {
        self.aside = whole.second_takes(&KernelFrames);
        // Before the other gives its part back: never less in between.
        memory::RESERVE.hold(self.aside);
        drop(own);
    }

    /// Nothing is read any more, and no cell needs what is set aside.
    pub fn settle(&mut self) {
        memory::RESERVE.release(core::mem::take(&mut self.aside));
    }

    /// Gives back frames of its snapshot, those of the pages below
    /// `*below`, until `until_ns`, a step at least; whether it has none left.
    pub fn free(&mut self, below: &mut usize, until_ns: u64) -> bool {
        let Some(own) = &mut self.own else {
            return true;
        };
        loop {
            *below = own.let_go(*below, FREED_PAGES);
            if *below == 0 || now_ns() >= until_ns {
                return *below == 0;
            }
        }
    }

    /// The pages of its snapshot.
    pub fn pages(&self) -> usize {
        self.own.as_ref().map_or(0, Snapshot::pages)
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.settle();
    }
}

/// Bytes of `snapshot` in the kernel heap but its files.
fn beside_files(snapshot: &Snapshot) -> u64 {
    (snapshot.heap_bytes() - snapshot.files_bytes().len()) as u64
}

impl Host {
    /// Before the cell of `whole`, which `saved` reads, is resumed: the
    /// snapshot it resumes from. Lends the host `whole`, which has the cell's
    /// files, until [`take_lent`](Self::take_lent). Gives `whole` back if
    /// both do not fit: the cell goes on, and the save ends.
    pub fn beside(&mut self, saved: &mut Saved, mut whole: Snapshot) -> Result<Snapshot, Snapshot> {
        let room = hold(beside_files(&whole));
        let own = room.and_then(|_room| whole.second(&mut KernelFrames, saved.aside));
        match own {
            Some(own) => {
                saved.aside = 0;
                self.lent = Some(whole);
                Ok(own)
            }
            None => Err(whole),
        }
    }

    /// The snapshot lent back, after the resume.
    pub fn take_lent(&mut self) -> Option<Snapshot> {
        self.lent.take()
    }
}
