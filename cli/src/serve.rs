//! The background server `rhizo up` leaves running (design D5 of
//! `add-control-plane`): it owns the VMM, and the control channel to its
//! kernel (the VM's vsock, else the serial line on the VMM's standard input
//! and output: change `control-over-vsock`), and relays frames between the
//! kernel and the clients of its Unix socket, giving each request an
//! identifier of its own so that replies and output go back to the client
//! that asked. The kernel's console text goes to the console log. Frames
//! keep the protocol version they came in, so a kernel of the version
//! before is relayed as it speaks (design D20 of `add-cell-hierarchy`).
//! The kernel's audit records go to the audit log, synced every second and
//! when the VM ends (design D18).

use crate::args::Up;
use crate::audit::Log;
use crate::peer::Peer;
use crate::publish::Ports;
use crate::state::{Dir, Info};
use crate::turns::Turns;
use crate::watch::{Chunk, Client, Out, Watches};
use rhizo_control::{Decoder, Error, Item, Message, PREVIOUS, Request, VERSION};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use xtask::control::{Event, Vm, Writer};
use xtask::vmm::Vmm;

/// The clients and the routes of their requests (design D2 and D3 of
/// `end-watches`).
struct Relay {
    watches: Arc<Mutex<Watches>>,
    ports: Arc<Ports>,
    /// Of scoped requests: whoever sends one waits for its turn first.
    turns: Mutex<Turns>,
    clients: Mutex<HashMap<Client, Arc<Peer>>>,
    next: AtomicU64,
    kernel: Writer,
    /// The relay's own frames for the kernel, which a thread sends: who
    /// reads what the kernel sends never waits for it to read (design D2 of
    /// `reconnect-the-server`).
    own: Sender<Vec<u8>>,
}

/// What a request that could not be sent whole gets: the kernel does nothing
/// of a part of one.
const NOT_SENT: &str = "there is no connection to the kernel now: nothing was done; ask again";

/// The VMM `up` asks for on the selected architecture.
pub fn vmm_of(up: &Up) -> Result<Vmm, String> {
    match &up.vmm {
        Some(name) => Vmm::parse(name),
        None => Ok(Vmm::default_for(up.arch)),
    }
}

