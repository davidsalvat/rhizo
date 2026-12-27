//! Requests sent one after another, as those that write the store's table.

use super::Op;
use crate::{Error, Result};
use alloc::vec;
use alloc::vec::Vec;

/// Requests that go to the disk each once the one before was answered.
#[derive(Debug)]
pub struct Steps {
    ops: vec::IntoIter<Op>,
    begun: bool,
    failed: bool,
}

impl Steps {
    pub fn new(ops: Vec<Op>) -> Self {
        Self {
            ops: ops.into_iter(),
            begun: false,
            failed: false,
        }
    }

    /// The next request, `None` once all of them were done, or `Io` if a
    /// flush failed meanwhile.
    #[expect(clippy::should_implement_trait, reason = "it can fail")]
    pub fn next(&mut self) -> Result<Option<Op>> {
        if self.failed {
            return Err(Error::Io);
        }
        self.begun = true;
        Ok(self.ops.next())
    }

    /// A flush of the disk failed, whoever asked for it: so do these
    /// requests, if they began, as
    /// [`Volume::flush_failed`](crate::Volume::flush_failed) says.
    pub fn flush_failed(&mut self) {
        self.failed |= self.begun;
    }
}
