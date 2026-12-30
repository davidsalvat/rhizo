//! The tree of names: paths, opens, directories, links and renames.

use super::*;

impl Tables {
    /// Names `ino` `name` in directory `dir`.
    pub(super) fn link(&mut self, dir: Ino, name: &[u8], ino: Ino) {
        if let Node::Dir { entries, .. } = &mut self.inode_mut(dir).node {
            entries.insert(name.into(), ino);
            self.names += NAME_COST + name.len() as u64;
            if let Some(disk) = self.disk_mut() {
                disk.renamed(dir, name, None, Some(ino));
            }
        }
    }

    /// Removes the name `name` from directory `dir`.
    pub(super) fn unlink_name(&mut self, dir: Ino, name: &[u8]) {
        if let Node::Dir { entries, .. } = &mut self.inode_mut(dir).node
            && let Some(ino) = entries.remove(name)
        {
            self.names -= NAME_COST + name.len() as u64;
            if let Some(disk) = self.disk_mut() {
                disk.renamed(dir, name, Some(ino), None);
            }
        }
    }

    /// The last name description `d` gave of its directory, if it is in the
    /// middle of one.
    pub(super) fn place(&self, d: u32) -> Option<&[u8]> {
        let place = self.places.iter().find(|p| p.0 == d)?;
        Some(&place.1)
    }

    /// Keeps `name` as the place of description `d`, or none.
    pub(super) fn set_place(&mut self, d: u32, name: Option<Vec<u8>>) {
        if let Some(at) = self.places.iter().position(|p| p.0 == d) {
            let (_, old) = self.places.swap_remove(at);
            self.place_bytes -= PLACE_COST + old.len() as u64;
        }
        if let Some(name) = name {
            self.place_bytes += PLACE_COST + name.len() as u64;
            self.places.push((d, name.into_boxed_slice()));
        }
        if self.places.capacity() > 4 * self.places.len() {
            self.places.shrink_to(2 * self.places.len());
        }
    }

    /// The directory a relative path starts from: `dirfd` or the working
    /// directory (`None`, `AT_FDCWD`).
    pub(super) fn base(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Ino> {
        if path.first() == Some(&b'/') {
            return Ok(ROOT);
        }
        match dirfd {
            None => Ok(self.own.cwd),
            Some(fd) => match self.desc(fd)?.target {
                Target::Inode(ino) if matches!(self.inode(ino).node, Node::Dir { .. }) => Ok(ino),
                _ => Err(Error::NotDir),
            },
        }
    }

    /// Resolves `path` to its parent directory and last name (`None` for
    /// paths that name a directory itself, like `/`, `.` or `a/..`). A
    /// removed directory still open holds no name and takes none.
    pub(super) fn parent_of<'p>(
        &self,
        dirfd: Option<Fd>,
        path: &'p [u8],
    ) -> Result<(Ino, Option<&'p [u8]>)> {
        if path.is_empty() {
            return Err(Error::NotFound);
        }
        let mut dir = self.base(dirfd, path)?;
        let parts: Vec<&[u8]> = path
            .split(|&b| b == b'/')
            .filter(|p| !p.is_empty())
            .collect();
        let Some((last, walk)) = parts.split_last() else {
            return Ok((dir, None));
        };
        for part in walk {
            dir = self.step(dir, part)?;
        }
        match *last {
            b"." => Ok((dir, None)),
            b".." => Ok((self.step(dir, b"..")?, None)),
            name if name.len() > NAME_MAX => Err(Error::NameTooLong),
            _ if self.inode(dir).links == 0 => Err(Error::NotFound),
            name => Ok((dir, Some(name))),
        }
    }

    /// One component from directory `dir`.
    pub(super) fn step(&self, dir: Ino, part: &[u8]) -> Result<Ino> {
        let Node::Dir { entries, parent } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        match part {
            b"." => Ok(dir),
            b".." if self.views.is_some() && self.mount_root(dir) => Ok(dir),
            b".." => Ok(*parent),
            name => self.named(dir, entries, name).ok_or(Error::NotFound),
        }
        .and_then(|ino| match self.inode(ino).node {
            Node::Dir { .. } => Ok(ino),
            _ => Err(Error::NotDir),
        })
    }