/// Boots the VM and relays until it powers off.
pub fn serve(dir: &Dir, up: &Up) -> Result<(), String> {
    xtask::arch::select(up.arch);
    let vmm = vmm_of(up)?;
    // Held for as long as this process.
    let store = match &up.store {
        Some(path) => {
            let (path, lock) = crate::volume::store(path, up.store_size)?;
            crate::volume::share_lock(&lock)?;
            Some((path, lock))
        }
        None => None,
    };
    let opts = xtask::vmm::RunOptions {
        store: (store.as_ref()).map(|(path, _)| &*Box::leak(path.clone().into_boxed_path())),
        // For as long as this process, which serves one VM.
        broker: up
            .accelerator
            .as_ref()
            .map(|_| &*Box::leak(dir.broker_key().into_boxed_path())),
        pin: up.pin,
        clear_buffers: up.clear_buffers,
        leave_free: !up.unlimited,
        ..xtask::control::run_options(up.accel, up.cpus, up.memory_mib)
    };
    let mut console = File::create(dir.console())
        .map_err(|e| format!("cannot create {}: {e}", dir.console().display()))?;
    let t0 = Instant::now();
    let mut vm = Vm::start(vmm, &dir.kernel(), opts, Stdio::inherit())?;
    let boot_ms = t0.elapsed().as_millis() as u64;
    if vm.protocol != VERSION && vm.protocol != PREVIOUS {
        return Err(crate::client::upgrade(vm.protocol)); // dropping the VM ends it
    }
    // Before the kernel's hello no cell exists: all of this text is the
    // kernel's own. What comes after is never looked at for this.
    let unseen = crate::hostcheck::unseen(&vm.console);
    let _ = console.write_all(&std::mem::take(&mut vm.console));
    // The deny floor, before any client can start a cell (design D7 of
    // `add-cell-hierarchy`).
    let mut own = crate::floor::own_addresses()?;
    let floor = up.floor.floor(vmm, &own)?;
    match vm.call(&floor.request())?.0 {
        Message::Done { .. } => {}
        other => return Err(format!("the kernel refused the deny floor: {other:?}")),
    }
    let boot = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut audit = Log::open(&crate::audit::dir(&dir.0), boot)?;
    // What the kernel recorded while the host waited for its hello and for
    // its reply, refused connections to its vsock among them.
    for record in std::mem::take(&mut vm.audit) {
        audit.append(&record)?;
    }
    let _ = writeln!(console, "[rhizo] control frames over {}", vm.channel);
    if up.pin {
        let cpus = crate::pin::pin(vm.pid(), up.cpus as usize)?; // dropping the VM ends it
        let _ = writeln!(console, "[rhizo] vCPUs on host CPUs {cpus:?}");
    }
    // It may be outside the state directory (a long path), where others can
    // reach it.
    let listener = crate::scope::listen(&dir.socket())?;
    // Without it no agent gets a model; the VM is as good for the rest.
    let gate = crate::gate::Gate::start(dir, vmm)
        .inspect_err(|e| eprintln!("rhizo: the model gate did not start: {e}"));
    Info {
        pid: std::process::id(),
        vmm_pid: vm.pid(),
        vmm: vmm.id().into(),
        arch: up.arch.id().into(),
        memory_mib: up.memory_mib,
        cpus: up.cpus,
        boot_ms,
        protocol: Some(vm.protocol),
        floor: Some(floor.clone()),
        unseen,
        pinned: up.pin,
        production: up.production,
        leave_free: !up.unlimited,
        store: store.as_ref().map(|(path, _)| path.clone()),
    }
    .write(dir)?;
    own.extend(xtask::hostnet::host_address(vmm).parse::<std::net::Ipv4Addr>());
    let vsock = vm.over_vsock();
    let relay = Relay::new(vm.writer(), |kernel, watches| {
        Ports::new(kernel, watches, vsock, dir.clone(), floor, own)
    });
    {
        let relay = Arc::clone(&relay);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    // Out of descriptors: the connection still waits, so
                    // asking again at once would spin.
                    thread::sleep(Duration::from_millis(100));
                    continue;
                };
                let relay = Arc::clone(&relay);
                // Without a thread to give it, the connection closes.
                let _ = thread::Builder::new().spawn(move || relay.client(stream));
            }
        });
    }
    loop {
        let wait = if audit.unsynced() { 1 } else { 3600 };
        match vm.next(Duration::from_secs(wait)) {
            Some(Event::Text(text)) => {
                let _ = console.write_all(&text);
            }
            // Identifier 0: the kernel's own (an audit record).
            Some(Event::Frame(frame)) if frame.id == 0 => {
                if let Ok(Message::Audit(record)) = Message::decode(&frame) {
                    if let Err(e) = audit.append(&record) {
                        let _ = writeln!(console, "[rhizo] audit record {}: {e}", record.seq);
                    }
                    if let Some(cell) = crate::publish::ended(&record) {
                        relay.ports.ended(cell);
                    }
                }
            }
            Some(Event::Frame(frame)) => relay.back(&frame),
            Some(Event::Bad { id, error }) => {
                let _ = writeln!(console, "[rhizo] unreadable frame {id}: {}", error.as_str());
                relay.unreadable(id, error);
            }
            Some(Event::Disconnected(events)) => {
                let _ = writeln!(console, "[rhizo] the connection to the kernel ended");
                relay.lost();
                vm.reconnect(events);
            }
            Some(Event::Connected(link)) => {
                let _ = writeln!(console, "[rhizo] connected to the kernel again");
                if let Err(e) = audit.reconnected() {
                    let _ = writeln!(console, "[rhizo] audit: {e}");
                }
                relay.back_on(link);
            }
            Some(Event::Exited) => break,
            None => {}
        }
        audit.sync_due();
    }
    audit.sync();
    // `rhizo down` returns once the state is gone: the store and the gate's port
    // are free by then.
    drop((vm, store, gate));
    dir.clean();
    Ok(())
}

