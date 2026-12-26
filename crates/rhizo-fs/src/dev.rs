//! `/dev` (change `add-device-files`): the kernel's directory of device
//! files, in every cell and never in a volume. It takes nothing of a cell's
//! tables: its inodes have numbers no table reaches, so a snapshot holds
//! them only where a descriptor or the working directory is on one.

use super::*;

/// A device file: a stream of bytes with no end and no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    /// Reads nothing and drops what is written.
    Null,
    /// Reads zeros and drops what is written.
    Zero,
    /// Reads zeros and has no room for a byte.
    Full,
    /// Reads random bytes, of `/dev/random` or `/dev/urandom` (the same).
    Random { urandom: bool },
}

impl Device {
    /// Its minor number; the major is 1, as for all of them on Linux.
    pub fn minor(self) -> u32 {
        match self {
            Device::Null => 3,
            Device::Zero => 5,
            Device::Full => 7,
            Device::Random { urandom: false } => 8,
            Device::Random { urandom: true } => 9,
        }
    }
}

/// The number of `/dev`; its files have the next ones. Past what any table
/// holds (`INODES_MAX`).
pub(crate) const DEV: Ino = u32::MAX - 15;

/// What `/dev` holds, in the order of the names.
const FILES: [(&[u8], Ino); 5] = [
    (b"full", DEV + 1),
    (b"null", DEV + 2),
    (b"random", DEV + 3),
    (b"urandom", DEV + 4),
    (b"zero", DEV + 5),
];

const fn file(device: Device) -> Inode {
    Inode {
        links: 1,
        node: Node::Device(device),
    }
}

/// `/dev` and its files, by number from [`DEV`]. The directory's entries
/// are [`FILES`].
static INODES: [Inode; 6] = [
    Inode {
        links: 1,
        node: Node::Dir {
            entries: BTreeMap::new(),
            parent: ROOT,
        },
    },
    file(Device::Full),
    file(Device::Null),
    file(Device::Random { urandom: false }),
    file(Device::Random { urandom: true }),
    file(Device::Zero),
];

/// The inode `ino`, which no table holds; `None` for no number of `/dev`.
#[cold]
pub(crate) fn inode(ino: Ino) -> Option<&'static Inode> {
    INODES.get(ino.checked_sub(DEV)? as usize)
}

impl Tables {
    /// What the kernel adds to the names of directory `dir`: `/dev` in the
    /// root, and its files in `/dev`. A cell saved before there was one, with
    /// a `/dev` of its own, keeps that.
    pub(crate) fn kernel_names(&self, dir: Ino) -> &'static [(&'static [u8], Ino)] {
        match &self.inode(dir).node {
            _ if dir == DEV => &FILES,
            Node::Dir { entries, .. }
                if dir == ROOT && self.opened.is_none() && !entries.contains_key(&b"dev"[..]) =>
            {
                &[(b"dev", DEV)]
            }
            _ => &[],
        }
    }

    /// The inode `name` names in directory `dir`, whose own are `entries`.
    #[inline]
    pub(crate) fn named(&self, dir: Ino, entries: &Entries, name: &[u8]) -> Option<Ino> {
        match entries.get(name) {
            Some(&ino) => Some(ino),
            None if dir == ROOT || dir == DEV => self.kernel_named(dir, name),
            None => None,
        }
    }

    #[inline(never)]
    fn kernel_named(&self, dir: Ino, name: &[u8]) -> Option<Ino> {
        let names = self.kernel_names(dir);
        names.iter().find(|n| n.0 == name).map(|n| n.1)
    }
}