    /// The inode `path` names, if any.
    pub(super) fn lookup(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Ino> {
        let trailing_slash = path.ends_with(b"/");
        let (dir, name) = self.parent_of(dirfd, path)?;
        let Some(name) = name else {
            return Ok(dir);
        };
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        let ino = self.named(dir, entries, name).ok_or(Error::NotFound)?;
        if trailing_slash && !matches!(self.inode(ino).node, Node::Dir { .. }) {
            return Err(Error::NotDir);
        }
        Ok(ino)
    }

    /// Refuses (`IsDir`) an `openat` that creates `path` if a slash is after
    /// its name: that is a directory's, which `openat` does not make.
    pub(crate) fn makes_no_dir(
        &self,
        dirfd: Option<Fd>,
        path: &[u8],
        flags: OpenFlags,
    ) -> Result<()> {
        match flags.create && path.ends_with(b"/") && self.parent_of(dirfd, path)?.1.is_some() {
            true => Err(Error::IsDir),
            false => Ok(()),
        }
    }

    /// `openat`: opens (or creates) `path`; returns the lowest free
    /// descriptor. `access` is the raw `O_ACCMODE | O_APPEND` bits kept for
    /// `fcntl(F_GETFL)`.
    pub fn open(
        &mut self,
        dirfd: Option<Fd>,
        path: &[u8],
        flags: OpenFlags,
        access: u32,
    ) -> Result<Fd> {
        // As on Linux, nothing is made or emptied without a descriptor for it.
        if (flags.create || flags.truncate) && !self.fds_free(1) {
            return Err(Error::TooManyFiles);
        }
        let path = &*self.plain(dirfd, path, flags.follow(path))?;
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.open_view(mount, base, rest, flags, access);
        }
        self.makes_no_dir(dirfd, path, flags)?;
        if self.views.is_some() && (flags.write || flags.truncate || flags.create) {
            let (dir, _) = self.parent_of(dirfd, path)?;
            if self.snapshot_of(dir).is_some() {
                self.without_change(dirfd, path, flags)?;
            }
        }
        // One walk to create a file, not two.
        let parent = match flags.create {
            true => self.parent_of(dirfd, path)?,
            false => (ROOT, None),
        };
        let found = match (parent.1, &self.inode(parent.0).node) {
            (None, _) => self.lookup(dirfd, path),
            (Some(name), Node::Dir { entries, .. }) => {
                self.named(parent.0, entries, name).ok_or(Error::NotFound)
            }
            _ => Err(Error::NotDir),
        };
        let ino = match found {
            Ok(_) if flags.create && flags.exclusive => return Err(Error::Exists),
            Ok(ino) => ino,
            Err(Error::NotFound) if flags.create => {
                let (dir, name) = parent;
                let name = name.ok_or(Error::IsDir)?;
                if self.kept_dir(dir) {
                    return Err(Error::ReadOnly);
                }
                self.may_change(&[dir])?;
                let node = match self.disk() {
                    Some(_) => Node::Stored(Stored::default()),
                    None => Node::File(File::default()),
                };
                let ino = self.alloc_inode(Inode { links: 1, node })?;
                self.link(dir, name, ino);
                ino
            }
            Err(e) => return Err(e),
        };
        let is_dir = matches!(self.inode(ino).node, Node::Dir { .. });
        match self.inode(ino).node {
            Node::Kept(Kept::Generation) if flags.write || flags.truncate => {
                return Err(Error::ReadOnly);
            }
            Node::Link(_) if flags.directory => return Err(Error::NotDir),
            Node::Link(_) if access & O_PATH_FLAG == 0 => return Err(Error::Loop),
            Node::Socket(_) | Node::Kept(_) => return Err(Error::NoDevice),
            _ => {}
        }
        if flags.directory && !is_dir {
            return Err(Error::NotDir);
        }
        if is_dir && (flags.write || flags.truncate || flags.create) {
            return Err(Error::IsDir);
        }
        if (flags.write || flags.truncate) && self.own.program == Some(ino) {
            return Err(Error::TextBusy);
        }
        if flags.truncate && flags.write {
            if matches!(self.inode(ino).node, Node::File(_)) {
                self.may_replace(ino)?;
            }
            let Inode { links, node } = self.inode(ino);
            match node {
                Node::File(_) => {
                    // A new record: one other cells share is not copied.
                    let empty = Arc::new(Inode {
                        links: *links,
                        node: Node::File(File::default()),
                    });
                    self.drop_record(ino);
                    self.inodes[ino as usize] = Some(empty);
                    self.is_new(copies::Held::Inode(ino));
                }
                Node::Stored(_) => self.empty_stored(ino),
                _ => {}
            }
        }
        let desc = self.new_desc(Target::Inode(ino), access);
        self.new_fd(desc, 0, false)
            .inspect_err(|_| self.free_desc(desc))
    }

