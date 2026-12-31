//! Open objects other than files (design D1 and D5 of
//! `add-sockets-and-poll`): pipes, event counters and `epoll` instances,
//! private to the cell like its files; descriptors of sockets, which live in
//! the kernel and are opaque handles here; and Unix socket names, files of
//! type socket holding a name number.

use super::*;
use alloc::collections::VecDeque;

/// Bytes a pipe holds.
pub const PIPE_CAP: usize = 64 << 10;
/// Writes up to this size go into a pipe whole or not at all.
pub const PIPE_BUF: usize = 4096;

const IN: u32 = 0x1;
const OUT: u32 = 0x4;
const ERR: u32 = 0x8;
const HUP: u32 = 0x10;

/// An object reached only through this cell's descriptors.
#[derive(Debug, Clone)]
pub(crate) enum Object {
    /// Bytes in flight, and how many descriptions hold each end.
    Pipe {
        data: VecDeque<u8>,
        readers: u32,
        writers: u32,
    },
    Event {
        count: u64,
        semaphore: bool,
    },
    Epoll(Vec<Interest>),
    /// A cell handle's `/run/rhizo/cell/<label>` entry opened with
    /// `O_PATH`: the label it was opened under (change `add-signals`,
    /// task 2.4). It reads and writes nothing; the kernel finds the handle
    /// by label when the descriptor is used.
    Handle(Vec<u8>),
}

impl Object {
    /// Bytes a copy of it takes, but for a few.
    pub(crate) fn size(&self) -> u64 {
        match self {
            Object::Pipe { data, .. } => data.len() as u64,
            Object::Epoll(list) => size_of_val(&list[..]) as u64,
            Object::Event { .. } | Object::Handle(_) => 0,
        }
    }
}

/// One entry of an `epoll` interest list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interest {
    fd: u16,
    /// The description `fd` named when it was listed, which another process
    /// may name otherwise, or not at all.
    pub(crate) desc: u16,
    /// Requested events and flags (`EPOLLONESHOT`, `EPOLLET`) as given.
    pub events: u32,
    pub data: u64,
}

impl Interest {
    pub(crate) fn new(fd: Fd, desc: u32, events: u32, data: u64) -> Self {
        let small = |n: u32| u16::try_from(n).expect("never so many are open");
        Self {
            fd: small(fd),
            desc: small(desc),
            events,
            data,
        }
    }

    /// The descriptor, as the process that listed it named it.
    pub fn fd(&self) -> Fd {
        self.fd.into()
    }
}

/// What `epoll_ctl` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpollOp {
    Add,
    Modify,
    Delete,
}

/// How long to make the buffer of a pipe holding `data` for `n` bytes more:
/// twice as long, never past [`PIPE_CAP`].
pub(crate) fn longer(data: &VecDeque<u8>, n: usize) -> usize {
    const FIRST: usize = 512;
    (2 * data.capacity())
        .max(data.len() + n)
        .clamp(FIRST, PIPE_CAP)
}

/// Gives back the memory of an interest list that became much shorter.
fn trim(list: &mut Vec<Interest>) {
    if list.capacity() > 2 * list.len() + 8 {
        list.shrink_to_fit();
    }
}

impl Tables {
    fn alloc_object(&mut self, object: Object) -> u32 {
        if matches!(object, Object::Pipe { .. }) {
            self.pipes += 1;
        }
        let object = Some(Arc::new(object));
        match self.objects.iter().position(Option::is_none) {
            Some(i) => {
                self.objects[i] = object;
                self.is_new(copies::Held::Object(i as u32));
                i as u32
            }
            None => {
                self.objects.push(object);
                (self.objects.len() - 1) as u32
            }
        }
    }

    // Inlined into the pipe calls whatever else uses them: one pipe round
    // trip costs 12 instructions more otherwise (`cell.pipe_rtt_insns`).
    #[inline(always)]
    pub(crate) fn object(&self, i: u32) -> &Object {
        self.objects[i as usize]
            .as_deref()
            .expect("objects in use are valid")
    }

