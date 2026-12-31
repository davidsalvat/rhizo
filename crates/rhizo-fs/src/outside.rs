//! A cell's own files as the host reads them (design D8 of `add-web-chat`):
//! by absolute path, following no link, opening nothing and changing
//! nothing. What is not the cell's own is named and not entered: the views
//! of others' files, the volumes, `/run/rhizo` and `/dev`.

use super::*;

/// What a name of a cell's directory is to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// A regular file of so many bytes.
    File(u64),
    Dir,
    /// A symbolic link.
    Link,
    /// Neither: a socket's name.
    Other,
    /// Not the cell's own: a view, a volume, or a directory the kernel keeps.
    Mount,
}

impl Tables {
    /// The names of directory `path` after `after` in their order, or from
    /// the first when it is empty, handed to `emit` with what they are until
    /// it returns `false`.
    pub fn own_names(
        &self,
        path: &[u8],
        after: &[u8],
        mut emit: impl FnMut(&[u8], Found) -> bool,
    ) -> Result<()> {
        let Node::Dir { entries, .. } = &self.inode(self.own_ino(path)?).node else {
            return Err(Error::NotDir);
        };
        let rest = entries.range::<[u8], _>((Bound::Excluded(after), Bound::Unbounded));
        for (name, &ino) in rest {
            if !emit(name, self.own_kind(ino)) {
                break;
            }
        }
        Ok(())
    }

    /// The size of regular file `path`, and its bytes from `at` on: as many
    /// as there are and `out` takes without growing.
    pub fn own_read(&self, path: &[u8], at: u64, out: &mut Vec<u8>) -> Result<u64> {
        let file = match &self.inode(self.own_ino(path)?).node {
            Node::File(file) => file,
            Node::Dir { .. } => return Err(Error::IsDir),
            Node::Link(_) => return Err(Error::Loop),
            _ => return Err(Error::NoDevice),
        };
        let mut from = at;
        loop {
            let room = out.capacity() - out.len();
            let taken = file.read_with(from, room, |bytes| {
                out.extend_from_slice(bytes);
                true
            });
            match taken {
                Some(n) if n > 0 => from += n as u64,
                _ => return Ok(file.size),
            }
        }
    }

    /// The inode `path` names among the cell's own.
    fn own_ino(&self, path: &[u8]) -> Result<Ino> {
        if path.first() != Some(&b'/') {
            return Err(Error::Invalid);
        }
        if path.len() >= PATH_MAX {
            return Err(Error::NameTooLong);
        }
        let mut at = ROOT;
        for name in path.split(|&b| b == b'/').filter(|n| !n.is_empty()) {
            let entries = match &self.inode(at).node {
                Node::Dir { entries, .. } => entries,
                Node::Link(_) => return Err(Error::Loop),
                _ => return Err(Error::NotDir),
            };
            at = match name {
                b"." | b".." => return Err(Error::Invalid),
                _ => *entries.get(name).ok_or(Error::NotFound)?,
            };
            if self.own_kind(at) == Found::Mount {
                return Err(Error::CrossDevice);
            }
        }
        Ok(at)
    }

    fn own_kind(&self, ino: Ino) -> Found {
        match &self.inode(ino).node {
            Node::Dir { .. } if self.mount_root(ino) || self.kept_dir(ino) => Found::Mount,
            Node::Dir { .. } => Found::Dir,
            Node::File(file) => Found::File(file.size),
            Node::Link(_) => Found::Link,
            Node::Socket(_) => Found::Other,
            Node::Stored(_) | Node::Kept(_) | Node::Device(_) => Found::Mount,
        }
    }
}
