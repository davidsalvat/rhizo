//! A scoped client's `save` or `load` (change `scoped-transfers`, design
//! D1): the kernel connects to a listener of the relay's, never to an
//! address the client names, and the bytes go to or come from a file or a
//! pipe the client passed with its request.

use super::Scope;
use crate::audit;
use rhizo_control::audit::Kind;
use rhizo_control::{Error, Host, Request};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use xtask::control::{TRANSFER_WAIT, Transfer};

/// Most transfers one `rhizo scope` runs at once, over all its clients.
pub const MOST: usize = 4;

/// Longest a save waits for its record to be in the audit log.
const RECORD_WAIT: Duration = Duration::from_secs(1);

/// Bytes copied at a time.
const CHUNK: usize = 64 << 10;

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

/// A transfer under way, as the relay of its client holds it until the
/// kernel's reply: dropping it ends the transfer's thread.
#[derive(Debug)]
pub struct Running {
    _signal: UnixStream,
    failure: Arc<Mutex<Option<String>>>,
}

impl Running {
    /// Why the client's descriptor ended the transfer, if it did: what its
    /// request is answered instead of the kernel's reply.
    pub fn failure(&self) -> Option<String> {
        let failure = self.failure.lock();
        failure.unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// A place among the [`MOST`], given back when it is dropped.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(slots: &Arc<AtomicUsize>) -> Option<Self> {
        let one_more = |n| (n < MOST).then_some(n + 1);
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

/// Starts the transfer of `client`'s request between the kernel of the VM
/// and `passed`. Returns where the kernel is to connect.
pub(super) fn start(
    of: &Scope,
    client: &UnixStream,
    passed: OwnedFd,
    what: What,
) -> Result<(Host, Running), (Error, String)> {
    let busy = || (Error::Failed, "too many transfers at once".into());
    let slot = Slot::take(&of.slots).ok_or_else(busy)?;
    let load = matches!(what, What::Load(_));
    let file = usable(passed, load).map_err(|why| (Error::Invalid, why))?;
    let transfer = Transfer::new(of.vmm).map_err(|why| (Error::Failed, why))?;
    let host = transfer.host;
    let record = match (what, &of.log) {
        (What::Save(cell), Some(log)) => Some(Record::new(log, of.root, cell, &host)),
        _ => None,
    };
    let at = |e: io::Error| (Error::Failed, format!("cannot start the transfer: {e}"));
    let (signal, ended) = UnixStream::pair().map_err(at)?;
    let client = client.try_clone().map_err(at)?;
    let failure = Arc::new(Mutex::new(None));
    let running = Running {
        _signal: signal,
        failure: Arc::clone(&failure),
    };
    // It owns the listener, the connection and the client's descriptor:
    // all are gone when it returns, and its slot after them.
    thread::Builder::new()
        .spawn(move || {
            let _slot = slot;
            let transfer = transfer;
            let watched = Watched { client, ended };
            let Some(kernel) = watched.connection(&transfer) else {
                return;
            };
            let copied = match what {
                What::Load(size) => watched.load(&kernel, file, size),
                What::Save(_) => match record.is_none_or(|r| r.written()) {
                    true => watched.save(&kernel, file),
                    false => {
                        let why = "the audit log did not take the record";
                        eprintln!("rhizo: a save is refused: {why}");
                        Err(why.into())
                    }
                },
            };
            // Before the kernel's connection closes, and so before its
            // reply comes.
            if let Err(why) = copied {
                *failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
            }
        })
        .map_err(at)?;
    Ok((host, running))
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
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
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
    /// Closed at the other end once the kernel replied.
    ended: UnixStream,
}

impl Watched {
    /// Waits for one of `events`, on the listener or the kernel's
    /// connection `kernel` and on the client's `file`; `false` when the
    /// client, the kernel's request or its connection is gone, or `wait`
    /// passed.
    fn poll(&self, kernel: (RawFd, i16), file: Option<(RawFd, i16)>, wait: i32) -> bool {
        let on = |fd, events| libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // A negative descriptor is passed over.
        let file = file.unwrap_or((-1, 0));
        let mut set = [
            on(self.client.as_raw_fd(), 0),
            on(self.ended.as_raw_fd(), 0),
            on(kernel.0, kernel.1),
            on(file.0, file.1),
        ];
        loop {
            // SAFETY: `set` is an array of `set.len()` entries this call
            // may write, whose descriptors the caller and `self` hold open.
            let n = unsafe { libc::poll(set.as_mut_ptr(), set.len() as libc::nfds_t, wait) };
            if n < 0 && io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                continue;
            }
            let closed = libc::POLLHUP | libc::POLLERR | libc::POLLRDHUP;
            return n > 0 && set[..3].iter().all(|p| p.revents & closed == 0);
        }
    }

    /// The kernel's connection to `transfer`.
    fn connection(&self, transfer: &Transfer) -> Option<TcpStream> {
        let deadline = Instant::now() + TRANSFER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let listener = (transfer.as_raw_fd(), libc::POLLIN);
            if !self.poll(listener, None, left.as_millis() as i32) {
                return None;
            }
            if let Some(kernel) = transfer.admit().ok()? {
                kernel.set_nonblocking(true).ok()?;
                return Some(kernel);
            }
        }
    }

    /// Copies what the kernel sends to `file`, until it closes. An error
    /// says why the client has not every byte the kernel sent.
    fn save(&self, mut kernel: &TcpStream, mut file: File) -> Result<(), String> {
        let mut buf = vec![0; CHUNK];
        loop {
            if !self.poll((kernel.as_raw_fd(), libc::POLLIN), None, -1) {
                return Ok(()); // the kernel's reply says why
            }
            let n = match kernel.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(e) if again(&e) => continue,
                Err(_) => return Ok(()),
            };
            let mut left = &buf[..n];
            while !left.is_empty() {
                let writable = (file.as_raw_fd(), libc::POLLOUT);
                if !self.poll((kernel.as_raw_fd(), 0), Some(writable), -1) {
                    return Ok(());
                }
                match file.write(left) {
                    Ok(n) => left = &left[n..],
                    Err(e) if again(&e) => {}
                    Err(e) => return Err(format!("the descriptor took no more: {e}")),
                }
            }
        }
    }

    /// Copies `size` bytes of `file` to the kernel, or until it closes. An
    /// error says why there were not as many.
    fn load(&self, mut kernel: &TcpStream, mut file: File, size: u64) -> Result<(), String> {
        let mut buf = vec![0; CHUNK];
        let mut sent = 0;
        // The kernel sends nothing: it only closes, when it gives up.
        let closes = |events| (kernel.as_raw_fd(), events | libc::POLLRDHUP);
        while sent < size {
            let readable = (file.as_raw_fd(), libc::POLLIN);
            if !self.poll(closes(0), Some(readable), -1) {
                return Ok(());
            }
            let most = CHUNK.min(usize::try_from(size - sent).unwrap_or(CHUNK));
            let n = match file.read(&mut buf[..most]) {
                Ok(0) => {
                    return Err(format!("the descriptor ended after {sent} of {size} bytes"));
                }
                Ok(n) => n,
                Err(e) if again(&e) => continue,
                Err(e) => return Err(format!("the descriptor: {e} after {sent} bytes")),
            };
            let mut left = &buf[..n];
            while !left.is_empty() {
                if !self.poll(closes(libc::POLLOUT), None, -1) {
                    return Ok(());
                }
                match kernel.write(left) {
                    Ok(n) => left = &left[n..],
                    Err(e) if again(&e) => {}
                    Err(_) => return Ok(()),
                }
            }
            sent += n as u64;
        }
        Ok(())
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
