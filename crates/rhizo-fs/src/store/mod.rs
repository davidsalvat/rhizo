//! Volumes: trees of files on a disk (change `add-volumes`).
//!
//! A volume on disk is a live view's [`Volume`](crate::Volume) whose names
//! and block maps are in memory and whose file data goes through a cache
//! ([`cache`]). What cells change gathers in memory and reaches the disk as
//! commits, each whole or absent after a power loss ([`commit`]).
//! [`attach`] reads a volume, and makes and removes them; [`format`] is
//! what is on disk.
//!
//! Nothing here touches a device or reads a clock. A volume lists the
//! [`Request`]s it wants, is given their results, and is told the time;
//! the CRC-32C is the caller's function. A call that needs the disk fails
//! with [`Error::Wait`](crate::Error::Wait), having changed nothing, and is
//! made again later.

mod again;
pub mod attach;
pub(crate) mod cache;
pub(crate) mod commit;
pub mod format;
mod steps;
mod turns;

pub use commit::Growth;
pub use steps::Steps;
pub use turns::Turns;

use crate::{BLOCK, Block};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A block shared between the cache and requests, its data apart from the
/// count, so that it fills exactly one page of the kernel heap.
pub(crate) type Shared = Arc<Box<Block>>;

/// Most blocks in one request.
pub const REQUEST_MAX: usize = 16;

/// What the disk is asked to do. Blocks are numbered from its start.
#[derive(Debug, Clone)]
pub enum Op {
    Read {
        at: u64,
        blocks: usize,
    },
    Write {
        at: u64,
        data: Vec<Data>,
    },
    /// Makes the writes that finished before durable.
    Flush,
}

/// A block to write; it does not change while a request holds it.
#[derive(Debug, Clone)]
pub struct Data(pub(crate) Shared);

impl core::ops::Deref for Data {
    type Target = [u8; BLOCK];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// A request of an attached volume; its result goes to
/// [`Volume::done`](crate::Volume::done) under the same tag.
#[derive(Debug, Clone)]
pub struct Request {
    pub tag: u32,
    pub op: Op,
}

#[cfg(test)]
mod tests;
