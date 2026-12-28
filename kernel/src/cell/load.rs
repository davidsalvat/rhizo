//! A load's file: taken in pieces as it comes, then read in parts while
//! cells run (design D6 of `speed-up-snapshot-transfers`). The [`Stream`]
//! that brings it holds all of it until it is whole; whatever ends it before
//! that, what it held goes back in parts too.

use super::*;
use crate::arch::mem::{crc32c, crc32c_on};
use rhizo_snapshot::FormatError;
use rhizo_snapshot::bundle::Reader;
use rhizo_snapshot::pieces::{Limits, Pieces, Reading};

/// A piece of a file, and the most of it that a part copies or sums.
const STEP: usize = 256 << 10;
/// The most frames, else pieces, that a part of an end gives back.
const FRAMES: usize = 4096;
const PIECES: usize = 64;

const LIMITS: Limits = Limits {
    machine: user::MACHINE,
    may: changes::hold_next,
    crc: crc32c,
    on: crc32c_on,
    release: release_frame,
    most: STEP,
};

/// The snapshots of a bundle, each with its parent's place among them.
pub type Members = Vec<(Option<u32>, Snapshot)>;

/// What a file held: a cell or a template, or a subtree.
pub enum Loaded {
    File(Snapshot),
    Bundle(Members),
}

/// A file that comes, or that is being read or given back.
pub struct Load {
    size: usize,
    pieces: Pieces,
    /// The CRC-32C of what came but the file's last four bytes.
    sum: u32,
    read: Read,
}

enum Read {
    Coming,
    File(Reading),
    Bundle(Reader),
}

#[cfg_attr(
    not(any(feature = "ktest", feature = "control")),
    allow(dead_code, reason = "used by the control kernel and in-kernel tests")
)]
impl Load {
    /// Room for a file of `size` bytes; `None` if cells may not take it.
    pub fn new(size: u64) -> Option<Self> {
        let _aside = hold(size)?;
        let size = usize::try_from(size).ok()?;
        Some(Self {
            size,
            pieces: Pieces::with_room(size, STEP)?,
            sum: 0,
            read: Read::Coming,
        })
    }

    /// How many bytes are still to come.
    pub(super) fn left(&self) -> usize {
        self.size - self.pieces.len()
    }

    /// Takes `bytes`, no more than are [`left`](Self::left).
    pub(super) fn push(&mut self, mut bytes: &[u8]) {
        let summed = (self.size.saturating_sub(4)).saturating_sub(self.pieces.len());
        self.sum = crc32c_on(self.sum, &bytes[..summed.min(bytes.len())]);
        while !bytes.is_empty() {
            let n = self.pieces.push(bytes);
            debug_assert!(n > 0, "more than was asked for");
            bytes = &bytes[n..];
        }
    }

    /// Reads a part of the file, all of which came; returns whether there is
    /// more to read. `host` has the module a diff is against.
    pub(super) fn part(&mut self, host: &Host) -> Result<bool, Transfer> {
        let _aside = changes::Aside::of_steps();
        let Self {
            size,
            pieces,
            sum,
            read,
        } = self;
        let pages = |reading: &mut Reading, pieces: &mut Pieces| {
            reading.pages(pieces, &LIMITS, &mut DirectMap, &mut KernelFrames)
        };
        match read {
            // What it is, too, is looked at only under a right checksum.
            Read::Coming if !pieces.end_in(*sum) => Err(Transfer::File(FormatError::Checksum)),
            Read::Coming => {
                *read = match pieces.is_bundle() {
                    true => {
                        Read::Bundle(Reader::open(pieces, *sum, &LIMITS).map_err(Transfer::Bundle)?)
                    }
                    false => Read::File(
                        Reading::open(pieces, 0..*size, *sum, &LIMITS).map_err(Transfer::File)?,
                    ),
                };
                Ok(true)
            }
            Read::File(reading) => match reading.is_checked() {
                false => reading
                    .together(pieces, &LIMITS, |digest| host.base(digest))
                    .map(|_| true),
                true => pages(reading, pieces),
            }
            .map_err(Transfer::File),
            Read::Bundle(reader) => reader
                .part(pieces, &LIMITS, pages)
                .map_err(Transfer::Bundle),
        }
    }

    /// What it held, once no part is left; `None` before.
    fn take(&mut self) -> Option<Loaded> {
        match core::mem::replace(&mut self.read, Read::Coming) {
            Read::Coming => None,
            Read::File(reading) => reading.finish().map(Loaded::File),
            Read::Bundle(reader) => reader.finish().map(Loaded::Bundle),
        }
    }

    /// Gives back a part of what it holds; returns whether there is more.
    pub(super) fn let_go(&mut self) -> bool {
        let read = match &mut self.read {
            Read::Coming => false,
            Read::File(reading) => reading.let_go(FRAMES),
            Read::Bundle(reader) => reader.let_go(FRAMES),
        };
        read || self.pieces.let_go(PIECES)
    }
}

#[cfg_attr(
    not(feature = "control"),
    allow(dead_code, reason = "used by the control kernel")
)]
impl transfer::Stream {
    /// What a load that is over held, with its file's size and CRC-32C.
    pub fn loaded(&mut self) -> Option<(Loaded, usize, u32)> {
        let load = self.load()?;
        Some((load.take()?, load.size, load.sum))
    }

    /// Takes back what a load held and nobody wants, to go in parts
    /// ([`Host::part`]).
    pub fn take_back(&mut self, loaded: Loaded) {
        if let Some(load) = self.load() {
            load.read = match loaded {
                Loaded::File(snapshot) => Read::File(snapshot.into()),
                Loaded::Bundle(members) => Read::Bundle(members.into()),
            };
        }
        self.end();
    }
}

#[cfg(feature = "ktest")]
impl Host {
    /// Reads `bytes` as a load's that came, in as many parts as it takes.
    pub fn read_file_of(&mut self, bytes: &[u8]) -> Result<Loaded, Transfer> {
        self.read_all(&mut Stream::holding(bytes).ok_or(Transfer::File(FormatError::NoMemory))?)
    }

    /// Reads all of `stream`, whose bytes came.
    pub fn read_all(&mut self, stream: &mut Stream) -> Result<Loaded, Transfer> {
        loop {
            if let Some(end) = self.part(stream, u64::MAX) {
                return end.map(|()| stream.loaded().expect("whole").0);
            }
        }
    }

    /// The snapshot in `bytes`, read as a load's.
    pub fn read_snapshot(&mut self, bytes: &[u8]) -> Result<Snapshot, FormatError> {
        match self.read_file_of(bytes) {
            Ok(Loaded::File(snapshot)) => Ok(snapshot),
            Err(Transfer::File(e)) => Err(e),
            _ => panic!("a bundle"),
        }
    }

    /// Loads `bytes`, a bundle, read as a load's.
    pub fn load_bundle(
        &mut self,
        bytes: &[u8],
        binds: &mut Binds<'_>,
    ) -> Result<Vec<u32>, rhizo_snapshot::bundle::BundleError> {
        match self.read_file_of(bytes) {
            Ok(Loaded::Bundle(mut members)) => self.load_members(&mut members, binds),
            Err(Transfer::Bundle(e)) => Err(e),
            Err(Transfer::File(e)) => Err(rhizo_snapshot::bundle::BundleError::Bundle(e)),
            _ => panic!("no bundle"),
        }
    }
}