    /// Opens, read only, a new file holding `data`
    /// that no name refers to: it goes when its last descriptor closes.
    /// `flags` is [`O_PATH_FLAG`] or 0.
    /// How the kernel hands a cell a value of its own, such as its copy
    /// generation (design D22 of `add-cell-hierarchy`).
    pub fn open_data(&mut self, data: &[u8], flags: u32) -> Result<Fd> {
        let ino = self.alloc_inode(Inode {
            links: 0,
            node: Node::File(File::default()),
        })?;
        let desc = self.new_desc(Target::Inode(ino), flags);
        let Ok(fd) = self.new_fd(desc, 0, false) else {
            self.free_desc(desc);
            self.maybe_free(ino);
            return Err(Error::TooManyFiles);
        };
        for (i, block) in data.chunks(BLOCK).enumerate() {
            let written = self.write_with(fd, (i * BLOCK) as u64, block.len(), |dst| {
                dst.copy_from_slice(block);
                true
            });
            if written != Ok(Some(block.len())) {
                self.close(fd)?;
                return Err(Error::NoSpace);
            }
        }
        Ok(fd)
    }

    pub(super) fn stat_of(&self, ino: Ino) -> Stat {
        let inode = self.inode(ino);
        Stat {
            ino: ino as u64 + 1,
            kind: kind_of(inode),
            links: match &inode.node {
                Node::Dir { entries, .. } => {
                    let kernel = self.kernel_names(ino).iter().map(|n| &n.1);
                    2 + (entries.values().chain(kernel))
                        .filter(|&&i| matches!(self.inode(i).node, Node::Dir { .. }))
                        .count() as u32
                }
                _ => inode.links,
            },
            size: match &inode.node {
                Node::File(f) => f.size,
                Node::Stored(f) => f.size,
                Node::Dir { .. } => BLOCK as u64,
                Node::Socket(_) | Node::Device(_) => 0,
                Node::Link(target) => target.len() as u64,
                Node::Kept(k) => k.size(),
            },
        }
    }

    /// `fstat` (`None` for the console). Objects other than inodes report
    /// their kind and a number of their own among this cell's: a socket its
    /// description's, as the kernel's number would tell how many sockets
    /// every cell holds (change `socket-numbers-per-cell`).
    pub fn fstat(&self, fd: Fd) -> Result<Option<Stat>> {
        let object = |index: u32, kind| {
            Some(Stat {
                ino: (1 << 32) + u64::from(index),
                kind,
                links: 1,
                size: 0,
            })
        };
        Ok(match self.desc(fd)?.target {
            Target::Console => None,
            Target::Inode(ino) => Some(self.stat_of(ino)),
            Target::Pipe(i, _) => object(i, Kind::Pipe),
            Target::Event(i) => object(i, Kind::Event),
            Target::Epoll(i) => object(i, Kind::Epoll),
            Target::Handle(i) => object(i, Kind::Handle),
            Target::Socket(_) => object(self.description(fd)?, Kind::Socket),
            Target::View(_) | Target::Revoked => {
                return Self::fstat_view(self.through(fd)?.ok_or(Error::Io)?);
            }
        })
    }

