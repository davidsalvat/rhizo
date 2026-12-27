//! `rhizo scope N --socket PATH` (spec `control-plane`, scoped host
//! access; design D14 of `add-cell-hierarchy`): serves on PATH the control
//! protocol limited to cell N's subtree, until it is interrupted. Each
//! client gets its own connection to the VM's server, and every request it
//! sends goes on as `scoped {N, request}`: the kernel refuses any whose
//! target is outside the subtree, that moves a cell out of it, or that
//! widens a policy or a limit, and, unless it was started with `--save`,
//! every save. Replies come back as they are. A `save` or
//! a `load` goes on with an address of the relay's own in place of the
//! client's, and its bytes through a descriptor the client passes
//! ([`transfer`]).

pub mod transfer;

use crate::client::{spoken, upgrade};
use crate::state::{Dir, Info};
use rhizo_control::{Decoder, Error, Frame, Item, Message, Request, encode_frame_as};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
pub(crate) use transfer::free;
use transfer::{Running, Slot};
use xtask::vmm::Vmm;

/// Most clients one `rhizo scope` serves at once: each costs a thread here
/// and one in the VM's server.
const CLIENTS: usize = 64;

/// The client's `request` as one scoped to host cell `root`'s subtree, or
/// its refusal. Its identifier stays: the client's connection to the server
/// is its own.
fn wrap(version: u8, id: u32, request: Request, of: &Scope) -> Result<Vec<u8>, Error> {
    // A scoped request inside is the kernel's to refuse (never nested).
    Request::Scoped {
        root: of.root,
        save: of.save,
        request: Box::new(request),
    }
    .encode_as(version, id)
}

fn refusal(error: Error, why: &str) -> Message {
    Message::Failed {
        ns: 0,
        error,
        message: why.as_bytes().to_vec(),
    }
}

/// Listens on `socket` for its user alone, whatever the umask. A socket of
/// this user nobody listens on, left by a server that was killed, is
/// replaced; whatever else is there stays, and is an error. Once per
/// process, before its threads: the umask is the process's, so two at once
/// could leave it at 077, or make a socket open to others for a moment.
pub fn listen(socket: &Path) -> Result<UnixListener, String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    let at = |why: String| format!("cannot listen on {}: {why}", socket.display());
    if let Ok(there) = std::fs::symlink_metadata(socket) {
        // SAFETY: `geteuid` only returns a number.
        let ours = there.uid() == unsafe { libc::geteuid() };
        if !there.file_type().is_socket() || !ours {
            return Err(at("a file that is no socket of yours is there".into()));
        }
        match UnixStream::connect(socket) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
            _ => return Err(at("another server listens there".into())),
        }
        std::fs::remove_file(socket).map_err(|e| at(e.to_string()))?;
    }
    // Its user's alone from the start, not only once its mode is set.
    // SAFETY: `umask` only swaps the process's file mode mask.
    let mask = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(socket);
    // SAFETY: as above.
    unsafe { libc::umask(mask) };
    let listener = listener.map_err(|e| at(e.to_string()))?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| at(e.to_string()))?;
    Ok(listener)
}

/// What one `rhizo scope` serves, for all its clients.
struct Scope {
    root: u32,
    /// Its clients may save the cells (design D5 of
    /// `record-saves-in-the-kernel`).
    save: bool,
    vmm: Vmm,
    /// The audit log, where the kernel's record of each save is looked for
    /// before its client gets a byte (design D7); not looked for if
    /// `None`.
    log: Option<PathBuf>,
    /// Where the bytes of a transfer are kept on their way: a directory
    /// its user alone reaches.
    dir: PathBuf,
    /// The bytes free where a file is ([`transfer::free`]).
    free: fn(&std::fs::File) -> std::io::Result<u64>,
    /// The VM's memory in bytes: no transfer is larger.
    memory: u64,
    /// The transfers under way.
    slots: Arc<AtomicUsize>,
}

/// Serves cell `root`'s subtree on `socket` until interrupted; its clients
/// may save the cells if `save`.
pub fn serve(dir: &Dir, root: u32, save: bool, socket: &Path) -> Result<(), String> {
    let info = Info::read(dir).ok_or("no Rhizo VM is up: start one with `rhizo up`")?;
    let protocol = info.protocol.unwrap_or(3);
    if !spoken(protocol) {
        return Err(upgrade(protocol));
    }
    let of = Arc::new(Scope {
        root,
        save,
        vmm: Vmm::parse(&info.vmm)?,
        log: Some(crate::audit::dir(&dir.0)),
        dir: dir.0.clone(),
        free: transfer::free,
        memory: u64::from(info.memory_mib) << 20,
        slots: Arc::default(),
    });
    let listener = listen(socket)?;
    println!(
        "[rhizo] serving cell {root}'s subtree on {}; Ctrl-C to stop",
        socket.display()
    );
    clients(&listener, &dir.socket(), &of);
    Ok(())
}

/// Serves the clients that connect to `listener`, [`CLIENTS`] at once, each
/// over its own connection to `server`.
fn clients(listener: &UnixListener, server: &Path, of: &Arc<Scope>) {
    let places = Arc::default();
    for client in listener.incoming().flatten() {
        let Some(place) = Slot::take(&places, CLIENTS) else {
            let why = format!("{CLIENTS} clients are connected: try again once one leaves");
            // Room for this much is there: nothing was written to it yet.
            let _ = (&client).write_all(&refusal(Error::Failed, &why).encode(0));
            continue;
        };
        let (server, of) = (server.to_path_buf(), Arc::clone(of));
        thread::spawn(move || {
            let _place = place;
            if let Ok(vm) = UnixStream::connect(&server) {
                relay(&client, &vm, &of);
            }
        });
    }
}

