//! A scoped client's `save` or `load` (change `scoped-transfers`, design
//! D1): the kernel connects to a listener of the relay's, never to an
//! address the client names, and the bytes go to or come from a file or a
//! pipe the client passed with its request. They stop on the way in a file
//! of the relay's (change `take-transfers-first`): the kernel never waits
//! for the client's descriptor.

use super::{Client, Scope, lock, refusal};
use crate::audit;
use rhizo_control::audit::Kind;
use rhizo_control::{Error, Frame, Host, Message, Request, encode_frame_as};
use std::cell::Cell;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use xtask::control::{TRANSFER_WAIT, Transfer};
use xtask::vmm::Vmm;

/// Most transfers one `rhizo scope` runs at once, over all its clients.
pub const MOST: usize = 4;

/// Longest a save waits for its record to be in the audit log.
const RECORD_WAIT: Duration = Duration::from_secs(1);

/// Bytes copied at a time.
const CHUNK: usize = 64 << 10;

/// What transfers leave free where the relay's files are, for the audit log
/// beside them: four of its files, which are 64 MiB each.
pub const MARGIN: u64 = 256 << 20;

/// Bytes the relay writes between two looks at what is free.
const STRETCH: u64 = 1 << 20;

/// What a request transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The bytes of a save of this cell, to the client.
    Save(u32),
    /// The bytes a `load` announces, from it.
    Load(u64),
}

/// The host address of a request that transfers, and what.
pub fn endpoint(request: &mut Request) -> Option<(&mut Host, What)> {
    match request {
        Request::Save { cell, host, .. }
        | Request::SaveTree { cell, host }
        | Request::SaveViews { cell, host } => Some((host, What::Save(*cell))),
        Request::Load { host, size, .. } => Some((host, What::Load(*size))),
        _ => None,
    }
}

/// A transfer whose request the kernel has, as the relay of its client holds
/// it: dropping it wakes the transfer's thread.
#[derive(Debug)]
pub struct Running {
    _signal: UnixStream,
    reply: Arc<Mutex<Option<Frame>>>,
}

impl Running {
    /// The kernel's reply, which the transfer's thread gives to the client.
    pub fn replied(self, reply: Frame) {
        *lock(&self.reply) = Some(reply);
    }
}

/// A place among so many, given back when it is dropped.
pub(super) struct Slot(Arc<AtomicUsize>);