    /// `newfstatat` / `stat` by path.
    pub fn stat(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Stat> {
        self.stat_with(dirfd, path, true)
    }

    /// `lstat`: as [`stat`](Self::stat), of the link itself if `path` is one.
    pub fn lstat(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<Stat> {
        self.stat_with(dirfd, path, path.ends_with(b"/"))
    }

    pub(super) fn stat_with(&self, dirfd: Option<Fd>, path: &[u8], follow: bool) -> Result<Stat> {
        let path = &*self.plain(dirfd, path, follow)?;
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.stat_view(mount, base, rest, follow);
        }
        Ok(self.stat_of(self.lookup(dirfd, path)?))
    }

    /// `mkdirat`.
    pub fn mkdir(&mut self, dirfd: Option<Fd>, path: &[u8]) -> Result<()> {
        self.mkdir_plain(dirfd, &self.plain(dirfd, path, false)?)
    }

    /// [`mkdir`](Self::mkdir) of a path whose links are followed, or that
    /// is to fail at one.
    pub(super) fn mkdir_plain(&mut self, dirfd: Option<Fd>, path: &[u8]) -> Result<()> {
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.mkdir_view(mount, base, rest);
        }
        let (dir, name) = self.parent_of(dirfd, path)?;
        let name = name.ok_or(Error::Exists)?;
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        if self.named(dir, entries, name).is_some() {
            return Err(Error::Exists);
        }
        if self.kept_dir(dir) || self.snapshot_of(dir).is_some() {
            return Err(Error::ReadOnly);
        }
        self.may_change(&[dir])?;
        let ino = self.alloc_inode(Inode {
            links: 1,
            node: Node::Dir {
                entries: BTreeMap::new(),
                parent: dir,
            },
        })?;
        self.link(dir, name, ino);
        Ok(())
    }

    /// `unlinkat`: a file (`rmdir` false) or an empty directory (true).
    pub fn unlink(&mut self, dirfd: Option<Fd>, path: &[u8], rmdir: bool) -> Result<()> {
        match self.has_links() {
            true => self.unlink_linked(dirfd, path, rmdir),
            false => self.unlink_plain(dirfd, path, rmdir),
        }
    }

    #[cold]
    #[inline(never)]
    fn unlink_linked(&mut self, dirfd: Option<Fd>, path: &[u8], rmdir: bool) -> Result<()> {
        let path = self.follow(dirfd, path, false)?;
        self.unlink_plain(dirfd, &path, rmdir)
    }

