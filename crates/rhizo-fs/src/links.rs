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

/// The links followed so far for one path.
#[derive(Default)]
struct Followed {
    links: usize,
    bytes: usize,
}

/// Where a link leads out of a volume.
enum Out {
    /// To where the path, which now begins with its target, names.
    Absolute,
    /// Up from the volume's root, with the path from this byte on left.
    Above(usize),
}

impl Tables {
    /// `path` with the links on it replaced by their targets, the one its
    /// last name is only if `last`: what is left names no link up to where
    /// it goes on in a live view, whose volume does the same with its own
    /// under one hold of its lock. A path that leads nowhere is left as it
    /// is from there on, for the operation to refuse.
    ///
    /// An absolute link of a view fails (`CrossDevice`), and `..` in one
    /// stays at the view's root. The links of a directory the cell itself
    /// shares lead where they did before, until another cell can write
    /// there ([`Volume::written`]): then those that leave it fail.
    #[inline]
    pub(super) fn plain<'p>(
        &self,
        dirfd: Option<Fd>,
        path: &'p [u8],
        last: bool,
    ) -> Result<Cow<'p, [u8]>> {
        match self.has_links() {
            true => self.follow(dirfd, path, last),
            false => Ok(Cow::Borrowed(path)),
        }
    }

    /// Whether a path may lead through a link that is the cell's.
    #[inline]
    pub(super) fn has_links(&self) -> bool {
        self.targets != 0 || self.shares && self.views().is_some_and(|v| v.shares_links())
    }

    #[inline(never)]
    pub(super) fn follow<'p>(
        &self,
        dirfd: Option<Fd>,
        path: &'p [u8],
        last: bool,
    ) -> Result<Cow<'p, [u8]>> {
        let mut done = Followed::default();
        let mut path = Cow::Borrowed(path);
        loop {
            // The walk ends at a live view's mount point, which holds no
            // name here.
            (path, _) = self.walk(dirfd, path, last, false, &mut done)?;
            let Route::View { mount, base, rest } = self.route(dirfd, &path)? else {
                return Ok(path);
            };
            let live = self.live(mount);
            if !live.owner || !live.volume.linked() {
                return Ok(path);
            }
            let whole = Cow::Borrowed(rest);
            let (rest, out) = live
                .volume
                .read(|t| t.walk(base, whole, last, true, &mut done))?;
            path = match out {
                None => return Ok(path),
                // Seen after the link: whoever made it, made this so before.
                Some(_) if live.volume.written() => return Err(Error::CrossDevice),
                Some(Out::Absolute) => Cow::Owned(rest.into_owned()),
                Some(Out::Above(at)) => {
                    let at_mount = self.views().expect("routed").mount(mount).at;
                    let Node::Dir { parent, .. } = self.inode(at_mount).node else {
                        unreachable!("a mount point is a directory");
                    };
                    Cow::Owned([&self.path_of(parent)?, &b"/"[..], &rest[at..]].concat())
                }
            };
        }
    }

    /// `path` with the links of these tables replaced, and where it leaves
    /// them, if it does and `own`: for the cell whose volume they are.
    fn walk<'p>(
        &self,
        dirfd: Option<Fd>,
        mut path: Cow<'p, [u8]>,
        last: bool,
        own: bool,
        done: &mut Followed,
    ) -> Result<(Cow<'p, [u8]>, Option<Out>)> {
        let Ok(mut dir) = self.base(dirfd, &path) else {
            return Ok((path, None));
        };
        // The bytes before `given` are of targets.
        let (mut at, mut given) = (0, 0);
        loop {
            let slashes = path[at..].iter().take_while(|&&b| b == b'/').count();
            let start = at + slashes;
            let name = path[start..].iter().take_while(|&&b| b != b'/').count();
            let end = start + name;
            if name == 0 {
                return Ok((path, None));
            }
            let Some(target) = self.link_in(dir, &path[start..end]) else {
                if own && dir == ROOT && start < given && path[start..end] == *b".." {
                    return Ok((path, Some(Out::Above(end))));
                }
                let Ok(next) = self.step(dir, &path[start..end]) else {
                    return Ok((path, None));
                };
                (dir, at) = (next, end);
                continue;
            };
            if !last && path[end..].iter().all(|&b| b == b'/') {
                return Ok((path, None));
            }
            done.links += 1;
            done.bytes += target.len();
            if done.links > LINKS_MAX {
                return Err(Error::Loop);
            }
            if done.bytes > FOLLOWED_MAX {
                return Err(Error::NameTooLong);
            }
            let absolute = target[0] == b'/';
            // Only a volume's tables have `opened`.
            let of_view = absolute && (self.opened.is_some() || self.snapshot_of(dir).is_some());
            (dir, at) = if absolute { (ROOT, 0) } else { (dir, start) };
            given = at + target.len() + given.saturating_sub(end);
            path = Cow::Owned([&path[..at], target, &path[end..]].concat());
            match of_view {
                true if own => return Ok((path, Some(Out::Absolute))),
                true => return Err(Error::CrossDevice),
                false => {}
            }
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

    /// The target of the link `path`. An empty path is `dirfd` itself, a link
    /// opened with [`O_PATH_FLAG`].
    pub fn readlink(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Vec<u8>> {
        if let (Some(fd), []) = (dirfd, path) {
            return match self.desc(fd)?.target {
                Target::Inode(ino) => self.target(ino).ok_or(Error::NotFound),
                Target::View(_) | Target::Revoked => {
                    let file = self.through(fd)?.ok_or(Error::Io)?;
                    file.read(|t, fd| t.readlink(Some(fd), b""))
                }
                _ => Err(Error::NotFound),
            };
        }
        let path = &*self.plain(dirfd, path, path.ends_with(b"/"))?;
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.read_volume(mount, |t| t.readlink(base, rest));
        }
        let ino = self.lookup(dirfd, path)?;
        self.target(ino).ok_or(Error::Invalid)
    }

    fn target(&self, ino: Ino) -> Option<Vec<u8>> {
        match &self.inode(ino).node {
            Node::Link(target) => Some(target.to_vec()),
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
            self.in_volume(mount, true, grow, |t| t.symlink(target, base, rest))?;
            self.live(mount).volume.set_linked();
            return Ok(());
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

impl OpenFlags {
    /// Whether an open of `path` follows a link its last name is: not one
    /// that must make the file, nor one that is to fail (`IsDir`) as it would
    /// make a directory, nor one asked not to. A slash after the name asks for
    /// what the link leads to.
    pub(super) fn follow(self, path: &[u8]) -> bool {
        match path.ends_with(b"/") {
            true => !self.create,
            false => !(self.nofollow || self.create && self.exclusive),
        }
    }
}

/// Bytes the target of `node` takes, if it is a link.
pub(super) fn target_of(node: &Node) -> u64 {
    match node {
        Node::Link(target) => target.len() as u64,
        _ => 0,
    }
}