impl Slot {
    pub(super) fn take(slots: &Arc<AtomicUsize>, most: usize) -> Option<Self> {
        let one_more = |n| (n < most).then_some(n + 1);
        slots
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, one_more)
            .ok()?;
        Some(Self(Arc::clone(slots)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A client's request that transfers, and under what it asked.
pub(super) struct Asked {
    pub version: u8,
    pub id: u32,
    pub request: Request,
    pub what: What,
}

/// Starts the transfer of `client`'s request between the kernel of the VM
/// and `passed`, in a thread that answers the request. The kernel is asked
/// for a save at once, and for a load only once the thread has its bytes.
pub(super) fn start(
    to: &Arc<Client>,
    of: &Arc<Scope>,
    client: &UnixStream,
    passed: OwnedFd,
    asked: Asked,
) -> Result<(), (Error, String)> {
    let busy = || (Error::Failed, "too many transfers at once".into());
    let slot = Slot::take(&of.slots, MOST).ok_or_else(busy)?;
    let load = matches!(asked.what, What::Load(_));
    if let What::Load(size) = asked.what
        && size > of.memory
    {
        let why = format!("a load of {size} bytes, and the VM has {}", of.memory);
        return Err((Error::NoMemory, why));
    }
    let file = usable(passed, load).map_err(|why| (Error::Invalid, why))?;
    let at = |e: io::Error| (Error::Failed, format!("cannot start the transfer: {e}"));
    let own = Own::new(&of.dir, of.free).map_err(at)?;
    own.room().map_err(|e| no_room(&e))?;
    let (signal, ended) = UnixStream::pair().map_err(at)?;
    let reply = Arc::default();
    let running = Running {
        _signal: signal,
        reply: Arc::clone(&reply),
    };
    let watched = Watched {
        client: client.try_clone().map_err(at)?,
        ended: Some(ended),
    };
    let (to, of) = (Arc::clone(to), Arc::clone(of));
    let id = asked.id;
    // The thread owns the listener, the connection, the client's descriptor
    // and the relay's file: all are gone before it answers.
    let spawn = |run: Box<dyn FnOnce() -> Result<Option<Frame>, Failed> + Send>| {
        let to = Arc::clone(&to);
        thread::Builder::new()
            .spawn(move || {
                let answer = match run() {
                    Ok(Some(f)) => encode_frame_as(f.version, f.kind, f.id, &f.payload),
                    Ok(None) => return,
                    Err((error, why)) => refusal(error, &why).encode(id),
                };
                let mut back = lock(&to.back);
                // Its next transfer finds the place free.
                drop(slot);
                let _ = back.write_all(&answer);
            })
            .map(drop)
            .map_err(at)
    };
    let transfer = Moving {
        watched,
        reply,
        file,
        own,
    };
    match asked.what {
        What::Load(size) => {
            let to = Arc::clone(&to);
            spawn(Box::new(move || {
                transfer.load(size, of.vmm, |host| to.ask(&of, asked, host, running))
            }))
        }
        What::Save(cell) => {
            let listener = Transfer::new(of.vmm).map_err(|why| (Error::Failed, why))?;
            let host = listener.host;
            let log = of.log.as_ref();
            let record = log.map(|log| Record::new(log, of.root, cell, &host));
            let most = of.memory;
            spawn(Box::new(move || transfer.save(listener, record, most)))?;
            to.ask(&of, asked, host, running)
        }
    }
}

/// Why a request fails.
type Failed = (Error, String);

/// A file of the relay's for a transfer's bytes, that no path names: in the
/// state directory, which its user alone reaches. It takes no byte that
/// would leave less than [`MARGIN`] free there.
struct Own {
    file: File,
    free: fn(&File) -> io::Result<u64>,
    /// Bytes it takes before the next look at what is free.
    left: Cell<u64>,
}

impl Own {
    fn new(dir: &Path, free: fn(&File) -> io::Result<u64>) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("transfer-{}-{n}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        std::fs::remove_file(&path)?;
        Ok(Self {
            file,
            free,
            left: Cell::new(0),
        })
    }

    /// Whether it may take [`STRETCH`] bytes more.
    fn room(&self) -> io::Result<()> {
        if (self.free)(&self.file)? < MARGIN + STRETCH {
            let why = format!("less than {} MiB would be left free", MARGIN >> 20);
            return Err(io::Error::new(ErrorKind::StorageFull, why));
        }
        Ok(())
    }
}

impl AsRawFd for Own {
    fn as_raw_fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }
}

impl Read for &Own {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.file).read(buf)
    }
}