/// What the threads of a client share: the two of its relay, and one for
/// each transfer.
struct Client {
    /// To the VM's server, and back to the client: each written one whole
    /// frame at a time.
    vm: Mutex<UnixStream>,
    back: Mutex<UnixStream>,
    /// Its transfers under way, by their requests' identifiers.
    running: Mutex<HashMap<u32, Running>>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Relays one client: its requests scoped, the replies as they are, until
/// it or the VM is gone.
fn relay(client: &UnixStream, vm: &UnixStream, of: &Arc<Scope>) {
    let (Ok(back), Ok(to_vm), Ok(replies)) = (client.try_clone(), vm.try_clone(), vm.try_clone())
    else {
        return;
    };
    let shared = Arc::new(Client {
        vm: Mutex::new(to_vm),
        back: Mutex::new(back),
        running: Mutex::default(),
    });
    let to_client = Arc::clone(&shared);
    thread::spawn(move || {
        let _ = to_client.replies(replies);
        // The VM is gone, or the client: neither waits for the other, and
        // no transfer goes on.
        let _ = lock(&to_client.back).shutdown(std::net::Shutdown::Both);
        lock(&to_client.running).clear();
    });
    let _ = shared.requests(client, of);
    let _ = vm.shutdown(std::net::Shutdown::Both);
}

impl Client {
    /// Sends the client's requests on, until it sends no more.
    fn requests(self: &Arc<Self>, client: &UnixStream, of: &Arc<Scope>) -> std::io::Result<()> {
        let mut decoder = Decoder::any_version();
        let mut buf = [0u8; 4096];
        // The descriptor of the next request that transfers: at most one
        // waits, so a client cannot fill the relay's table.
        let mut passed: Option<OwnedFd> = None;
        loop {
            let (n, fds) = transfer::receive(client, &mut buf)?;
            if n == 0 {
                return Ok(());
            }
            for fd in fds {
                if passed.replace(fd).is_some() {
                    return self.answer(0, &refusal(Error::Invalid, "two descriptors at once"));
                }
            }
            for &byte in &buf[..n] {
                let (id, sent) = match decoder.push(byte) {
                    Some(Item::Frame(frame)) => {
                        (frame.id, self.request(client, of, &frame, &mut passed))
                    }
                    Some(Item::Bad { id, error }) => (id, Err((error, String::new()))),
                    Some(Item::Text(_)) | None => continue,
                };
                if let Err((error, why)) = sent {
                    self.answer(id, &refusal(error, &why))?;
                }
            }
        }
    }

    /// Sends the request of `frame` on, or starts its transfer with the
    /// descriptor `passed`.
    fn request(
        self: &Arc<Self>,
        client: &UnixStream,
        of: &Arc<Scope>,
        frame: &Frame,
        passed: &mut Option<OwnedFd>,
    ) -> Result<(), (Error, String)> {
        let bare = |e| (e, String::new());
        let mut request = Request::decode(frame).map_err(bare)?;
        let (version, id) = (frame.version, frame.id);
        let Some((_, what)) = transfer::endpoint(&mut request) else {
            return self.send(&wrap(version, id, request, of).map_err(bare)?);
        };
        let none = "a save or a load over a scoped socket takes a descriptor passed with it \
                    (SCM_RIGHTS)";
        let fd = passed.take().ok_or((Error::Invalid, none.into()))?;
        let asked = transfer::Asked {
            version,
            id,
            request,
            what,
        };
        transfer::start(self, of, client, fd, asked)
    }

    /// Asks the kernel for a transfer with the relay's `host`: its reply
    /// goes to `running`.
    fn ask(
        &self,
        of: &Scope,
        asked: transfer::Asked,
        host: rhizo_control::Host,
        running: Running,
    ) -> Result<(), (Error, String)> {
        let mut request = asked.request;
        if let Some((at, _)) = transfer::endpoint(&mut request) {
            *at = host;
        }
        let bytes = wrap(asked.version, asked.id, request, of).map_err(|e| (e, String::new()))?;
        lock(&self.running).insert(asked.id, running);
        self.send(&bytes)
    }

    fn send(&self, bytes: &[u8]) -> Result<(), (Error, String)> {
        let gone = |e| (Error::Failed, format!("the VM is gone: {e}"));
        lock(&self.vm).write_all(bytes).map_err(gone)
    }

    fn answer(&self, id: u32, message: &Message) -> std::io::Result<()> {
        lock(&self.back).write_all(&message.encode(id))
    }

    /// Copies the kernel's frames to the client until either is gone. The
    /// reply to a transfer goes to its thread, which answers the client.
    fn replies(&self, mut from: UnixStream) -> std::io::Result<()> {
        let mut decoder = Decoder::any_version();
        let mut buf = [0u8; 4096];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            for &byte in &buf[..n] {
                let Some(Item::Frame(f)) = decoder.push(byte) else {
                    continue;
                };
                let running = lock(&self.running).remove(&f.id);
                match running {
                    Some(transfer) => transfer.replied(f),
                    None => lock(&self.back)
                        .write_all(&encode_frame_as(f.version, f.kind, f.id, &f.payload))?,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
