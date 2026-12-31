//! A cell's descriptors: made, copied, closed and marked.

use super::*;

impl Tables {
    /// Frees description `d`.
    pub(super) fn free_desc(&mut self, d: u32) {
        if !self.places.is_empty() {
            self.set_place(d, None);
        }
        let target = self.descs[d as usize].take().map(|d| d.target);
        if let Some(opened) = &mut self.opened {
            opened.free_descs.push(d);
            if let Some(Target::Inode(ino)) = target {
                opened.on[ino as usize] -= 1;
            }
        }
        match target {
            Some(Target::Socket(_)) => self.socket_descs -= 1,
            Some(Target::View(slot)) => self.drop_view_slot(slot),
            _ => {}
        }
    }

    /// The number of `fd`'s description.
    pub(super) fn description(&self, fd: Fd) -> Result<u32> {
        let slot = index::get(&self.own.fds, fd as usize).copied().flatten();
        Ok(slot.ok_or(Error::BadFd)?.0)
    }

    pub(super) fn desc(&self, fd: Fd) -> Result<&Desc> {
        let d = self.description(fd)?;
        Ok(self.descs[d as usize]
            .as_ref()
            .expect("descriptions in use"))
    }

    pub(super) fn desc_mut(&mut self, fd: Fd) -> Result<&mut Desc> {
        let d = self.description(fd)?;
        Ok(self.descs[d as usize]
            .as_mut()
            .expect("descriptions in use"))
    }

    /// What descriptor `fd` refers to.
    pub fn kind(&self, fd: Fd) -> Result<Kind> {
        let desc = self.desc(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Ok(Kind::Handle);
        }
        Ok(match desc.target {
            Target::Console => Kind::Console,
            Target::Inode(ino) => kind_of(self.inode(ino)),
            Target::Pipe(..) => Kind::Pipe,
            Target::Event(_) => Kind::Event,
            Target::Epoll(_) => Kind::Epoll,
            Target::Handle(_) => Kind::Handle,
            Target::Socket(_) => Kind::Socket,
            Target::View(_) | Target::Revoked => {
                let file = self.through(fd)?.ok_or(Error::Io)?;
                return file.read(|t, fd| t.kind(fd));
            }
        })
    }

    pub(super) fn new_fd(&mut self, desc: u32, min: Fd, cloexec: bool) -> Result<Fd> {
        let free = match &mut self.opened {
            Some(opened) => Some(free_slot(&mut opened.free_fds, self.own.fds.len())),
            None => (min as usize..self.own.fd_limit as usize)
                .find(|&i| self.own.fds.get(i).is_none_or(Option::is_none)),
        };
        let fd = free.ok_or(Error::TooManyFiles)?;
        if self.own.fds.len() <= fd {
            self.own.fds.resize(fd + 1, None);
        }
        self.own.fds[fd] = Some((desc, cloexec));
        Ok(fd as Fd)
    }

    pub(super) fn new_desc(&mut self, target: Target, flags: u32) -> u32 {
        if matches!(target, Target::Socket(_)) {
            self.socket_descs += 1;
        }
        let desc = Some(Desc {
            target,
            offset: 0,
            flags,
            refs: 1,
        });
        let at = match &mut self.opened {
            Some(opened) => {
                if let Target::Inode(ino) = target {
                    let len = opened.on.len().max(ino as usize + 1);
                    opened.on.resize(len, 0);
                    opened.on[ino as usize] += 1;
                }
                free_slot(&mut opened.free_descs, self.descs.len())
            }
            None => (self.descs.iter().position(Option::is_none)).unwrap_or(self.descs.len()),
        };
        match self.descs.get_mut(at) {
            Some(slot) => *slot = desc,
            None => self.descs.push(desc),
        }
        at as u32
    }

    /// `close`.
    pub fn close(&mut self, fd: Fd) -> Result<()> {
        let d = self.description(fd)?;
        self.may_close(fd, d)?;
        self.forget_interests(|listed| listed == fd);
        self.drop_fd(fd, d);
        Ok(())
    }

