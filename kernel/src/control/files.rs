//! `files` and `read-file`: a running cell's own files, read by the host
//! (design D8 of `add-web-chat`).

use super::*;

impl Server {
    pub(super) fn files(&mut self, cell: u32, path: &[u8], after: &[u8]) -> Outcome {
        let cell = self.read_of(cell)?;
        let names = self.host.names_of(cell, path, after);
        names.map_err(|(error, why)| (error, String::from(why)))
    }

    pub(super) fn read_file(&mut self, cell: u32, path: &[u8], at: u64, len: u32) -> Outcome {
        let cell = self.read_of(cell)?;
        let bytes = self.host.bytes_of(cell, path, at, len as usize);
        bytes.map_err(|(error, why)| (error, String::from(why)))
    }

    /// The kernel's number of running cell `cell`, whose files are about to
    /// be read, with that on record.
    fn read_of(&mut self, cell: u32) -> Result<u32, (Error, String)> {
        let cell = self.live(cell)?;
        let by = match self.scope {
            Some(root) => format!("the host read files, scoped to cell {root}"),
            None => String::from("the host read files"),
        };
        audit::record(Kind::Read, cell, 0, by.as_bytes());
        Ok(cell)
    }
}