    /// Its count is gated: a call without links pays for one look.
    #[inline(always)]
    fn unlink_plain(&mut self, dirfd: Option<Fd>, path: &[u8], rmdir: bool) -> Result<()> {
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.unlink_view(mount, base, rest, rmdir);
        }
        let (dir, name) = self.parent_of(dirfd, path)?;
        let Some(name) = name else {
            return Err(if rmdir { Error::Busy } else { Error::IsDir });
        };
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        let ino = self.named(dir, entries, name).ok_or(Error::NotFound)?;
        // A slash after the name asks for a directory.
        let slash = path.ends_with(b"/");
        if ino == dev::DEV {
            return Err(if rmdir { Error::Busy } else { Error::IsDir });
        }
        if self.kept_dir(dir) || Some(ino) == self.rhizo {
            return self.unlink_kept(dir, ino, rmdir || slash);
        }
        if self.views.is_some() {
            if self.mount_root(ino) {
                return Err(Error::Busy);
            }
            if self.snapshot_of(dir).is_some() {
                return Err(Error::ReadOnly);
            }
        }
        match (&self.inode(ino).node, rmdir) {
            (Node::Dir { entries, .. }, true) if !entries.is_empty() => {
                return Err(Error::NotEmpty);
            }
            (Node::Dir { .. }, true) if ino == self.own.cwd => return Err(Error::Busy),
            (Node::Dir { .. }, false) => return Err(Error::IsDir),
            (Node::Dir { .. }, true) => {}
            (_, true) => return Err(Error::NotDir),
            _ if slash => return Err(Error::NotDir),
            _ => {}
        }
        let stays = self.stays(ino);
        self.may_change(&[dir, if stays { ino } else { dir }])?;
        self.unlink_name(dir, name);
        self.unnamed(ino, stays);
        Ok(())
    }

    /// `renameat`: moves `old` to `new`, replacing a file or an empty
    /// directory there.
    pub fn rename(
        &mut self,
        olddir: Option<Fd>,
        old: &[u8],
        newdir: Option<Fd>,
        new: &[u8],
    ) -> Result<()> {
        self.rename_with(olddir, old, newdir, new, true)
    }

    /// `renameat2` with `RENAME_NOREPLACE`: as [`rename`](Self::rename),
    /// but `Exists`, changing nothing, if `new` is taken.
    pub fn rename_new(
        &mut self,
        olddir: Option<Fd>,
        old: &[u8],
        newdir: Option<Fd>,
        new: &[u8],
    ) -> Result<()> {
        self.rename_with(olddir, old, newdir, new, false)
    }

    pub(super) fn rename_with(
        &mut self,
        olddir: Option<Fd>,
        old: &[u8],
        newdir: Option<Fd>,
        new: &[u8],
        replace: bool,
    ) -> Result<()> {
        let old = &*self.plain(olddir, old, false)?;
        let new = &*self.plain(newdir, new, false)?;
        let from = self.route(olddir, old)?;
        let to = self.route(newdir, new)?;
        if matches!(from, Route::View { .. }) || matches!(to, Route::View { .. }) {
            return self.rename_view(from, to, replace);
        }
        let (from_dir, from_name) = self.parent_of(olddir, old)?;
        let from_name = from_name.ok_or(Error::Busy)?;
        let Node::Dir { entries, .. } = &self.inode(from_dir).node else {
            return Err(Error::NotDir);
        };
        let ino = self.named(from_dir, entries, from_name);
        let ino = ino.ok_or(Error::NotFound)?;
        let (to_dir, to_name) = self.parent_of(newdir, new)?;
        let to_name = to_name.ok_or(match replace {
            true => Error::Busy,
            false => Error::Exists,
        })?;
        if self.kept_dir(from_dir) || self.kept_dir(to_dir) {
            return Err(Error::ReadOnly);
        }
        if self.holds_rhizo(ino) || ino == dev::DEV {
            return Err(Error::Busy);
        }
        if self.views.is_some() {
            let view = self.snapshot_of(from_dir);
            if view != self.snapshot_of(to_dir) {
                return Err(Error::CrossDevice);
            }
            if view.is_some() {
                return Err(Error::ReadOnly);
            }
            if self.mount_root(ino) {
                return Err(Error::Busy);
            }
        }
        if !replace
            && let Node::Dir { entries, .. } = &self.inode(to_dir).node
            && self.named(to_dir, entries, to_name).is_some()
        {
            return Err(Error::Exists);
        }
        let moving_dir = matches!(self.inode(ino).node, Node::Dir { .. });
        if !moving_dir && (old.ends_with(b"/") || new.ends_with(b"/")) {
            return Err(Error::NotDir);
        }
        if moving_dir {
            // A directory cannot move into itself or below.
            let mut at = to_dir;
            loop {
                if at == ino {
                    return Err(Error::Invalid);
                }
                let Node::Dir { parent, .. } = self.inode(at).node else {
                    break;
                };
                if at == ROOT {
                    break;
                }
                at = parent;
            }
        }
        let Node::Dir { entries, .. } = &self.inode(to_dir).node else {
            return Err(Error::NotDir);
        };
        let target = self.named(to_dir, entries, to_name);
        if let Some(target) = target {
            if target == dev::DEV {
                return Err(Error::Busy);
            }
            if target == ino {
                return Ok(());
            }
            if self.views.is_some() && self.mount_root(target) {
                return Err(Error::Busy);
            }
            match (&self.inode(target).node, moving_dir) {
                (Node::Dir { .. }, false) => return Err(Error::IsDir),
                (Node::Dir { entries, .. }, true) if !entries.is_empty() => {
                    return Err(Error::NotEmpty);
                }
                (Node::Dir { .. }, true) if target == self.own.cwd => return Err(Error::Busy),
                (Node::Dir { .. }, true) => {}
                (_, true) => return Err(Error::NotDir),
                _ => {}
            }
        }
        let stays = target.filter(|&t| self.stays(t));
        self.may_change(&[
            from_dir,
            to_dir,
            if moving_dir { ino } else { from_dir },
            stays.unwrap_or(from_dir),
        ])?;
        if let Some(target) = target {
            self.unlink_name(to_dir, to_name);
            self.unnamed(target, stays.is_some());
        }
        self.unlink_name(from_dir, from_name);
        self.link(to_dir, to_name, ino);
        if moving_dir && let Node::Dir { parent, .. } = &mut self.inode_mut(ino).node {
            *parent = to_dir;
        }
        Ok(())
    }

    /// `getcwd`: the absolute path of the working directory; `NameTooLong`
    /// if it takes [`PATH_MAX`] bytes or more, the zero byte at its end
    /// counted.
    pub fn getcwd(&self) -> Result<Vec<u8>> {
        let mut path = self.path_of(self.own.cwd)?;
        match self.view_cwd().transpose()? {
            Some(inside) if inside != b"/" && path == b"/" => return Ok(inside),
            Some(inside) if inside != b"/" => path.extend_from_slice(&inside),
            _ => {}
        }
        match path.len() < PATH_MAX {
            true => Ok(path),
            false => Err(Error::NameTooLong),
        }
    }

    /// `chdir`.
    pub fn chdir(&mut self, path: &[u8]) -> Result<()> {
        self.chdir_at(None, path)
    }

    /// `fchdir`: to the directory `fd` is open on.
    pub fn fchdir(&mut self, fd: Fd) -> Result<()> {
        self.chdir_at(Some(fd), b".")
    }

    pub(super) fn chdir_at(&mut self, dirfd: Option<Fd>, path: &[u8]) -> Result<()> {
        let path = &*self.plain(dirfd, path, true)?;
        if let Route::View { mount, base, rest } = self.route(dirfd, path)? {
            return self.chdir_view(mount, base, rest);
        }
        let ino = self.lookup(dirfd, path)?;
        let inode = self.inode(ino);
        if !matches!(inode.node, Node::Dir { .. }) {
            return Err(Error::NotDir);
        }
        if inode.links == 0 {
            return Err(Error::NotFound); // removed since `fd` was opened
        }
        self.leave_view_cwd();
        self.own.cwd = ino;
        Ok(())
    }

    /// `getdents64`: entries of directory `fd` from its offset (an entry
    /// index; `.` and `..` first), handed to `emit` until it returns `false`
    /// (no room); the offset advances past those taken. Names come in their
    /// order from the one after the last given, so one that stays is given
    /// once, whatever else is made or removed. Holds at most [`PLACE_MAX`]
    /// bytes more ([`charged`](Self::charged)).
    pub fn read_dir(&mut self, fd: Fd, emit: impl FnMut(&DirEntry) -> bool) -> Result<usize> {
        Ok(self.read_dir_with(fd, true, emit)?.unwrap_or(0))
    }

    /// [`read_dir`](Self::read_dir) that holds nothing more, for a cell with
    /// no memory left: `None`, moving nothing, if it would stop among the
    /// names, with no place to go on from. At the end the offset is the
    /// entries given, as if none had gone: a cell that removes what it read
    /// then reads nothing more, and one that makes names may miss some or
    /// read some again.
    pub fn read_dir_to_end(
        &mut self,
        fd: Fd,
        emit: impl FnMut(&DirEntry) -> bool,
    ) -> Result<Option<usize>> {
        self.read_dir_with(fd, false, emit)
    }

    pub(super) fn read_dir_with(
        &mut self,
        fd: Fd,
        keep: bool,
        mut emit: impl FnMut(&DirEntry) -> bool,
    ) -> Result<Option<usize>> {
        let mut ended = true;
        let mut emit = |e: &DirEntry| {
            ended = emit(e);
            ended
        };
        let d = self.description(fd)?;
        let desc = self.desc(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        let (start, place) = (desc.offset, self.place(d));
        let (taken, last) = match desc.target {
            Target::Inode(ino) => self.entries_from(ino, start, place, &mut emit)?,
            Target::View(_) | Target::Revoked => {
                self.entries_of_view(fd, start, place, &mut emit)?
            }
            _ => return Err(Error::NotDir),
        };
        if taken > 0 {
            let offset = start + taken as u64;
            // `.` and `..` are no place among the names.
            let among = offset > 2;
            if among && !keep && !ended {
                return Ok(None);
            }
            self.desc_mut(fd)?.offset = offset;
            self.set_place(d, last.filter(|_| among && keep));
        }
        Ok(Some(taken))
    }

    /// Where [`read_dir`](Self::read_dir) of `fd` goes on from, to go back
    /// to with [`set_dir_place`](Self::set_dir_place).
    pub fn dir_place(&self, fd: Fd) -> Result<DirPlace> {
        let place = self.place(self.description(fd)?).map(<[u8]>::to_vec);
        Ok(DirPlace(self.desc(fd)?.offset, place))
    }

    /// Takes `fd` back to `place`, which [`dir_place`](Self::dir_place) gave.
    pub fn set_dir_place(&mut self, fd: Fd, DirPlace(offset, place): DirPlace) {
        if let (Ok(d), Ok(desc)) = (self.description(fd), self.desc_mut(fd)) {
            desc.offset = offset;
            self.set_place(d, place);
        }
    }

    /// The entries of directory `ino` after `place`, or from the entry
    /// `start` without one, handed to `emit` until it returns `false`: how
    /// many, and the last one's name.
    pub(crate) fn entries_from(
        &self,
        ino: Ino,
        start: u64,
        place: Option<&[u8]>,
        emit: &mut dyn FnMut(&DirEntry) -> bool,
    ) -> Result<(usize, Option<Vec<u8>>)> {
        let Node::Dir { entries, parent } = &self.inode(ino).node else {
            return Err(Error::NotDir);
        };
        let (skip, from) = match place {
            Some(name) => (0, Bound::Excluded(name)),
            None => ((start as usize).saturating_sub(2), Bound::Unbounded),
        };
        let dots = [(&b"."[..], ino), (&b".."[..], *parent)];
        let own = entries.range::<[u8], _>((from, Bound::Unbounded));
        let mut own = own.map(|(n, &i)| (&n[..], i)).peekable();
        // The kernel's names, each in its place among them.
        let kernel = self.kernel_names(ino).iter().copied();
        let mut kernel = kernel.filter(|e| place.is_none_or(|p| e.0 > p)).peekable();
        let named = core::iter::from_fn(|| match (own.peek(), kernel.peek()) {
            (Some(o), Some(k)) if k.0 < o.0 => kernel.next(),
            (None, _) => kernel.next(),
            _ => own.next(),
        });
        let all = dots
            .into_iter()
            .skip(start as usize)
            .chain(named.skip(skip));
        let mut taken = 0;
        let mut last = None;
        for (name, i) in all {
            let entry = DirEntry {
                ino: i as u64 + 1,
                kind: kind_of(self.inode(i)),
                name: name.to_vec(),
                next: start + taken as u64 + 1,
            };
            if !emit(&entry) {
                break;
            }
            taken += 1;
            last = Some(entry.name);
        }
        Ok((taken, last))
    }
}