    /// `close_range`: closes the descriptors open from `first` to `last`,
    /// all of them or, without memory for what that copies, none.
    pub fn close_range(&mut self, first: Fd, last: Fd) -> Result<()> {
        let gone = |fd: Fd| (first..=last).contains(&fd);
        self.may_close_all(gone)?;
        self.forget_interests(gone);
        for fd in first..last.saturating_add(1).min(self.own.fds.len() as Fd) {
            if let Ok(d) = self.description(fd) {
                self.drop_fd(fd, d);
            }
        }
        Ok(())
    }

    /// Whether a descriptor is marked close-on-exec.
    pub fn has_cloexec(&self) -> bool {
        self.own.fds.iter().flatten().any(|&(_, cloexec)| cloexec)
    }

    /// Descriptor `fd`, of description `d` and in no `epoll` list, is no more.
    pub(super) fn drop_fd(&mut self, fd: Fd, d: u32) {
        self.own.fds[fd as usize] = None;
        if let Some(opened) = &mut self.opened {
            opened.free_fds.push(fd);
        }
        let desc = self.descs[d as usize]
            .as_mut()
            .expect("descriptions in use");
        desc.refs -= 1;
        let (last, target, flags) = (desc.refs == 0, desc.target, desc.flags);
        let view = matches!(target, Target::View(_));
        if !self.locks.is_empty() || flags & locks::FLOCK != 0 || view {
            self.leave_locks(d, last);
        }
        if last {
            self.free_desc(d);
            match target {
                Target::Inode(ino) => self.maybe_free(ino),
                Target::Socket(h) => self.own.released.push(h),
                Target::Console | Target::View(_) | Target::Revoked => {}
                Target::Pipe(..) | Target::Event(_) | Target::Epoll(_) | Target::Handle(_) => {
                    self.drop_end(target);
                }
            }
        }
    }

    /// `dup` (`F_DUPFD` from `min`) and `dup2`/`dup3` (`exact`).
    pub fn dup(&mut self, fd: Fd, min: Fd, exact: bool, cloexec: bool) -> Result<Fd> {
        let d = self.description(fd)?;
        if exact {
            if min >= self.own.fd_limit {
                return Err(Error::BadFd);
            }
            if min == fd {
                return Ok(fd);
            }
            if self.description(min).is_ok() {
                self.close(min)?;
            }
        }
        let new = self.new_fd(d, min, cloexec)?;
        self.descs[d as usize]
            .as_mut()
            .expect("descriptions in use")
            .refs += 1;
        Ok(new)
    }

    /// `fcntl(F_GETFL)`.
    pub fn status_flags(&self, fd: Fd) -> Result<u32> {
        Ok(self.desc(fd)?.flags & !locks::FLOCK)
    }

    /// `fcntl(F_SETFL)`: only `O_APPEND` and `O_NONBLOCK` can change.
    pub fn set_status_flags(&mut self, fd: Fd, flags: u32) -> Result<()> {
        const CHANGEABLE: u32 = O_APPEND_FLAG | O_NONBLOCK_FLAG;
        let desc = self.desc_mut(fd)?;
        if desc.flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        desc.flags = (desc.flags & !CHANGEABLE) | (flags & CHANGEABLE);
        Ok(())
    }

    /// Whether `fd` is in non-blocking mode.
    pub fn nonblocking(&self, fd: Fd) -> Result<bool> {
        Ok(self.desc(fd)?.flags & O_NONBLOCK_FLAG != 0)
    }

    /// `fcntl(F_GETFD)` / `F_SETFD` (close-on-exec, kept only for `F_GETFD`).
    pub fn cloexec(&mut self, fd: Fd, set: Option<bool>) -> Result<bool> {
        let slot = index::get_mut(&mut self.own.fds, fd as usize)
            .and_then(Option::as_mut)
            .ok_or(Error::BadFd)?;
        if let Some(v) = set {
            slot.1 = v;
        }
        Ok(slot.1)
    }

    /// `close_range` with `CLOSE_RANGE_CLOEXEC`: marks the descriptors open
    /// from `first` to `last` close-on-exec.
    pub fn mark_cloexec(&mut self, first: Fd, last: Fd) {
        let all = self
            .own
            .fds
            .iter_mut()
            .take((last as usize).saturating_add(1));
        for slot in all.skip(first as usize).flatten() {
            slot.1 = true;
        }
    }
}