    #[inline(always)]
    pub(crate) fn object_mut(&mut self, i: u32) -> &mut Object {
        Arc::make_mut(
            self.objects[i as usize]
                .as_mut()
                .expect("objects in use are valid"),
        )
    }

    /// Refuses `n` descriptions more: with fewer descriptors free, or past
    /// what the crew may have open ([`crew_full`](Self::crew_full)).
    pub(crate) fn may_open(&self, n: usize) -> Result<()> {
        let free = (0..self.own.fd_limit as usize)
            .filter(|&i| self.own.fds.get(i).is_none_or(Option::is_none))
            .take(n)
            .count();
        match free == n {
            false => Err(Error::TooManyFiles),
            true if self.crew_full(n) => Err(Error::TooManyOpen),
            true => Ok(()),
        }
    }

    /// Whether `n` more open descriptions are too many for a crew: the
    /// number a cell may have, which bounds one process's descriptors, and
    /// so what it has open.
    #[inline]
    fn crew_full(&self, n: usize) -> bool {
        self.own.others && self.open_descs() + n > self.own.fd_limit as usize
    }

    #[cold]
    #[inline(never)]
    fn open_descs(&self) -> usize {
        let open = |d: &&Desc| d.flags & PLACE == 0;
        self.descs.iter().flatten().filter(open).count()
    }

    /// A new description of `target` and the lowest free descriptor for it.
    #[inline]
    pub(crate) fn open_target(&mut self, target: Target, flags: u32, cloexec: bool) -> Result<Fd> {
        let desc = self.new_desc(target, flags);
        let mut fd = self.new_fd(desc, 0, cloexec);
        if let Ok(new) = fd
            && self.crew_full(0)
        {
            self.own.fds[new as usize] = None;
            fd = Err(Error::TooManyOpen);
        }
        fd.inspect_err(|_| self.free_desc(desc))
    }

    fn status(nonblock: bool, access: u32) -> u32 {
        access | if nonblock { O_NONBLOCK_FLAG } else { 0 }
    }

    /// `pipe2`: the read end, then the write end.
    pub fn pipe(&mut self, nonblock: bool, cloexec: bool) -> Result<(Fd, Fd)> {
        self.may_open(2)?;
        let pipe = self.alloc_object(Object::Pipe {
            data: VecDeque::new(),
            readers: 1,
            writers: 1,
        });
        let read = self.open_target(
            Target::Pipe(pipe, false),
            Self::status(nonblock, 0),
            cloexec,
        )?;
        let write =
            self.open_target(Target::Pipe(pipe, true), Self::status(nonblock, 1), cloexec)?;
        Ok((read, write))
    }

    /// Gives the cell standard input from the host (design D1 of
    /// `add-interactive-chat`): descriptor 0 becomes the read end of a new
    /// pipe whose one write end the host holds, outside the descriptors
    /// ([`push_input`](Self::push_input), [`close_input`](Self::close_input)).
    /// What descriptor 0 was is closed. `Exists` if the host has one already.
    pub fn host_input(&mut self) -> Result<()> {
        if self.input.is_some() {
            return Err(Error::Exists);
        }
        if self.own.fds.first().copied().flatten().is_some() {
            self.close(0)?;
        }
        let pipe = self.alloc_object(Object::Pipe {
            data: VecDeque::new(),
            readers: 1,
            writers: 1,
        });
        let desc = self.new_desc(Target::Pipe(pipe, false), Self::status(false, 0));
        self.own.fds.resize(self.own.fds.len().max(1), None);
        self.own.fds[0] = Some((desc, false));
        self.input = Some(pipe);
        Ok(())
    }

    /// Whether the host holds the write end of the cell's standard input.
    pub fn has_input(&self) -> bool {
        self.input.is_some()
    }

    /// Bytes the cell's standard input from the host has room for (`None`
    /// without host input).
    pub fn input_room(&self) -> Option<usize> {
        match self.object(self.input?) {
            Object::Pipe { data, .. } => Some(PIPE_CAP - data.len()),
            _ => None,
        }
    }

