//! Snapshot files read in parts once they came whole (design D6 of
//! `speed-up-snapshot-transfers`): their pages move into frames while cells
//! run, and what they hold is in no table until the load that asked ends.

use super::*;
use rhizo_snapshot::FormatError;
use rhizo_snapshot::bundle::{self, BundleError, Reader, Sums};

/// About how many bytes one step copies (a 2 MiB page goes whole): in a VM
/// just booted, whose host has not backed the frames yet, a MiB took 3 ms.
const PART: usize = 256 << 10;

const SUMS: Sums = Sums {
    whole: crate::arch::mem::crc32c,
    on: crate::arch::mem::crc32c_on,
};

/// What a file held.
#[derive(Debug)]
pub enum File {
    Cell(Snapshot),
    /// A bundle's members, each with the index of its parent.
    Tree(Vec<(Option<u32>, Snapshot)>),
}

/// Why a file is not loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    Cell(FormatError),
    Tree(BundleError),
}

/// A file being read.
#[derive(Debug)]
pub enum Reading {
    /// Its snapshot, and the next of its pages to move.
    Cell(Snapshot, usize),
    Tree(Vec<u8>, Reader),
}

/// How far [`Reading::on`] came.
#[derive(Debug)]
pub enum Read {
    Part(Reading),
    Whole(File),
}

impl Host {
    /// Starts reading `bytes`, a file whose checksum is `sum` (of all but
    /// its last four bytes, taken as they came). Nothing in it is looked at
    /// unless that is the one it ends in.
    pub fn start_reading(&self, bytes: Vec<u8>, sum: u32) -> Result<Reading, Unread> {
        if bytes.last_chunk() != Some(&sum.to_le_bytes()) {
            return Err(Unread::Cell(FormatError::Checksum));
        }
        if bytes.starts_with(bundle::MAGIC) {
            let reader = open_bundle(&bytes, sum).map_err(Unread::Tree)?;
            return Ok(Reading::Tree(bytes, reader));
        }
        let snapshot = self.read_summed(bytes, Some(sum));
        Ok(Reading::Cell(snapshot.map_err(Unread::Cell)?, 0))
    }
}

impl Reading {
    /// Reads on until `until_ns` passes (one step at least): itself
    /// again while there is more, else what the file held.
    pub fn on(mut self, until_ns: u64) -> Result<Read, Unread> {
        loop {
            let more = match &mut self {
                Reading::Cell(snapshot, next) => into_frames(snapshot, next),
                Reading::Tree(bytes, reader) => bundle_part(bytes, reader).map_err(Unread::Tree)?,
            };
            if !more {
                break;
            }
            if now_ns() >= until_ns {
                return Ok(Read::Part(self));
            }
        }
        Ok(Read::Whole(match self {
            Reading::Cell(snapshot, _) => File::Cell(snapshot),
            Reading::Tree(_, reader) => File::Tree(reader.finish().map_err(Unread::Tree)?),
        }))
    }
}

/// The members of `bytes`, a bundle, read whole.
#[cfg(feature = "ktest")]
pub(super) fn read_bundle(bytes: &[u8]) -> Result<Vec<(Option<u32>, Snapshot)>, BundleError> {
    let end = bytes.len().saturating_sub(4);
    let mut reader = open_bundle(bytes, crate::arch::mem::crc32c(&bytes[..end]))?;
    while bundle_part(bytes, &mut reader)? {}
    reader.finish()
}

/// A bundle's members are copied out of it, and each one's files once more
/// as they are checked: refused `NoMemory` when that does not fit.
fn open_bundle(bytes: &[u8], sum: u32) -> Result<Reader, BundleError> {
    let reader = Reader::open(bytes, sum, user::MACHINE)?;
    match cells_may_take(bundle::decode_room(bytes)) {
        true => Ok(reader),
        false => Err(BundleError::Bundle(FormatError::NoMemory)),
    }
}

fn bundle_part(bytes: &[u8], reader: &mut Reader) -> Result<bool, BundleError> {
    reader.part(bytes, PART, SUMS, release_frame, &mut into_frames)
}

/// Moves the next pages of `snapshot` into frames cells may take, or all
/// back once they may not ([`Snapshot::into_frames`]).
fn into_frames(snapshot: &mut Snapshot, next: &mut usize) -> bool {
    let fits = cells_may_take(LARGE_PAGE_SIZE.max(PART as u64));
    let mut frames = KernelFrames;
    let frames = fits.then_some(&mut frames);
    snapshot.into_frames(next, PART as u64, &mut DirectMap, frames)
}