impl Write for &Own {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.left.get() == 0 {
            self.room()?;
            self.left.set(STRETCH);
        }
        let most = buf.len().min(self.left.get() as usize);
        let n = (&self.file).write(&buf[..most])?;
        self.left.set(self.left.get() - n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The bytes a process without privileges may still write where `file` is.
pub(super) fn free(file: &File) -> io::Result<u64> {
    // SAFETY: a `statvfs` of zeros is a valid one.
    let mut found: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is open, and the call writes `found` alone.
    if unsafe { libc::fstatvfs(file.as_raw_fd(), &mut found) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(found.f_bavail.saturating_mul(found.f_frsize))
}

/// The kernel's record of a save still to be asked for (design D7 of
/// `record-saves-in-the-kernel`).
pub(super) struct Record {
    log: PathBuf,
    /// Where the log ended: a record before it is another save's, whose
    /// port was the same.
    from: audit::Place,
    cell: u32,
    to: String,
}

impl Record {
    pub(super) fn new(log: &Path, root: u32, cell: u32, host: &Host) -> Self {
        let [a, b, c, d] = host.ip;
        Self {
            log: log.to_path_buf(),
            from: audit::end(log),
            cell,
            to: format!(", to {a}.{b}.{c}.{d}:{}, scoped to cell {root}", host.port),
        }
    }

    /// Whether the log takes it within [`RECORD_WAIT`]: it left the kernel
    /// before the kernel connected.
    pub(super) fn written(self) -> bool {
        let of = format!(" of cell {}, ", self.cell);
        let filter = audit::Filter {
            kind: Some(Kind::Saved),
            ..audit::Filter::default()
        };
        let deadline = Instant::now() + RECORD_WAIT;
        let mut from = self.from;
        loop {
            match audit::tail(&self.log, &filter, from) {
                Ok((new, _)) if new.iter().any(|l| l.contains(&of) && l.ends_with(&self.to)) => {
                    return true;
                }
                Ok((_, read)) => from = read,
                Err(_) => return false,
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The client's descriptor, ready to be read (`load`) or written: a
/// regular file as it came, or a pipe opened again without blocking. Its
/// own descriptor of the pipe cannot be set so (the client shares its
/// flags), and another holder of the pipe may empty or fill it between a
/// `poll` and what follows.
fn usable(passed: OwnedFd, load: bool) -> Result<File, String> {
    use std::os::unix::fs::FileTypeExt;
    let at = |e: io::Error| format!("the descriptor of the transfer: {e}");
    // SAFETY: `F_GETFL` only reads the flags of a descriptor open here.
    let flags = unsafe { libc::fcntl(passed.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(at(io::Error::last_os_error()));
    }
    // Opening it again must give no right the client did not pass.
    let other = if load { libc::O_WRONLY } else { libc::O_RDONLY };
    if flags & libc::O_ACCMODE == other || flags & libc::O_PATH != 0 {
        let what = if load { "read" } else { "written" };
        return Err(format!("the descriptor of the transfer cannot be {what}"));
    }
    let file = File::from(passed);
    let kind = file.metadata().map_err(at)?.file_type();
    if kind.is_file() {
        return Ok(file);
    }
    if !kind.is_fifo() {
        return Err("the descriptor of the transfer is no file or pipe".into());
    }
    std::fs::OpenOptions::new()
        .read(load)
        .write(!load)
        .custom_flags(libc::O_NONBLOCK)
        .open(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .map_err(at)
}

/// What ends a transfer whatever it waits for.
struct Watched {
    /// The client's connection to the relay.
    client: UnixStream,
    /// Closed at the other end once the kernel replied, or never will;
    /// `None` when that is no end.
    ended: Option<UnixStream>,
}

/// Why a copy stopped before its end.
enum Stop {
    /// The client or the kernel's request is gone.
    Gone,
    Read(io::Error, u64),
    Write(io::Error),
}

impl Watched {
    /// Waits for `events` on `fd`, if not negative; `false` when the client
    /// or the kernel's request is gone, or `wait` passed.
    fn poll(&self, fd: RawFd, events: i16, wait: i32) -> bool {
        let on = |fd, events| libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // A negative descriptor is passed over.
        let mut set = [
            on(self.client.as_raw_fd(), 0),
            on(self.ended.as_ref().map_or(-1, |e| e.as_raw_fd()), 0),
            on(fd, events),
        ];
        loop {
            // SAFETY: `set` is an array of `set.len()` entries this call
            // may write, whose descriptors the caller and `self` hold open.
            let n = unsafe { libc::poll(set.as_mut_ptr(), set.len() as libc::nfds_t, wait) };
            if n < 0 && io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                continue;
            }
            let closed = libc::POLLHUP | libc::POLLERR;
            return n > 0 && set[..2].iter().all(|p| p.revents & closed == 0);
        }
    }

    /// The kernel's connection to `transfer`.
    fn connection(&self, transfer: &Transfer) -> Option<TcpStream> {
        let deadline = Instant::now() + TRANSFER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if !self.poll(transfer.as_raw_fd(), libc::POLLIN, left.as_millis() as i32) {
                return None;
            }
            if let Some(kernel) = transfer.admit().ok()? {
                kernel.set_nonblocking(true).ok()?;
                return Some(kernel);
            }
        }
    }

    /// Copies `from` to `to` until its end, or `most` bytes; returns how
    /// many.
    fn copy<R: AsRawFd, W: AsRawFd>(&self, from: &R, to: &W, most: u64) -> Result<u64, Stop>
    where
        for<'a> &'a R: Read,
        for<'a> &'a W: Write,
    {
        let (mut from_, mut to_) = (from, to);
        let mut buf = vec![0; CHUNK];
        let mut copied = 0;
        while copied < most {
            if !self.poll(from.as_raw_fd(), libc::POLLIN, -1) {
                return Err(Stop::Gone);
            }
            let room = CHUNK.min(usize::try_from(most - copied).unwrap_or(CHUNK));
            let n = match from_.read(&mut buf[..room]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if again(&e) => continue,
                Err(e) => return Err(Stop::Read(e, copied)),
            };
            let mut left = &buf[..n];
            while !left.is_empty() {
                if !self.poll(to.as_raw_fd(), libc::POLLOUT, -1) {
                    return Err(Stop::Gone);
                }
                match to_.write(left) {
                    Ok(n) => left = &left[n..],
                    Err(e) if again(&e) => {}
                    Err(e) => return Err(Stop::Write(e)),
                }
            }
            copied += n as u64;
        }
        Ok(copied)
    }
}

/// A transfer, as its thread holds it.
struct Moving {
    watched: Watched,
    /// Where the kernel's reply is once `watched` tells of it.
    reply: Arc<Mutex<Option<Frame>>>,
    /// The client's descriptor.
    file: File,
    own: Own,
}

/// The relay's own file took no more.
fn no_room(e: &io::Error) -> Failed {
    let why = format!("no room on the host for the transfer: {e}");
    (Error::Failed, why)
}

impl Moving {
    /// Takes the `size` bytes a load announced from the client, then has
    /// the kernel asked with `ask`, and gives them to it. Returns the
    /// kernel's reply, or `None` if the client or the VM is gone.
    fn load(
        mut self,
        size: u64,
        vmm: Vmm,
        ask: impl FnOnce(Host) -> Result<(), Failed>,
    ) -> Result<Option<Frame>, Failed> {
        let failed = |why| Err((Error::Failed, why));
        match self.watched.copy(&self.file, &self.own, size) {
            Ok(n) if n == size => {}
            Ok(n) => return failed(format!("the descriptor ended after {n} of {size} bytes")),
            Err(Stop::Gone) => return Ok(None),
            Err(Stop::Read(e, n)) => return failed(format!("the descriptor: {e} after {n} bytes")),
            Err(Stop::Write(e)) => return Err(no_room(&e)),
        }
        self.own.file.rewind().map_err(|e| no_room(&e))?;
        let listener = Transfer::new(vmm).map_err(|why| (Error::Failed, why))?;
        ask(listener.host)?;
        if let Some(kernel) = self.watched.connection(&listener) {
            // Whatever ends it early, the kernel's reply says so.
            let _ = self.watched.copy(&self.own, &kernel, size);
        }
        drop(listener);
        Ok(self.replied())
    }

    /// Takes a save's bytes from the kernel, `most` at most and once its
    /// `record` is in the log, then gives them to the client. Returns the
    /// kernel's reply, or `None` if the client or the VM is gone.
    fn save(
        mut self,
        listener: Transfer,
        record: Option<Record>,
        most: u64,
    ) -> Result<Option<Frame>, Failed> {
        let failed = |why: &str| Err((Error::Failed, why.into()));
        let taken = match self.watched.connection(&listener) {
            None => Ok(()),
            Some(_) if !record.is_none_or(|r| r.written()) => {
                let why = "the audit log did not take the record";
                eprintln!("rhizo: a save is refused: {why}");
                failed(why)
            }
            Some(kernel) => match self.watched.copy(&kernel, &self.own, most + 1) {
                Ok(n) if n > most => failed("the save is larger than the VM's memory"),
                Err(Stop::Write(e)) => Err(no_room(&e)),
                // The kernel's reply says why it was not whole.
                _ => Ok(()),
            },
        };
        drop(listener);
        // Its connection is closed: the kernel, which waits for that,
        // replies.
        let Some(reply) = self.replied() else {
            return Ok(None);
        };
        taken?;
        if !matches!(Message::decode(&reply), Ok(Message::Done { .. })) {
            return Ok(Some(reply));
        }
        self.own.file.rewind().map_err(|e| no_room(&e))?;
        self.watched.ended = None; // the kernel's part is over
        match self.watched.copy(&self.own, &self.file, u64::MAX) {
            Ok(_) => Ok(Some(reply)),
            Err(Stop::Gone) => Ok(None),
            Err(Stop::Read(e, _)) => Err(no_room(&e)),
            Err(Stop::Write(e)) => {
                Err((Error::Failed, format!("the descriptor took no more: {e}")))
            }
        }
    }

    /// Waits for the kernel's reply; `None` if the client or the VM is
    /// gone.
    fn replied(&self) -> Option<Frame> {
        self.watched.poll(-1, 0, -1);
        lock(&self.reply).take()
    }
}

fn again(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

/// Reads what `client` sent into `buf`, and the descriptors that came with
/// it.
pub fn receive(client: &UnixStream, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    // Room for a message of a few descriptors, aligned as its header: the
    // system closes those that do not fit.
    let mut control = [0u64; 4];
    // SAFETY: an all-zero `msghdr` is a valid one that names nothing.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = size_of_val(&control) as _;
    // SAFETY: `msg` names `buf` and `control`, both writable for the
    // lengths it gives and alive through the call.
    let n = unsafe { libc::recvmsg(client.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
    let Ok(n) = usize::try_from(n) else {
        return Err(io::Error::last_os_error());
    };
    let mut passed = Vec::new();
    // SAFETY: the system wrote `msg_controllen` bytes of whole control
    // messages in `control`, which the macros walk; the data of a
    // `SCM_RIGHTS` one is descriptors, unaligned, that are now this
    // process's and nobody else's.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let len = (*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let data = libc::CMSG_DATA(c).cast::<RawFd>();
                for i in 0..len / size_of::<RawFd>() {
                    passed.push(OwnedFd::from_raw_fd(data.add(i).read_unaligned()));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    Ok((n, passed))
}
