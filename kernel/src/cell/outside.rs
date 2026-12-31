//! A running cell's own files as the host reads them (design D8 of
//! `add-web-chat`): a part at a time, each with its room taken first and
//! read in one hold of the cell's files. Nothing in the cell changes.

use super::*;
use rhizo_control::part::{self, NAME_COST};
use rhizo_control::{Body, Error, FileInfo, FileKind, MAX_READ};
use rhizo_fs::{Files, Found, Tables};

/// Least room a part takes: what the longest name needs.
const LEAST: usize = NAME_COST + rhizo_fs::NAME_MAX;

/// Why there is no part.
type Refused = (Error, &'static str);
const SHORT: Refused = (Error::NoMemory, "no memory to read it into");

impl Host {
    /// The names of directory `path` of live cell `id` after `after`, as
    /// many as a part holds: a [`Body::Files`].
    pub fn names_of(&mut self, id: u32, path: &[u8], after: &[u8]) -> Result<Body, Refused> {
        let mut left = part::room(part::PART_BYTES, LEAST).ok_or(SHORT)?;
        let mut rows = Vec::new();
        rows.try_reserve_exact(left / NAME_COST)
            .map_err(|_| SHORT)?;
        let mut more = false;
        self.look(id, |t| {
            t.own_names(path, after, |name, found| {
                let cost = NAME_COST + name.len();
                more = cost > left;
                if !more {
                    left -= cost;
                    rows.push(FileInfo {
                        name: name.to_vec(),
                        kind: match found {
                            Found::File(size) => FileKind::File(size),
                            Found::Dir => FileKind::Dir,
                            Found::Link => FileKind::Link,
                            Found::Other => FileKind::Other,
                            Found::Mount => FileKind::Mount,
                        },
                    });
                }
                !more
            })
        })?;
        Ok(Body::Files { rows, more })
    }

    /// At most `len` bytes from `at` on of regular file `path` of live cell
    /// `id`, as many as a part holds: a [`Body::File`].
    pub fn bytes_of(&mut self, id: u32, path: &[u8], at: u64, len: usize) -> Result<Body, Refused> {
        let len = len.min(MAX_READ);
        let len = part::room(len, len.min(LEAST)).ok_or(SHORT)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| SHORT)?;
        let size = self.look(id, |t| t.own_read(path, at, &mut data))?;
        // The room can be a little more than was asked for.
        data.truncate(len);
        Ok(Body::File { size, data })
    }

    fn look<T>(
        &mut self,
        id: u32,
        piece: impl FnOnce(&Tables) -> rhizo_fs::Result<T>,
    ) -> Result<T, Refused> {
        use rhizo_fs::Error as E;
        let read = self.with_live(id, |l| Files::look(&mut l.fs, piece));
        let read = read.ok_or((Error::NotRunning, "the cell ended"))?;
        read.map_err(|why| {
            let why = match why {
                E::NotFound => "no such file",
                E::NotDir => "not a directory",
                E::IsDir => "a directory",
                E::Loop => "a link, which is not followed",
                E::CrossDevice => "not the cell's own: a view, a volume or the kernel's",
                E::NoDevice => "not a regular file",
                E::Invalid => "it needs a path from `/`, without `.` and `..`",
                E::NameTooLong => "the path is too long",
                _ => "it cannot be read",
            };
            (Error::Failed, why)
        })
    }
}