/// Takes the lock, whether or not a thread panicked holding it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Relay {
    fn new(
        kernel: Writer,
        ports: impl FnOnce(Writer, Arc<Mutex<Watches>>) -> Arc<Ports>,
    ) -> Arc<Self> {
        let (own, frames) = channel::<Vec<u8>>();
        let to = kernel.clone();
        thread::spawn(move || {
            for bytes in frames {
                // Without a connection: `Watches::back` gives them again.
                let _ = to.send(&bytes);
            }
        });
        let watches = Arc::new(Mutex::new(Watches::new()));
        Arc::new(Relay {
            ports: ports(kernel.clone(), Arc::clone(&watches)),
            watches,
            turns: Mutex::default(),
            clients: Mutex::default(),
            next: AtomicU64::new(1),
            kernel,
            own,
        })
    }

    /// The connection to the kernel ended: the requests in flight get an
    /// error, and later ones too until [`back_on`](Self::back_on).
    fn lost(&self) {
        self.kernel.close();
        self.ports.lost();
        let out = lock(&self.watches).lost();
        self.run(out);
        lock(&self.turns).lost();
    }

    /// Requests go to the kernel over `link` from now on.
    fn back_on(&self, link: Writer) {
        self.kernel.replace(link);
        let out = lock(&self.watches).back();
        self.run(out);
    }

    /// Sends a kernel frame back to the client whose request it answers, or
    /// to the connection to a published port it is of.
    fn back(&self, frame: &rhizo_control::Frame) {
        if self.ports.take(frame) {
            return;
        }
        // The first frame a request gets is its reply.
        lock(&self.turns).answered(frame.id);
        let out = lock(&self.watches).kernel(frame);
        self.run(out);
    }

    /// The kernel's reply to request `id` could not be read: its client gets
    /// the error, so that it does not wait for one.
    fn unreadable(&self, id: u32, error: Error) {
        if self.ports.unreadable(id) {
            return;
        }
        lock(&self.turns).answered(id);
        let out = lock(&self.watches).failed(id, error, "unreadable reply");
        self.run(out);
    }

    /// Does what the relay's state returned: a client that cannot be
    /// written to is gone, and the output it missed is given back.
    fn run(&self, out: Vec<Out>) {
        for o in out {
            let (c, bytes, chunk) = match o {
                Out::Kernel(bytes) => {
                    let _ = self.own.send(bytes);
                    continue;
                }
                Out::Client(c, bytes) => (c, bytes, None),
                Out::Watch(c, chunk, bytes) => (c, bytes, Some(chunk)),
            };
            let output = chunk.map(|(Chunk::Copy(cell) | Chunk::Held(cell))| cell);
            let peer = lock(&self.clients).get(&c).cloned();
            let bytes = Arc::new(bytes);
            if peer.is_some_and(|p| p.send(&bytes, output)) {
                continue;
            }
            // In turn: a later copy of the same chunk may still go to a
            // live client.
            self.gone(c);
            if let Some(chunk) = chunk {
                lock(&self.watches).missed(chunk, &bytes);
            }
        }
    }

    /// Client `c` went (a read of 0 or an error, or a failed write): its
    /// watches end. The relay's state knows first, so that no output
    /// for it is lost unwritten and no watch it asks for after stays.
    fn gone(&self, c: Client) {
        let peer = lock(&self.clients).remove(&c);
        let out = {
            let mut watches = lock(&self.watches);
            let out = watches.gone(c);
            for (cell, bytes) in peer.iter().flat_map(|p| p.end()) {
                watches.missed(Chunk::Held(cell), &bytes);
            }
            out
        };
        self.ports.gone(c);
        self.run(out);
    }

    /// Sends client `c`'s request to the kernel. It is entered and sent with
    /// the writer held: it goes over the connection it was entered for, or
    /// over none. A scoped one waits for its turn, and its client's next
    /// requests with it, unread.
    fn request(&self, c: Client, frame: &rhizo_control::Frame) -> Vec<Out> {
        if let Some(reply) = self.ports.request(c, frame) {
            return vec![Out::Client(c, reply)];
        }
        let scope = match Request::decode(frame) {
            Ok(Request::Scoped { root, .. }) => Some(root),
            _ => None,
        };
        if let Some(root) = scope {
            let turn = lock(&self.turns).wait(root);
            let _ = turn.recv();
        }
        self.kernel.with(|send| {
            let request = lock(&self.watches).request(c, frame);
            match request {
                Ok((id, bytes)) => {
                    if let Some(root) = scope {
                        lock(&self.turns).sent(root, id);
                    }
                    if send(&bytes).is_ok() {
                        return Vec::new();
                    }
                    lock(&self.turns).answered(id);
                    lock(&self.watches).failed(id, Error::Failed, NOT_SENT)
                }
                Err(refusal) => {
                    if let Some(root) = scope {
                        lock(&self.turns).leave(root);
                    }
                    vec![Out::Client(c, refusal)]
                }
            }
        })
    }

    /// Relays one client's requests to the kernel.
    fn client(&self, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let peer = Peer::new(writer);
        let c = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.watches).client(c);
        lock(&self.clients).insert(c, Arc::clone(&peer));
        let mut reader = stream;
        let mut decoder = Decoder::any_version();
        let mut buf = [0u8; 4096];
        // A client that shut down only its write side is gone too.
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            for &byte in &buf[..n] {
                let refusal = match decoder.push(byte) {
                    Some(Item::Frame(frame)) => {
                        let out = self.request(c, &frame);
                        self.run(out);
                        continue;
                    }
                    Some(Item::Bad { id, error }) => Message::Failed {
                        ns: 0,
                        error,
                        message: Vec::new(),
                    }
                    .encode(id),
                    Some(Item::Text(_)) | None => continue,
                };
                peer.send(&Arc::new(refusal), None);
            }
        }
        self.gone(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::{QUEUED, lost};
    use crate::turns::{PER_SCOPE, PLACES};
    use rhizo_control::{Body, Frame, HEADER_LEN, State};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// Gives the requests a relay sends on, as frames.
    struct Kernel(Sender<Frame>, Decoder);

    impl Write for Kernel {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            for &b in bytes {
                if let Some(Item::Frame(f)) = self.1.push(b) {
                    let _ = self.0.send(f);
                }
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    const SOON: Duration = Duration::from_secs(20);
    const CELL: u32 = 5;

    fn no_ports(kernel: Writer, watches: Arc<Mutex<Watches>>) -> Arc<Ports> {
        let none = Default::default();
        Ports::new(
            kernel,
            watches,
            false,
            Dir(PathBuf::new()),
            none,
            Vec::new(),
        )
    }

    fn relay() -> (Arc<Relay>, Receiver<Frame>) {
        let (tx, requests) = channel();
        let kernel = Writer::new(Box::new(Kernel(tx, Decoder::new())));
        (Relay::new(kernel, no_ports), requests)
    }

    /// A client that sent `request`, and the relay's identifier for it.
    fn ask(relay: &Arc<Relay>, requests: &Receiver<Frame>, request: &Request) -> (UnixStream, u32) {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(SOON)).unwrap();
        let relay = Arc::clone(relay);
        thread::spawn(move || relay.client(theirs));
        ours.write_all(&request.encode(1)).unwrap();
        (ours, requests.recv_timeout(SOON).unwrap().id)
    }

    /// A client that watches [`CELL`], as the kernel accepted.
    fn attach(relay: &Arc<Relay>, requests: &Receiver<Frame>) -> (UnixStream, u32) {
        let (mut client, id) = ask(relay, requests, &Request::Output(CELL));
        without_waiting(relay, vec![frame(&done(), id)]);
        assert_eq!(read(&mut client), done());
        (client, id)
    }

    /// `message` as the kernel sends it in answer to `id`.
    fn frame(message: &Message, id: u32) -> Frame {
        decoded(&message.encode(id))
    }

    fn decoded(bytes: &[u8]) -> Frame {
        let mut decoder = Decoder::new();
        let mut items = bytes.iter().filter_map(|&b| decoder.push(b));
        let Some(Item::Frame(frame)) = items.next() else {
            panic!("no frame");
        };
        frame
    }

    /// The next message a client reads.
    fn read(client: &mut UnixStream) -> Message {
        let mut bytes = vec![0; HEADER_LEN];
        client.read_exact(&mut bytes).unwrap();
        let len = bytes[HEADER_LEN - 4..].try_into().unwrap();
        bytes.resize(HEADER_LEN + u32::from_le_bytes(len) as usize, 0);
        client.read_exact(&mut bytes[HEADER_LEN..]).unwrap();
        Message::decode(&decoded(&bytes)).unwrap()
    }

    fn done() -> Message {
        Message::Done {
            ns: 1,
            body: Body::None,
        }
    }

    const PIECE: usize = 1 << 18;

    /// Piece `i` of the cell's output.
    fn piece(i: usize) -> Message {
        Message::Output {
            cell: CELL,
            data: vec![i as u8; PIECE],
        }
    }

    /// Gives the relay `frames`, for which it must not wait for a client to
    /// read. The frames are made before the time counts.
    fn without_waiting(relay: &Arc<Relay>, frames: Vec<Frame>) {
        let relay = Arc::clone(relay);
        let (tx, finished) = channel();
        thread::spawn(move || {
            frames.iter().for_each(|f| relay.back(f));
            let _ = tx.send(());
        });
        finished
            .recv_timeout(SOON)
            .expect("the relay waited for a client that does not read");
    }

    /// The first `n` pieces of output for `watch`.
    fn pieces(n: usize, watch: u32) -> Vec<Frame> {
        (0..n).map(|i| frame(&piece(i), watch)).collect()
    }

    /// A client that watches a cell and stops reading holds up no other
    /// client. Once it reads again it gets the output up to 16 MiB, how much
    /// was lost after it, and the cell's end.
    #[test]
    fn a_client_that_stops_reading_holds_up_nobody() {
        const PIECES: usize = 2 * QUEUED / PIECE;
        let (relay, requests) = relay();
        let (mut stopped, watch) = attach(&relay, &requests);
        let (mut other, list) = ask(&relay, &requests, &Request::List);
        let ended = Message::Ended {
            cell: CELL,
            state: State::Exited(0),
            signal: None,
        };
        let mut frames = pieces(PIECES, watch);
        frames.push(frame(&ended, watch));
        frames.push(frame(&done(), list));
        without_waiting(&relay, frames);
        assert_eq!(read(&mut other), done());
        let mut got = Vec::new();
        while got.last() != Some(&ended) {
            got.push(read(&mut stopped));
        }
        let kept = got.len() - 2;
        assert!((QUEUED / PIECE - 1..PIECES).contains(&kept), "{kept}");
        for (i, message) in got[..kept].iter().enumerate() {
            assert!(*message == piece(i), "piece {i}");
        }
        let notice = Message::Output {
            cell: CELL,
            data: lost((PIECES - kept) * PIECE).into_bytes(),
        };
        assert_eq!(got[kept], notice);
    }

    /// A client slower than a cell's output reads it all, in order, while
    /// it is less than 16 MiB behind.
    #[test]
    fn a_slow_client_reads_everything_in_order() {
        const AHEAD: usize = QUEUED / PIECE / 2;
        let (relay, requests) = relay();
        let (mut slow, watch) = attach(&relay, &requests);
        without_waiting(&relay, pieces(AHEAD, watch));
        // One more piece for each read. A relay that waits makes a read end
        // in an error.
        let (read_one, more) = channel();
        thread::spawn(move || {
            for i in more {
                relay.back(&frame(&piece(i), watch));
            }
        });
        for i in 0..2 * QUEUED / PIECE {
            assert!(read(&mut slow) == piece(i), "piece {i}");
            read_one.send(AHEAD + i).unwrap();
        }
    }

    /// A client that reads no reply to its requests is gone once 32 MiB
    /// wait for it.
    #[test]
    fn unread_replies_end_the_connection() {
        let (relay, requests) = relay();
        let (_client, request) = ask(&relay, &requests, &Request::Output(CELL));
        let reply = Message::Done {
            ns: 1,
            body: Body::Cells(vec![0; 1 << 17]),
        };
        without_waiting(&relay, vec![frame(&reply, request); 80]);
        assert!(lock(&relay.clients).is_empty());
    }

    /// Output that waited for a client that then went is given to the next
    /// one, up to what the server holds for a cell (spec `control-plane`,
    /// "Output kept between watches").
    #[test]
    fn output_a_client_left_unread_goes_to_the_next() {
        let (relay, requests) = relay();
        let (gone, watch) = attach(&relay, &requests);
        without_waiting(&relay, pieces(8, watch));
        drop(gone);
        let unwatch = requests.recv_timeout(SOON).unwrap();
        assert!(matches!(
            Request::decode(&unwatch),
            Ok(Request::Unwatch { .. })
        ));
        relay.back(&frame(&done(), unwatch.id));
        let (mut next, _) = attach(&relay, &requests);
        let mut got = Vec::new();
        while got.len() < 4 * PIECE {
            let Message::Output { data, .. } = read(&mut next) else {
                panic!("not output");
            };
            got.extend(data);
        }
        let last: Vec<u8> = (4..8).flat_map(|i| vec![i; PIECE]).collect();
        assert!(got == last, "not the newest 1 MiB, in order");
    }

    /// A reply the server cannot read is an error for the client that waits
    /// for it, and an accepted watch ends in the kernel.
    #[test]
    fn an_unreadable_reply_is_a_refusal() {
        let (relay, requests) = relay();
        let refused = |client: &mut UnixStream| {
            assert!(matches!(
                read(client),
                Message::Failed {
                    error: Error::TooLarge,
                    ..
                }
            ));
        };
        let (mut waits, list) = ask(&relay, &requests, &Request::List);
        relay.unreadable(list, Error::TooLarge);
        refused(&mut waits);
        let (mut watches, watch) = attach(&relay, &requests);
        relay.unreadable(watch, Error::TooLarge);
        refused(&mut watches);
        let unwatch = Request::Unwatch {
            id: watch,
            cells: vec![CELL],
        };
        let sent = requests.recv_timeout(SOON).unwrap();
        assert_eq!(Request::decode(&sent), Ok(unwatch));
    }

    /// The connection to the kernel ends (spec `control-plane`, "The server
    /// connects again"): the request in flight gets an error, and so does one
    /// made before there is another connection; the client that asked is then
    /// answered over the new one, which gets no request a second time.
    #[test]
    fn requests_are_answered_across_a_lost_connection() {
        let (relay, requests) = relay();
        let (mut client, _) = ask(&relay, &requests, &Request::List);
        let failed = |client: &mut UnixStream, why: &str| match read(client) {
            Message::Failed { message, .. } => assert_eq!(message, why.as_bytes()),
            other => panic!("{other:?}"),
        };
        relay.lost();
        failed(&mut client, crate::watch::LOST);
        client.write_all(&Request::Stats.encode(2)).unwrap();
        failed(&mut client, NOT_SENT);
        assert!(requests.try_recv().is_err());

        let (tx, again) = channel();
        relay.back_on(Writer::new(Box::new(Kernel(tx, Decoder::new()))));
        client.write_all(&Request::Stats.encode(3)).unwrap();
        let sent = again.recv_timeout(SOON).unwrap();
        assert_eq!(Request::decode(&sent), Ok(Request::Stats));
        relay.back(&frame(&done(), sent.id));
        assert_eq!(read(&mut client), done());
        assert!(again.try_recv().is_err());
    }

    /// Who reads what the kernel sends does not wait for the kernel to read
    /// (spec `control-plane`, "The server's queue is bounded"): a client's
    /// request is stuck on its way, a watch ends, and replies still reach
    /// other clients.
    #[test]
    fn a_kernel_that_reads_nothing_holds_up_no_reply() {
        /// Takes frames; a write begun once the flag is up waits for the lock.
        struct Stuck(Kernel, Arc<(AtomicBool, Mutex<()>)>);
        impl Write for Stuck {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let stuck = self.1.0.load(Ordering::SeqCst);
                let n = self.0.write(bytes);
                if stuck {
                    drop(lock(&self.1.1));
                }
                n
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let (tx, requests) = channel();
        let gate = Arc::new((AtomicBool::new(false), Mutex::new(())));
        let link = Stuck(Kernel(tx, Decoder::new()), Arc::clone(&gate));
        let relay = Relay::new(Writer::new(Box::new(link)), no_ports);
        let (_watcher, watch) = attach(&relay, &requests);
        let (mut waits, list) = ask(&relay, &requests, &Request::List);
        let stop = lock(&gate.1);
        gate.0.store(true, Ordering::SeqCst);
        let (_stuck, _) = ask(&relay, &requests, &Request::Stats);
        let reads = Arc::clone(&relay);
        thread::spawn(move || {
            // The watch ends, which the kernel is told.
            reads.unreadable(watch, Error::TooLarge);
            reads.back(&frame(&done(), list));
        });
        assert_eq!(read(&mut waits), done());
        drop(stop);
        let unwatch = requests.recv_timeout(SOON).unwrap();
        assert!(matches!(
            Request::decode(&unwatch),
            Ok(Request::Unwatch { .. })
        ));
    }

    /// A client of the relay.
    fn client(relay: &Arc<Relay>) -> UnixStream {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(SOON)).unwrap();
        let relay = Arc::clone(relay);
        thread::spawn(move || relay.client(theirs));
        ours
    }

    /// A `list` in the scope of `root`.
    fn scoped(root: u32) -> Request {
        Request::Scoped {
            root,
            save: false,
            request: Box::new(Request::List),
        }
    }

    /// Sends `n` requests of the scope of `root` over a new connection.
    fn busy(relay: &Arc<Relay>, root: u32, n: u32) -> UnixStream {
        let mut client = client(relay);
        for id in 1..=n {
            client.write_all(&scoped(root).encode(id)).unwrap();
        }
        client
    }

    /// The next request that goes to the kernel.
    fn sent(requests: &Receiver<Frame>) -> (u32, Request) {
        let frame = requests.recv_timeout(SOON).expect("a request sent");
        (frame.id, Request::decode(&frame).unwrap())
    }

    /// That nothing more goes to the kernel.
    fn nothing(requests: &Receiver<Frame>) {
        let more = requests.recv_timeout(Duration::from_millis(100));
        assert!(more.is_err(), "{more:?}");
    }

    /// However many connections a scope has, 8 of its requests are on their
    /// way, and 16 of all scopes; another scope's and the operator's pass it
    /// (spec `control-plane`, "Scopes share the way to the kernel" and "The
    /// operator does not wait for scopes").
    #[test]
    fn scoped_requests_share_the_way() {
        let (relay, requests) = relay();
        let _first: Vec<_> = (0..3).map(|_| busy(&relay, 1, 5)).collect();
        let late: Vec<u32> = (0..PER_SCOPE)
            .map(|_| {
                let (id, request) = sent(&requests);
                assert_eq!(request, scoped(1));
                id
            })
            .collect();
        nothing(&requests);
        let mut once = busy(&relay, 2, 1);
        let (id, request) = sent(&requests);
        assert_eq!(request, scoped(2));
        relay.back(&frame(&done(), id));
        assert_eq!(read(&mut once), done());
        let _others: Vec<_> = (3..=5).map(|root| busy(&relay, root, 5)).collect();
        for _ in PER_SCOPE..PLACES {
            assert_ne!(sent(&requests).1, scoped(1));
        }
        nothing(&requests);
        let mut operator = client(&relay);
        operator.write_all(&Request::Kill(7).encode(1)).unwrap();
        let (id, request) = sent(&requests);
        assert_eq!(request, Request::Kill(7));
        relay.back(&frame(&done(), id));
        assert_eq!(read(&mut operator), done());
        nothing(&requests);
        relay.back(&frame(&done(), late[0]));
        sent(&requests);
        nothing(&requests);
    }

    /// Requests beyond the places are answered in order, none refused.
    #[test]
    fn a_thousand_scoped_requests_are_answered() {
        let (relay, requests) = relay();
        let mut client = client(&relay);
        let mut writes = client.try_clone().unwrap();
        thread::spawn(move || {
            for id in 1..=1000 {
                writes.write_all(&scoped(1).encode(id)).unwrap();
            }
        });
        for _ in 0..1000 {
            let (id, _) = sent(&requests);
            relay.back(&frame(&done(), id));
        }
        let mut decoder = Decoder::new();
        let mut byte = [0];
        for id in 1..=1000 {
            let reply = loop {
                client.read_exact(&mut byte).unwrap();
                if let Some(Item::Frame(f)) = decoder.push(byte[0]) {
                    break f;
                }
            };
            assert_eq!((reply.id, Message::decode(&reply)), (id, Ok(done())));
        }
    }

    /// The connection to the kernel ends while requests wait for a turn:
    /// each gets an error, and those after are answered.
    #[test]
    fn turns_outlive_a_lost_connection() {
        const N: u32 = 20;
        let (relay, requests) = relay();
        let mut client = busy(&relay, 1, N);
        for _ in 0..PER_SCOPE {
            sent(&requests);
        }
        relay.lost();
        for _ in 0..N {
            assert!(matches!(read(&mut client), Message::Failed { .. }));
        }
        let (tx, again) = channel();
        relay.back_on(Writer::new(Box::new(Kernel(tx, Decoder::new()))));
        for id in 1..=N {
            client.write_all(&scoped(1).encode(id)).unwrap();
        }
        for _ in 0..N {
            relay.back(&frame(&done(), sent(&again).0));
            assert_eq!(read(&mut client), done());
        }
    }
}