    /// Writes `bytes` from the host into the cell's standard input, whole
    /// or not at all: `BadFd` without host input (or once the host closed
    /// it), `Pipe` once the cell closed every read end, `Again` when the
    /// unread bytes leave less room than `bytes` ([`PIPE_CAP`] in all),
    /// `NoMemory` when the kernel has none for them.
    pub fn push_input(&mut self, bytes: &[u8]) -> Result<()> {
        let i = self.input.ok_or(Error::BadFd)?;
        let Object::Pipe { data, readers, .. } = self.object(i) else {
            unreachable!("the host's input is a pipe")
        };
        if *readers == 0 {
            return Err(Error::Pipe);
        }
        if PIPE_CAP - data.len() < bytes.len() {
            return Err(Error::Again);
        }
        self.may_change_object(i)?;
        self.unasked(|t| t.grow_pipe(i, bytes.len()))?;
        if let Object::Pipe { data, .. } = self.object_mut(i) {
            data.extend(bytes);
        }
        self.changes += 1;
        Ok(())
    }

    /// Room in the cell's standard input for [`push_input`](Self::push_input)
    /// to write `n` bytes, of which its reader leaves room for so many: the
    /// cell's own copy of the pipe, long enough. Asks for it as a call of the
    /// cell does.
    pub fn make_input_room(&mut self, n: usize) -> Result<()> {
        let i = self.input.ok_or(Error::BadFd)?;
        self.grow_pipe(i, n)?;
        self.may_change_object(i)?;
        self.object_mut(i);
        Ok(())
    }

    /// Closes the host's end of the cell's standard input: once the unread
    /// bytes are read, reads return 0 (end of file). `BadFd` without host
    /// input.
    pub fn close_input(&mut self) -> Result<()> {
        let i = self.input.ok_or(Error::BadFd)?;
        self.may_change_object(i)?;
        self.input = None;
        self.drop_end(Target::Pipe(i, true));
        Ok(())
    }

    /// `eventfd2`.
    pub fn eventfd(
        &mut self,
        count: u64,
        semaphore: bool,
        nonblock: bool,
        cloexec: bool,
    ) -> Result<Fd> {
        self.may_open(1)?;
        let event = self.alloc_object(Object::Event { count, semaphore });
        self.open_target(Target::Event(event), Self::status(nonblock, 2), cloexec)
    }

    /// `epoll_create1`.
    pub fn epoll_create(&mut self, cloexec: bool) -> Result<Fd> {
        self.may_open(1)?;
        let epoll = self.alloc_object(Object::Epoll(Vec::new()));
        self.open_target(Target::Epoll(epoll), 2, cloexec)
    }

    /// A descriptor of the cell handle entry `label`, opened with `O_PATH`.
    pub fn handle_fd(&mut self, label: &[u8], cloexec: bool) -> Result<Fd> {
        self.may_open(1)?;
        let handle = self.alloc_object(Object::Handle(label.to_vec()));
        self.open_target(Target::Handle(handle), O_PATH_FLAG, cloexec)
    }

    /// The label of the cell handle entry `fd` was opened on with `O_PATH`.
    pub fn handle_label(&self, fd: Fd) -> Result<&[u8]> {
        match self.desc(fd)?.target {
            Target::Handle(i) => match self.object(i) {
                Object::Handle(label) => Ok(label),
                _ => unreachable!("handle descriptions refer to handles"),
            },
            _ => Err(Error::BadFd),
        }
    }

    /// Sockets the cell may still open.
    pub fn sockets_left(&self) -> usize {
        self.socket_limit.saturating_sub(self.socket_descs as usize)
    }

    /// A descriptor for kernel socket `handle`. On failure the caller still
    /// holds the handle.
    pub fn socket_fd(&mut self, handle: u32, nonblock: bool, cloexec: bool) -> Result<Fd> {
        if self.socket_descs as usize >= self.socket_limit {
            return Err(Error::TooManySockets);
        }
        self.open_target(Target::Socket(handle), Self::status(nonblock, 2), cloexec)
    }

