//! Symbolic links: making them, and following them in a path (design D2 of
//! `add-images`).

use super::*;
use alloc::borrow::Cow;

/// Most links followed for one path (`ELOOP` past them), as on Linux.
const LINKS_MAX: usize = 40;
/// Longest target of a link.
pub const TARGET_MAX: usize = 4095;
/// Most bytes of targets followed for one path (`ENAMETOOLONG` past them):
/// bounds how long one path can take, and what it allocates.
const FOLLOWED_MAX: usize = 4 * (TARGET_MAX + 1);

impl Tables {
    /// `path` with the links on it replaced by their targets, the one its
    /// last name is only if `last`: what is left names no link up to where
    /// it goes on in a live view, whose volume does the same with its own
    /// under one hold of its lock. A path that leads nowhere is left as it
    /// is from there on, for the operation to refuse. An absolute link of a
    /// view fails (`CrossDevice`), and `..` in one stays at the view's root.
    #[inline]
    pub(super) fn plain<'p>(
        &self,
        dirfd: Option<Fd>,
        path: &'p [u8],
        last: bool,
    ) -> Result<Cow<'p, [u8]>> {
        match self.targets {
            0 => Ok(Cow::Borrowed(path)),
            _ => self.follow(dirfd, path, last),
        }
    }

    #[inline(never)]
    fn follow<'p>(&self, dirfd: Option<Fd>, path: &'p [u8], last: bool) -> Result<Cow<'p, [u8]>> {
        let mut path = Cow::Borrowed(path);
        // A live view is its mount point here, which holds no name: the walk
        // ends there, and so it does if the working directory is in one.
        let Ok(mut dir) = self.base(dirfd, &path) else {
            return Ok(path);
        };
        let (mut at, mut links, mut followed) = (0, 0, 0);
        loop {
            let slashes = path[at..].iter().take_while(|&&b| b == b'/').count();
            let start = at + slashes;
            let name = path[start..].iter().take_while(|&&b| b != b'/').count();
            let end = start + name;
            if name == 0 {
                return Ok(path);
            }
            let Some(target) = self.link_in(dir, &path[start..end]) else {
                let Ok(next) = self.step(dir, &path[start..end]) else {
                    return Ok(path);
                };
                (dir, at) = (next, end);
                continue;
            };
            if !last && path[end..].iter().all(|&b| b == b'/') {
                return Ok(path);
            }
            links += 1;
            followed += target.len();
            if links > LINKS_MAX {
                return Err(Error::Loop);
            }
            if followed > FOLLOWED_MAX {
                return Err(Error::NameTooLong);
            }
            let absolute = target[0] == b'/';
            // Only a volume's tables have `opened`.
            if absolute && (self.opened.is_some() || self.snapshot_of(dir).is_some()) {
                return Err(Error::CrossDevice);
            }
            (dir, at) = if absolute { (ROOT, 0) } else { (dir, start) };
            path = Cow::Owned([&path[..at], target, &path[end..]].concat());
        }
    }

    /// The target of the link `name` in directory `dir`, if it is one.
    fn link_in(&self, dir: Ino, name: &[u8]) -> Option<&[u8]> {
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return None;
        };
        match &self.inode(self.named(dir, entries, name)?).node {
            Node::Link(target) => Some(target),
            _ => None,
        }
    }

    /// Makes `path` a link to `target`, which need not exist. A volume on
    /// disk holds none (`Perm`).
    pub fn symlink(&mut self, target: &[u8], dirfd: Option<Fd>, path: &[u8]) -> Result<()> {
        match target {
            [] => return Err(Error::NotFound),
            t if t.len() > TARGET_MAX => return Err(Error::NameTooLong),
            t if t.contains(&0) => return Err(Error::Invalid),
            _ => {}
        }
        let path = &*self.plain(dirfd, path, false)?;
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            let grow = NAME_COST + target.len() as u64;
            return self.in_volume(mount, true, grow, |t| t.symlink(target, base, rest));
        }
        if self.disk().is_some() {
            return Err(Error::Perm);
        }
        let (dir, name) = self.parent_of(dirfd, path)?;
        let name = name.ok_or(Error::Exists)?;
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        if self.named(dir, entries, name).is_some() {
            return Err(Error::Exists);
        }
        if path.ends_with(b"/") {
            return Err(Error::NotFound);
        }
        if self.kept_dir(dir) || self.snapshot_of(dir).is_some() {
            return Err(Error::ReadOnly);
        }
        self.may_change(&[dir])?;
        let ino = self.alloc_inode(Inode {
            links: 1,
            node: Node::Link(target.into()),
        })?;
        self.targets += target.len() as u64;
        self.link(dir, name, ino);
        Ok(())
    }
}

/// Bytes the target of `node` takes, if it is a link.
pub(super) fn target_of(node: &Node) -> u64 {
    match node {
        Node::Link(target) => target.len() as u64,
        _ => 0,
    }
}