    /// The socket handle of `fd`.
    pub fn socket(&self, fd: Fd) -> Result<u32> {
        match self.desc(fd)?.target {
            Target::Socket(h) => Ok(h),
            _ => Err(Error::NotSocket),
        }
    }

    /// Whether a description or a `/run/rhizo` entry holds a socket: what
    /// [`sockets`](Self::sockets) would find, asked on every fork and end
    /// of a cell, so the cell's files are never walked for it.
    pub fn has_sockets(&self) -> bool {
        self.sockets_held() > 0
    }

    /// How many [`sockets`](Self::sockets) would find, without the walk.
    pub fn sockets_held(&self) -> u32 {
        self.socket_descs + self.kept_sockets
    }

    /// The socket handles every description and every `/run/rhizo` entry
    /// holds, one reference each: the descriptions first, in order.
    pub fn sockets(&self) -> impl Iterator<Item = u32> + '_ {
        let descs = self.descs.iter().flatten().filter_map(|d| match d.target {
            Target::Socket(h) => Some(h),
            _ => None,
        });
        // Only entries holding sockets are worth a walk of `/run/rhizo`.
        let rhizo = self.rhizo.filter(|_| self.kept_sockets > 0);
        let kept = self
            .kept_inos_in(rhizo)
            .filter_map(|i| match self.inode(i).node {
                Node::Kept(Kept::Socket(h)) => Some(h),
                _ => None,
            });
        descs.chain(kept)
    }

    /// Replaces every socket handle `h` by `f(h)`, in the order
    /// [`sockets`](Self::sockets) gives them.
    pub fn map_sockets(&mut self, mut f: impl FnMut(u32) -> u32) {
        for d in self.descs.iter_mut().flatten() {
            if let Target::Socket(h) = &mut d.target {
                *h = f(*h);
            }
        }
        if self.kept_sockets == 0 {
            return;
        }
        let kept: Vec<Ino> = self.kept_inos().collect();
        for i in kept {
            if let Node::Kept(Kept::Socket(h)) = self.inode(i).node {
                let new = f(h);
                self.inode_mut(i).node = Node::Kept(Kept::Socket(new));
            }
        }
    }

    /// Makes descriptor `fd`, a socket's, refer to socket `handle` instead
    /// (a `connect` that reached a channel endpoint, design D10 of
    /// `add-cell-hierarchy`); returns the socket it referred to, whose
    /// reference the caller now holds.
    pub fn replace_socket(&mut self, fd: Fd, handle: u32) -> Result<u32> {
        match &mut self.desc_mut(fd)?.target {
            Target::Socket(h) => Ok(core::mem::replace(h, handle)),
            _ => Err(Error::NotSocket),
        }
    }

    /// Counts changes to pipes, event counters and `epoll` instances: data
    /// in or out, an end closed, an interest changed. Only the cell's own
    /// threads make them, so a thread waiting on one of these waits for
    /// another thread of its cell (design D3 of `add-socket-wait-queues`).
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Whether socket handles wait to be released.
    pub fn has_released(&self) -> bool {
        !self.own.released.is_empty()
    }

    /// The socket handles whose last description closed since the last
    /// call: the caller releases them.
    pub fn take_released(&mut self) -> Vec<u32> {
        core::mem::take(&mut self.own.released)
    }

    /// One description of `target` (not a file or socket) is gone.
    pub(crate) fn drop_end(&mut self, target: Target) {
        self.changes += 1;
        let i = match target {
            Target::Pipe(i, write) => {
                let Object::Pipe {
                    readers, writers, ..
                } = self.object_mut(i)
                else {
                    unreachable!("pipe descriptions refer to pipes")
                };
                if write {
                    *writers -= 1;
                } else {
                    *readers -= 1;
                }
                if *readers + *writers > 0 {
                    return;
                }
                self.pipes -= 1;
                i
            }
            Target::Event(i) | Target::Handle(i) => i,
            Target::Epoll(i) => {
                if let Object::Epoll(list) = self.object(i) {
                    self.interests -= list.len() as u64;
                }
                i
            }
            _ => return,
        };
        self.objects[i as usize] = None;
    }

    /// The pipe and end of `fd`.
    fn pipe_of(&self, fd: Fd) -> Result<(u32, bool)> {
        match self.desc(fd)?.target {
            Target::Pipe(i, write) => Ok((i, write)),
            _ => Err(Error::Invalid),
        }
    }

    /// Reads a pipe: hands `take` up to `len` bytes in pieces, consuming
    /// what it accepts. Empty: 0 once every write end is closed, `Again`
    /// before.
    #[inline(always)] // called from one place, on a gated path
    pub fn read_pipe(
        &mut self,
        fd: Fd,
        len: usize,
        take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<usize> {
        let (i, write) = self.pipe_of(fd)?;
        if write {
            return Err(Error::BadFd);
        }
        let Object::Pipe { data, writers, .. } = self.object(i) else {
            unreachable!("pipe descriptions refer to pipes")
        };
        if data.is_empty() {
            return if *writers == 0 {
                Ok(0)
            } else {
                Err(Error::Again)
            };
        }
        self.may_change_object(i)?;
        let Object::Pipe { data, .. } = self.object(i) else {
            unreachable!("pipe descriptions refer to pipes")
        };
        let mut done = 0;
        let (a, b) = data.as_slices();
        for piece in [a, b] {
            let n = piece.len().min(len - done);
            if n == 0 || !take(&piece[..n]) {
                break;
            }
            done += n;
        }
        if done > 0
            && let Object::Pipe { data, .. } = self.object_mut(i)
        {
            data.drain(..done);
            self.changes += 1;
        }
        Ok(done)
    }

    /// Writes a pipe: as many bytes as fit (a write of at most
    /// [`PIPE_BUF`] bytes whole or not at all); `Again` if none fit, `Pipe`
    /// once every read end is closed.
    #[inline(always)] // on a gated path
    pub fn write_pipe(&mut self, fd: Fd, bytes: &[u8]) -> Result<usize> {
        let (i, room) = self.room_of(fd)?;
        if room == 0 || (bytes.len() <= PIPE_BUF && room < bytes.len()) {
            return Err(Error::Again);
        }
        let n = room.min(bytes.len());
        if let Object::Pipe { data, .. } = self.object(i)
            && data.capacity() - data.len() < n
        {
            self.grow_pipe(i, n)?;
        }
        self.may_change_object(i)?;
        if let Object::Pipe { data, .. } = self.object_mut(i) {
            data.extend(&bytes[..n]);
        }
        self.changes += 1;
        Ok(n)
    }

    /// The bytes waiting in the pipe `fd` reads.
    pub fn pipe_bytes(&self, fd: Fd) -> Result<usize> {
        let (i, write) = self.pipe_of(fd)?;
        match self.object(i) {
            Object::Pipe { data, .. } if !write => Ok(data.len()),
            _ => Err(Error::BadFd),
        }
    }

    /// Bytes a write to pipe `fd` has room for; `Pipe` once every read end
    /// is closed.
    pub fn pipe_room(&self, fd: Fd) -> Result<usize> {
        self.room_of(fd).map(|(_, room)| room)
    }

    #[inline(always)]
    fn room_of(&self, fd: Fd) -> Result<(u32, usize)> {
        let (i, write) = self.pipe_of(fd)?;
        if !write {
            return Err(Error::BadFd);
        }
        let Object::Pipe { data, readers, .. } = self.object(i) else {
            unreachable!("pipe descriptions refer to pipes")
        };
        if *readers == 0 {
            return Err(Error::Pipe);
        }
        Ok((i, PIPE_CAP - data.len()))
    }

    fn event_of(&self, fd: Fd) -> Result<u32> {
        match self.desc(fd)?.target {
            Target::Event(i) => Ok(i),
            _ => Err(Error::Invalid),
        }
    }

    /// Reads an event counter: its value (cleared), or 1 (subtracted) for a
    /// semaphore; `Again` at 0.
    pub fn read_event(&mut self, fd: Fd) -> Result<u64> {
        let i = self.event_of(fd)?;
        let Object::Event { count, semaphore } = self.object(i) else {
            unreachable!("event descriptions refer to counters")
        };
        if *count == 0 {
            return Err(Error::Again);
        }
        let take = if *semaphore { 1 } else { *count };
        if let Object::Event { count, .. } = self.object_mut(i) {
            *count -= take;
        }
        self.changes += 1;
        Ok(take)
    }

    /// Adds `value` to an event counter; `Again` if it would pass
    /// `u64::MAX - 1`.
    pub fn write_event(&mut self, fd: Fd, value: u64) -> Result<()> {
        let i = self.event_of(fd)?;
        if value == u64::MAX {
            return Err(Error::Invalid);
        }
        let Object::Event { count, .. } = self.object(i) else {
            unreachable!("event descriptions refer to counters")
        };
        if count.checked_add(value).is_none_or(|c| c > u64::MAX - 1) {
            return Err(Error::Again);
        }
        if let Object::Event { count, .. } = self.object_mut(i) {
            *count += value;
        }
        self.changes += 1;
        Ok(())
    }

    /// The `poll` events of `fd`; `socket` gives those of a socket handle.
    pub fn poll(&self, fd: Fd, socket: &dyn Fn(u32) -> u32) -> Result<u32> {
        Ok(self.poll_target(self.desc(fd)?.target, socket, true))
    }

    fn poll_target(&self, target: Target, socket: &dyn Fn(u32) -> u32, nested: bool) -> u32 {
        match target {
            Target::Console | Target::Inode(_) | Target::View(_) | Target::Revoked => IN | OUT,
            Target::Socket(h) => socket(h),
            Target::Handle(_) => 0,
            Target::Pipe(i, write) => {
                let Object::Pipe {
                    data,
                    readers,
                    writers,
                } = self.object(i)
                else {
                    return 0;
                };
                match write {
                    false if *writers == 0 => HUP | if data.is_empty() { 0 } else { IN },
                    false => {
                        if data.is_empty() {
                            0
                        } else {
                            IN
                        }
                    }
                    true if *readers == 0 => OUT | ERR,
                    true => {
                        if data.len() < PIPE_CAP {
                            OUT
                        } else {
                            0
                        }
                    }
                }
            }
            Target::Event(i) => {
                let Object::Event { count, .. } = self.object(i) else {
                    return 0;
                };
                (if *count > 0 { IN } else { 0 }) | if *count < u64::MAX - 1 { OUT } else { 0 }
            }
            // Readable when one of its entries is ready (one level deep).
            Target::Epoll(i) => {
                let Object::Epoll(list) = self.object(i) else {
                    return 0;
                };
                let ready = nested
                    && list
                        .iter()
                        .any(|e| self.poll_listed(e, socket, false) & (e.events | ERR | HUP) != 0);
                if ready { IN } else { 0 }
            }
        }
    }

    /// The events of what `e`, an entry of a list, is of: whoever asks, it
    /// is open. An `epoll` instance in it is looked into if `nested`.
    pub fn poll_listed(&self, e: &Interest, socket: &dyn Fn(u32) -> u32, nested: bool) -> u32 {
        let desc = self.descs[usize::from(e.desc)].as_ref();
        self.poll_target(desc.expect("listed while open").target, socket, nested)
    }

    pub(crate) fn epoll_of(&self, fd: Fd) -> Result<u32> {
        match self.desc(fd)?.target {
            Target::Epoll(i) => Ok(i),
            _ => Err(Error::Invalid),
        }
    }

    /// `epoll_ctl`.
    pub fn epoll_ctl(
        &mut self,
        epfd: Fd,
        op: EpollOp,
        fd: Fd,
        events: u32,
        data: u64,
    ) -> Result<()> {
        let i = self.epoll_of(epfd)?;
        let d = self.description(fd)?;
        let &Desc { target, flags, .. } = self.desc(fd)?;
        if flags & O_PATH_FLAG != 0 {
            return Err(Error::BadFd);
        }
        if fd == epfd {
            return Err(Error::Invalid);
        }
        if let Target::Inode(_) | Target::View(_) | Target::Revoked = target {
            return Err(Error::Perm); // regular files and directories
        }
        self.may_change_object(i)?;
        self.changes += 1;
        let Object::Epoll(list) = self.object_mut(i) else {
            unreachable!("epoll descriptions refer to epoll instances")
        };
        let new = Interest::new(fd, d, events, data);
        let at = (list.iter()).position(|e| (e.fd, e.desc) == (new.fd, new.desc));
        match (op, at) {
            (EpollOp::Add, Some(_)) => Err(Error::Exists),
            (EpollOp::Add, None) => {
                list.push(new);
                self.interests += 1;
                Ok(())
            }
            (_, None) => Err(Error::NotFound),
            (EpollOp::Modify, Some(at)) => {
                list[at] = new;
                Ok(())
            }
            (EpollOp::Delete, Some(at)) => {
                list.remove(at);
                trim(list);
                self.interests -= 1;
                Ok(())
            }
        }
    }

    /// The interest list of `epoll` instance `epfd`.
    pub fn epoll_interests(&self, epfd: Fd) -> Result<&[Interest]> {
        let i = self.epoll_of(epfd)?;
        match self.object(i) {
            Object::Epoll(list) => Ok(list),
            _ => Err(Error::Invalid),
        }
    }

    /// Whether the interest list of `epfd` can be changed: the memory
    /// [`epoll_mask`](Self::epoll_mask) and
    /// [`epoll_rotate`](Self::epoll_rotate) take, copied here.
    pub fn own_epoll(&mut self, epfd: Fd) -> Result<()> {
        let i = self.epoll_of(epfd)?;
        self.may_change_object(i)?;
        self.object_mut(i);
        Ok(())
    }

    /// Takes the event of one-shot entry `of`, unless another process took
    /// it, removed the entry or changed it since: only `keep` of what it
    /// asks for stays.
    pub fn epoll_claim(&mut self, epfd: Fd, of: &Interest, keep: u32) -> bool {
        let listed = (self.epoll_interests(epfd)).is_ok_and(|list| list.contains(of));
        listed && self.epoll_mask(epfd, of, keep).is_ok()
    }

    /// Undoes [`epoll_claim`](Self::epoll_claim), if the entry is as that
    /// left it.
    pub fn epoll_unclaim(&mut self, epfd: Fd, of: &Interest, kept: u32) {
        let Ok(i) = self.epoll_of(epfd) else { return };
        if let Object::Epoll(list) = self.object_mut(i)
            && let Some(e) = list.iter_mut().find(|e| (e.fd, e.desc) == (of.fd, of.desc))
            && (e.events, e.data) == (of.events & kept, of.data)
        {
            e.events = of.events;
            self.changes += 1;
        }
    }

    /// Keeps only the flags `keep` of `epfd`'s entry `of` (a one-shot entry
    /// after it fired).
    pub fn epoll_mask(&mut self, epfd: Fd, of: &Interest, keep: u32) -> Result<()> {
        let i = self.epoll_of(epfd)?;
        if let Object::Epoll(list) = self.object_mut(i)
            && let Some(e) = list.iter_mut().find(|e| (e.fd, e.desc) == (of.fd, of.desc))
        {
            e.events &= keep;
        }
        Ok(())
    }

    /// Moves the first `n` entries of `epfd` behind the others, so that the
    /// next wait looks at those first.
    pub fn epoll_rotate(&mut self, epfd: Fd, n: usize) -> Result<()> {
        let i = self.epoll_of(epfd)?;
        if let Object::Epoll(list) = self.object_mut(i) {
            let n = n.min(list.len());
            list.rotate_left(n);
        }
        Ok(())
    }

    /// Which interests go as the process closes the descriptors `gone`: in a
    /// crew those in descriptions that end so, as on Linux; in a cell of one
    /// process all that name one of them.
    pub(crate) fn interests_gone<G: Fn(Fd) -> bool>(
        &self,
        gone: G,
    ) -> impl Fn(&Interest) -> bool + use<G> {
        let mut left = Vec::new();
        if self.own.crew != 0 && self.interests > 0 {
            left.extend(self.descs.iter().map(|d| d.as_ref().map_or(0, |d| d.refs)));
            let closed = (0..).zip(&self.own.fds).filter(|&(fd, _)| gone(fd));
            closed
                .filter_map(|(_, slot)| *slot)
                .for_each(|(d, _)| left[d as usize] -= 1);
        }
        let alone = !self.own.others;
        move |e| left.get(usize::from(e.desc)) == Some(&0) || alone && gone(e.fd())
    }

    /// Drops the interests of the descriptors `gone`, about to close, from
    /// every list ([`interests_gone`](Self::interests_gone)).
    pub(crate) fn forget_interests(&mut self, gone: impl Fn(Fd) -> bool) {
        if self.interests == 0 {
            return;
        }
        let gone = self.interests_gone(gone);
        for i in 0..self.objects.len() {
            let listed = matches!(
                self.objects[i].as_deref(),
                Some(Object::Epoll(list)) if list.iter().any(&gone)
            );
            if listed && let Object::Epoll(list) = self.object_mut(i as u32) {
                let before = list.len();
                list.retain(|e| !gone(e));
                let forgot = before - list.len();
                trim(list);
                self.interests -= forgot as u64;
            }
        }
    }

    /// `bind` of a Unix socket: creates a file of type socket at `path`
    /// holding `name` (`Exists` if the path exists).
    pub fn bind_name(&mut self, dirfd: Option<Fd>, path: &[u8], name: u64) -> Result<()> {
        let path = &*self.plain(dirfd, path, false)?;
        if let view::Route::View { .. } = self.route(dirfd, path)? {
            return Err(Error::Perm); // a volume holds files and directories only
        }
        let (dir, last) = self.parent_of(dirfd, path)?;
        let last = last.ok_or(Error::Exists)?;
        if self.kept_dir(dir) || self.snapshot_of(dir).is_some() {
            return Err(Error::ReadOnly);
        }
        let Node::Dir { entries, .. } = &self.inode(dir).node else {
            return Err(Error::NotDir);
        };
        if self.named(dir, entries, last).is_some() {
            return Err(Error::Exists);
        }
        self.may_change(&[dir])?;
        let ino = self.alloc_inode(Inode {
            links: 1,
            node: Node::Socket(name),
        })?;
        self.link(dir, last, ino);
        Ok(())
    }

    /// The name number of the Unix socket file at `path` (`Refused` if
    /// the file is not a socket).
    pub fn socket_name(&self, dirfd: Option<Fd>, path: &[u8]) -> Result<u64> {
        let path = &*self.plain(dirfd, path, true)?;
        if let view::Route::View { .. } = self.route(dirfd, path)? {
            return Err(Error::Refused);
        }
        match self.inode(self.lookup(dirfd, path)?).node {
            Node::Socket(name) if name != 0 => Ok(name),
            _ => Err(Error::Refused),
        }
    }

    /// The name numbers of the Unix socket files.
    pub fn socket_names(&self) -> impl Iterator<Item = u64> + '_ {
        self.inodes.iter().flatten().filter_map(|i| match i.node {
            Node::Socket(name) if name != 0 => Some(name),
            _ => None,
        })
    }

    /// Replaces every socket file's name number `n` by `f(n)`.
    pub fn map_socket_names(&mut self, mut f: impl FnMut(u64) -> u64) {
        for i in 0..self.inodes.len() {
            let name = match self.inodes[i].as_deref() {
                Some(Inode {
                    node: Node::Socket(name),
                    ..
                }) => *name,
                _ => continue,
            };
            let new = f(name);
            if new != name {
                self.inode_mut(i as Ino).node = Node::Socket(new);
            }
        }
    }
}
