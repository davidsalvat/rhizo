//! Published ports, the server's side (design D1 to D5 and D8 of
//! `publish-ports`): it listens on the host, asks the kernel for a
//! connection to the cell's port for each client that comes, and carries
//! the bytes both ways, each within a window.
//!
//! Two requests of a client end here and never reach the kernel, whose
//! protocol does not have them: [`LISTEN`] takes the ports before the cell
//! is made, [`NAME`] gives them the cell, on the same connection. `rhizo
//! scope` lets neither through.
//!
//! **Order of locks:** the turn of the connections, the way to the kernel,
//! then the ports, then one connection. Who reads what the kernel sends takes
//! the last two only, so it waits neither for the kernel nor for a client.

use crate::client::{Client as Vm, upgrade};
use crate::floor::Floor;
use crate::state::Dir;
use crate::watch::{Client, Watches};
use rhizo_control::{End, Error, Frame, MAX_PIECE, Message, Piece, Request, VERSION, encode_frame};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use xtask::control::Writer;

/// Takes ports of the host: a byte that says whether other machines may
/// reach them, then each port's address, port and the cell's port.
pub const LISTEN: u8 = 0x60;
/// Names the cell of the ports this client took.
pub const NAME: u8 = 0x61;

/// Most connections open to one cell, and in all.
const PER_CELL: usize = 64;
const PER_VM: usize = 256;
/// Bytes sent one way and not read yet: no more are.
const WINDOW: u32 = 256 << 10;
/// The kernel is told what a client took once it is this much.
const TELL: u32 = WINDOW / 4;
/// How long a write to a client that reads nothing goes without looking
/// whether its connection was cut.
const LOOK: Duration = Duration::from_secs(1);
/// How long a client is held while the cell's listener has its queue full,
/// and the first pause before the kernel is asked again; the next ones
/// double (design D3).
const HOLD: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_millis(10);

/// A port of the host, and the cell's port behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub host: SocketAddrV4,
    pub cell: u16,
}

/// The [`LISTEN`] of `ports`, `beyond` this host if the operator said so.
pub fn listen_request(id: u32, ports: &[Port], beyond: bool) -> Vec<u8> {
    let mut payload = vec![u8::from(beyond)];
    for p in ports {
        payload.extend(p.host.ip().octets());
        payload.extend(p.host.port().to_le_bytes());
        payload.extend(p.cell.to_le_bytes());
    }
    encode_frame(LISTEN, id, &payload)
}

/// The [`NAME`] of `cell`.
pub fn name_request(id: u32, cell: u32) -> Vec<u8> {
    encode_frame(NAME, id, &cell.to_le_bytes())
}

/// What `--publish` and `--publish-beyond-this-host` gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Publish {
    pub ports: Vec<Port>,
    pub beyond: bool,
}

/// Where a port is published without an address (design D2): to a browser
/// another host, and another site, than the services of `localhost`.
const DEFAULT: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

impl Publish {
    /// Takes option `flag`, if it is one of the two, and its value.
    pub fn option<'a>(
        &mut self,
        flag: &str,
        rest: &mut impl Iterator<Item = &'a String>,
    ) -> Result<bool, String> {
        match flag {
            "--publish" => {
                let value = rest.next().ok_or("--publish needs a value")?;
                self.ports.push(port(value)?);
            }
            "--publish-beyond-this-host" => self.beyond = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Whether what was given goes together.
    pub fn check(&self) -> Result<(), String> {
        match self.beyond && self.ports.is_empty() {
            true => Err("--publish-beyond-this-host goes with --publish".into()),
            false => Ok(()),
        }
    }

    /// Takes the ports, before the cell is made (design D3).
    pub fn take(&self, vm: &mut Vm) -> Result<(), String> {
        if self.ports.is_empty() {
            return Ok(());
        }
        if vm.protocol != VERSION {
            return Err(upgrade(vm.protocol));
        }
        vm.ask(|id| listen_request(id, &self.ports, self.beyond))?;
        Ok(())
    }

    /// Gives the ports taken to `cell`; what to tell of them, a line each.
    pub fn name(&self, vm: &mut Vm, cell: u32) -> Result<Vec<String>, String> {
        if self.ports.is_empty() {
            return Ok(Vec::new());
        }
        vm.ask(|id| name_request(id, cell))
            .map_err(|e| format!("cell {cell} is there, its ports are not published: {e}"))?;
        let line = |p: &Port| format!("{} is port {} of cell {cell}", p.host, p.cell);
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let ports = self.ports.iter().map(line);
        Ok(ports.chain(self.windows_hint(&release)).collect())
    }

    /// What to say of a browser on Windows, if the kernel's `release` is
    /// WSL's and there is a port it may not reach (design D2).
    fn windows_hint(&self, release: &str) -> Option<String> {
        if !release.to_ascii_lowercase().contains("microsoft") {
            return None;
        }
        let away = |p: &&Port| p.host.ip().is_loopback() && *p.host.ip() != Ipv4Addr::LOCALHOST;
        let p = self.ports.iter().find(away)?;
        Some(format!(
            "a browser on Windows may not reach {}: `--publish 127.0.0.1:{}:{}` is the form \
             Microsoft documents, with which the cell's pages share cookies with the other \
             services of localhost",
            p.host.ip(),
            p.host.port(),
            p.cell
        ))
    }
}

/// `[ADDRESS:]HOST:CELL`.
fn port(value: &str) -> Result<Port, String> {
    let parse = || {
        let (host, cell) = value.rsplit_once(':')?;
        let (ip, host) = match host.rsplit_once(':') {
            Some((ip, host)) => (ip.parse().ok()?, host),
            None => (DEFAULT, host),
        };
        let number = |n: &str| n.parse().ok().filter(|&n: &u16| n != 0);
        Some(Port {
            host: SocketAddrV4::new(ip, number(host)?),
            cell: number(cell)?,
        })
    };
    parse().ok_or_else(|| {
        format!("--publish {value}: expected [ADDRESS:]HOST:CELL, as 8080:80 or 127.0.0.3:8080:80")
    })
}

/// The published ports of the VM of `dir` and their cells, as its server
/// wrote them.
pub fn listed(dir: &Dir) -> Vec<(Port, u32)> {
    let text = std::fs::read_to_string(dir.ports()).unwrap_or_default();
    let row = |line: &str| {
        let mut words = line.split(' ');
        let host = words.next()?.parse().ok()?;
        let cell = words.next()?.parse().ok()?;
        Some((Port { host, cell }, words.next()?.parse().ok()?))
    };
    text.lines().filter_map(row).collect()
}

/// What `ps` adds to the row of `cell`.
pub fn shown(listed: &[(Port, u32)], cell: u32) -> String {
    let own = listed.iter().filter(|(_, of)| *of == cell);
    own.map(|(p, _)| format!("  {} -> {}", p.host, p.cell))
        .collect()
}

fn ports_of(payload: &[u8]) -> Option<(Vec<Port>, bool)> {
    let (&beyond, rest) = payload.split_first()?;
    let (ports, over) = rest.as_chunks::<8>();
    let port = |&[a, b, c, d, h0, h1, c0, c1]: &[u8; 8]| Port {
        host: SocketAddrV4::new(Ipv4Addr::new(a, b, c, d), u16::from_le_bytes([h0, h1])),
        cell: u16::from_le_bytes([c0, c1]),
    };
    let known = beyond <= 1 && over.is_empty() && !ports.is_empty();
    known.then(|| (ports.iter().map(port).collect(), beyond == 1))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The published ports of a VM and the connections to them.
pub struct Ports {
    kernel: Writer,
    /// Held by the one connection that sends to the kernel or waits to: a
    /// request waits behind it, and not behind all of them.
    turn: Mutex<()>,
    watches: Arc<Mutex<Watches>>,
    /// Whether the kernel is reached over vsock: over a serial line each
    /// byte of a connection would stop the VM's CPU (design D8).
    vsock: bool,
    /// The VM's state: its audit log, and the list `ps` shows.
    dir: Dir,
    floor: Floor,
    /// This host's addresses, as cells may reach them.
    own: Vec<Ipv4Addr>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    taken: Vec<Taken>,
    open: HashMap<u32, Arc<Conn>>,
    /// Cells that ended while a port waited for its cell's name: that cell
    /// may be one of them.
    ended: HashSet<u32>,
}

/// A port the server listens on.
struct Taken {
    port: Port,
    listener: Arc<TcpListener>,
    of: Of,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    /// No cell yet: this client is to name it.
    Client(Client),
    Cell(u32),
}

impl Drop for Taken {
    /// Wakes the thread that accepts on it, which then lets it go.
    fn drop(&mut self) {
        // SAFETY: a call on a descriptor `listener` holds open.
        unsafe { libc::shutdown(self.listener.as_raw_fd(), libc::SHUT_RDWR) };
    }
}

impl Ports {
    pub fn new(
        kernel: Writer,
        watches: Arc<Mutex<Watches>>,
        vsock: bool,
        dir: Dir,
        floor: Floor,
        own: Vec<Ipv4Addr>,
    ) -> Arc<Self> {
        Arc::new(Self {
            kernel,
            turn: Mutex::new(()),
            watches,
            vsock,
            dir,
            floor,
            own,
            state: Mutex::default(),
        })
    }

    /// The reply to `client`'s `frame`, if it is one of the two requests
    /// that end here.
    pub fn request(self: &Arc<Self>, client: Client, frame: &Frame) -> Option<Vec<u8>> {
        let done = match frame.kind {
            LISTEN | NAME if frame.version != VERSION => Err((Error::Version, String::new())),
            LISTEN => match ports_of(&frame.payload) {
                Some((ports, beyond)) => self
                    .listen(client, &ports, beyond)
                    .map_err(|why| (Error::Failed, why)),
                None => Err((Error::Malformed, String::new())),
            },
            NAME => match frame.payload.as_slice().try_into() {
                Ok(cell) => {
                    self.name(client, u32::from_le_bytes(cell));
                    Ok(())
                }
                Err(_) => Err((Error::Malformed, String::new())),
            },
            _ => return None,
        };
        let reply = match done {
            Ok(()) => Message::Done {
                ns: 0,
                body: rhizo_control::Body::None,
            },
            Err((error, why)) => Message::Failed {
                ns: 0,
                error,
                message: why.into(),
            },
        };
        Some(reply.encode_as(frame.version, frame.id))
    }

    /// Listens on `ports`, all or none, for the cell `client` will name
    /// (design D3). Nothing is accepted before.
    fn listen(&self, client: Client, ports: &[Port], beyond: bool) -> Result<(), String> {
        if !self.vsock {
            return Err(
                "published ports need the control channel over vsock, and this VM's is its serial \
                 line: give this user access to /dev/vhost-vsock, then `rhizo down` and \
                 `rhizo up`"
                    .into(),
            );
        }
        let mut taken = Vec::new();
        for &port in ports {
            self.allowed(port.host, beyond)?;
            let listener = TcpListener::bind(port.host)
                .map_err(|e| format!("cannot listen on {}: {e}", port.host))?;
            taken.push(Taken {
                port,
                listener: Arc::new(listener),
                of: Of::Client(client),
            });
        }
        lock(&self.state).taken.extend(taken);
        // It may have gone meanwhile, with nobody left to close them.
        if !lock(&self.watches).has(client) {
            self.gone(client);
        }
        Ok(())
    }

    /// Whether a port may be published on `at` (design D2 and D3).
    fn allowed(&self, at: SocketAddrV4, beyond: bool) -> Result<(), String> {
        if at.port() == 0 {
            return Err(format!("{at}: port 0"));
        }
        if !at.ip().is_loopback() && !beyond {
            return Err(format!(
                "{at} is reached from other machines, and nothing encrypts or authenticates \
                 what they send: --publish-beyond-this-host publishes there"
            ));
        }
        // Where cells reach the host's 127.0.0.1, or any address of it, by
        // the floor's openings, the port would pose as what they opened.
        let exposed = *at.ip() == Ipv4Addr::LOCALHOST || !at.ip().is_loopback();
        if exposed && self.floor.opens(&self.own, at.port()) {
            return Err(format!(
                "cells reach port {} of this host (--model, --allow or --allow-host-port): \
                 publish on 127.0.0.2, or another port",
                at.port()
            ));
        }
        Ok(())
    }

    /// The ports `client` took are `cell`'s, and take connections.
    fn name(self: &Arc<Self>, client: Client, cell: u32) {
        let mut named = Vec::new();
        let mut state = lock(&self.state);
        for t in &mut state.taken {
            if t.of == Of::Client(client) {
                t.of = Of::Cell(cell);
                named.push((t.port, Arc::clone(&t.listener)));
            }
        }
        self.list(&state);
        let over = state.ended.contains(&cell);
        state.forget_ended();
        drop(state);
        for (port, listener) in named {
            self.record("published", port, cell);
            let ports = Arc::clone(self);
            // Without a thread nobody would answer there.
            let accepts = move || ports.accept(&listener, port, cell);
            if thread::Builder::new().spawn(accepts).is_err() {
                self.ended(cell);
            }
        }
        if over {
            self.ended(cell);
        }
    }

    /// `client` went: ports it named no cell for close.
    pub fn gone(&self, client: Client) {
        let mut state = lock(&self.state);
        state.taken.retain(|t| t.of != Of::Client(client));
        state.forget_ended();
    }

    /// Cell `cell` ended: its ports close. Its connections end as the kernel
    /// says, after what it sent.
    pub fn ended(&self, cell: u32) {
        let mut state = lock(&self.state);
        if state.waits() {
            state.ended.insert(cell);
        }
        let (over, left): (Vec<_>, _) = std::mem::take(&mut state.taken)
            .into_iter()
            .partition(|t| t.of == Of::Cell(cell));
        state.taken = left;
        if !over.is_empty() {
            self.list(&state);
        }
        drop(state);
        for t in over {
            self.record("unpublished", t.port, cell);
        }
    }

    /// Writes the list `ps` shows, at once: a reader never sees half of it.
    fn list(&self, state: &State) {
        let row = |t: &Taken| match t.of {
            Of::Cell(cell) => Some(format!("{} {} {cell}\n", t.port.host, t.port.cell)),
            Of::Client(_) => None,
        };
        let text: String = state.taken.iter().filter_map(row).collect();
        let new = self.dir.0.join("ports.new");
        let written =
            std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, self.dir.ports()));
        if let Err(e) = written {
            eprintln!("rhizo: cannot write {}: {e}", self.dir.ports().display());
        }
    }

    fn record(&self, kind: &str, port: Port, cell: u32) {
        let what = json!({
            "kind": kind,
            "address": port.host.to_string(),
            "cell": cell,
            "port": port.cell,
        });
        if let Err(e) = crate::audit::append_host(&crate::audit::dir(&self.dir.0), &what) {
            eprintln!("rhizo: {kind} {}: {e}", port.host);
        }
    }

    /// Takes the connections to a port until it closes.
    fn accept(self: &Arc<Self>, listener: &TcpListener, port: Port, cell: u32) {
        loop {
            let stream = listener.accept();
            let open = |t: &Taken| t.port == port && t.of == Of::Cell(cell);
            if !lock(&self.state).taken.iter().any(open) {
                return;
            }
            match stream {
                Ok((stream, _)) => {
                    let ports = Arc::clone(self);
                    // Without a thread to serve it, it closes.
                    let _ = thread::Builder::new().spawn(move || ports.serve(stream, cell, port));
                }
                // Out of descriptors: asking again at once would spin.
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// Carries one client's connection until both ways ended or it was cut.
    fn serve(&self, stream: TcpStream, cell: u32, port: Port) {
        // Until the end is an ordinary one, a close is a reset, whatever
        // ends this process too: a half request never looks whole.
        if reset_on_close(&stream, true).is_err() {
            return;
        }
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(LOOK));
        let Some(conn) = self.connect(stream, cell, port.cell) else {
            return;
        };
        thread::scope(|s| {
            if self.opened(&conn, port.cell) {
                let up = thread::Builder::new().spawn_scoped(s, || self.upload(&conn));
                if up.is_err() {
                    conn.cut(Cut::Ours);
                }
                self.download(&conn);
            }
        });
        let cut = lock(&conn.flow).cut;
        if cut == Some(Cut::Ours) {
            let reset = |taken| piece(conn.number, taken, End::Reset, Vec::new());
            let _ = self.kernel.with(|send| {
                let taken = lock(&conn.flow).taken;
                send(&reset(taken))
            });
        }
        if matches!(cut, None | Some(Cut::Refused)) {
            let _ = reset_on_close(&conn.stream, false);
        }
        lock(&self.state).open.remove(&conn.number);
    }

    /// Asks the kernel for a connection to `port` of `cell` for `stream`.
    /// It is entered and asked for with the way to the kernel held: over the
    /// connection it was entered for, or over none.
    fn connect(&self, stream: TcpStream, cell: u32, port: u16) -> Option<Arc<Conn>> {
        self.kernel.with(|send| {
            let conn = {
                let mut state = lock(&self.state);
                let own = state.open.values().filter(|c| c.cell == cell).count();
                if own >= PER_CELL || state.open.len() >= PER_VM {
                    return None;
                }
                let conn = Arc::new(Conn {
                    number: lock(&self.watches).number(),
                    watches: Arc::clone(&self.watches),
                    cell,
                    stream,
                    flow: Mutex::default(),
                    news: Condvar::new(),
                });
                state.open.insert(conn.number, Arc::clone(&conn));
                conn
            };
            if send(&Request::Connect { cell, port }.encode(conn.number)).is_err() {
                conn.cut(Cut::Lost);
            }
            Some(conn)
        })
    }

    /// Waits for the kernel's answer, and asks again while the queue of the
    /// cell's listener is full: whether the connection opened. The client
    /// is one of the cell's all the time, and nothing is read from it.
    fn opened(&self, conn: &Conn, port: u16) -> bool {
        let (mut pause, mut left) = (PAUSE, HOLD);
        while let Some(f) = conn.wait(|f| f.opened || f.full) {
            if f.opened {
                return true;
            }
            drop(f);
            if left.is_zero() || conn.reset_within(pause) {
                conn.cut(Cut::Refused);
                break;
            }
            left -= pause;
            pause = left.min(pause * 2);
            let request = Request::Connect {
                cell: conn.cell,
                port,
            };
            let sent = self.kernel.with(|send| {
                let mut f = lock(&conn.flow);
                f.full = false;
                // Over the connection to the kernel it was entered for.
                let cut = f.cut.is_some();
                drop(f);
                cut || send(&request.encode(conn.number)).is_ok()
            });
            if !sent {
                conn.cut(Cut::Lost);
            }
        }
        false
    }

    /// Whether `frame`, of the kernel, was of a connection, which has it now.
    pub fn take(&self, frame: &Frame) -> bool {
        let conn = lock(&self.state).open.get(&frame.id).cloned();
        let message = Message::decode(frame);
        let Some(conn) = conn else {
            // The last frames of one that ended crossed.
            return matches!(message, Ok(Message::Bytes(_)));
        };
        match message {
            Ok(Message::Done { .. }) => {
                lock(&conn.flow).opened = true;
                conn.news.notify_all();
            }
            Ok(Message::Failed {
                error: Error::Full, ..
            }) => {
                lock(&conn.flow).full = true;
                conn.news.notify_all();
            }
            Ok(Message::Failed { error, .. }) => {
                conn.cut(Cut::Refused);
                if error == Error::NoCell {
                    // Its end was not heard of: the record was lost.
                    self.ended(conn.cell);
                }
            }
            Ok(Message::Bytes(piece)) => conn.piece(piece),
            _ => conn.cut(Cut::Ours),
        }
        true
    }

    /// Frame `id` of the kernel could not be read; returns whether it was
    /// of a connection, which is cut.
    pub fn unreadable(&self, id: u32) -> bool {
        let conn = lock(&self.state).open.get(&id).cloned();
        conn.inspect(|c| c.cut(Cut::Ours)).is_some()
    }

    /// The connection to the kernel ended: every client's is reset (design
    /// D8). The way to the kernel is closed first, so that no connection is
    /// entered after.
    pub fn lost(&self) {
        let open: Vec<_> = lock(&self.state).open.values().cloned().collect();
        open.iter().for_each(|c| c.cut(Cut::Lost));
    }

    /// Sends the kernel `data` and `end`, with what the client took so far;
    /// returns whether the connection goes on. The count is read with the
    /// way to the kernel held, so that it never goes back there.
    fn send(&self, conn: &Conn, end: End, data: Vec<u8>) -> bool {
        let turn = lock(&self.turn);
        let sent = self.kernel.with(|send| {
            let taken = {
                let mut f = lock(&conn.flow);
                if f.cut.is_some() {
                    return true;
                }
                f.told = f.taken;
                f.sent = f.sent.wrapping_add(data.len() as u32);
                f.taken
            };
            send(&piece(conn.number, taken, end, data)).is_ok()
        });
        drop(turn);
        if !sent {
            conn.cut(Cut::Lost);
        }
        lock(&conn.flow).cut.is_none()
    }

    /// From the client to the cell.
    fn upload(&self, conn: &Conn) {
        let mut buf = [0; MAX_PIECE];
        loop {
            let Some(room) = conn.room() else {
                return;
            };
            match (&conn.stream).read(&mut buf[..room.min(MAX_PIECE)]) {
                Ok(0) => {
                    self.send(conn, End::Shut, Vec::new());
                    return;
                }
                Ok(n) => {
                    if !self.send(conn, End::Open, buf[..n].to_vec()) {
                        return;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return conn.cut(Cut::Ours),
            }
        }
    }

    /// From the cell to the client.
    fn download(&self, conn: &Conn) {
        while let Some(next) = conn.next() {
            let Some(data) = next else {
                // All of it arrived; the client may go on sending.
                let _ = conn.stream.shutdown(Shutdown::Write);
                return;
            };
            if !conn.write(&data) {
                return conn.cut(Cut::Ours);
            }
            let tell = {
                let mut f = lock(&conn.flow);
                f.taken = f.taken.wrapping_add(data.len() as u32);
                f.taken.wrapping_sub(f.told) >= TELL
            };
            if tell && !self.send(conn, End::Open, Vec::new()) {
                return;
            }
        }
    }
}

impl State {
    /// Whether a port waits for its cell.
    fn waits(&self) -> bool {
        self.taken.iter().any(|t| matches!(t.of, Of::Client(_)))
    }

    fn forget_ended(&mut self) {
        if !self.waits() {
            self.ended.clear();
        }
    }
}

/// The cell whose end `record` tells, if it tells one's. The kernel has no
/// name for a cell loaded and never resumed: the record's text has it.
pub fn ended(record: &rhizo_control::audit::Record) -> Option<u32> {
    if record.kind != rhizo_control::audit::Kind::Ended {
        return None;
    }
    match record.cell {
        0 => {
            let number = record.detail.strip_prefix(b"Killed: loaded cell ")?;
            std::str::from_utf8(number).ok()?.parse().ok()
        }
        cell => Some(cell),
    }
}

fn piece(connection: u32, taken: u32, end: End, data: Vec<u8>) -> Vec<u8> {
    let piece = Piece { taken, end, data };
    // Never answered: its identifier says nothing.
    Request::Bytes { connection, piece }.encode(connection)
}

/// Whether closing `stream` resets it or ends it after what was sent.
fn reset_on_close(stream: &TcpStream, reset: bool) -> std::io::Result<()> {
    let linger = libc::linger {
        l_onoff: i32::from(reset),
        l_linger: 0,
    };
    // SAFETY: a call on a descriptor `stream` holds open, with an option's
    // value that outlives it and its size.
    let done = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            (&raw const linger).cast(),
            size_of::<libc::linger>() as libc::socklen_t,
        )
    };
    match done {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Why a connection was cut short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// The kernel did not open it.
    Refused,
    /// The kernel said so, or its connection is gone: it is not told.
    Lost,
    /// The client went, or the kernel broke a bound: the kernel is told.
    Ours,
}

/// One client's connection to a cell's port.
struct Conn {
    /// Given to nothing else until this is dropped, by all its threads.
    number: u32,
    watches: Arc<Mutex<Watches>>,
    cell: u32,
    stream: TcpStream,
    flow: Mutex<Flow>,
    /// Something of `flow` changed that a thread may wait for.
    news: Condvar,
}

impl Drop for Conn {
    fn drop(&mut self) {
        lock(&self.watches).free(self.number);
    }
}

/// Counts of bytes wrap, on both sides alike.
#[derive(Default)]
struct Flow {
    opened: bool,
    /// The kernel said that the listener's queue is full, and was not asked
    /// again since.
    full: bool,
    /// Sent to the kernel, and read by the cell.
    sent: u32,
    read: u32,
    /// Got from the kernel, taken by the client, and what the kernel was
    /// told of that.
    got: u32,
    taken: u32,
    told: u32,
    /// What the client did not take yet, at most [`WINDOW`]: bytes and not
    /// pieces, whose size the cell chooses.
    queue: VecDeque<u8>,
    /// The cell sends no more.
    shut: bool,
    cut: Option<Cut>,
}

impl Conn {
    /// Ends it short, once: both its threads stop.
    fn cut(&self, why: Cut) {
        lock(&self.flow).cut.get_or_insert(why);
        self.news.notify_all();
        // Wakes a read; the client is told by the close.
        let _ = self.stream.shutdown(Shutdown::Read);
    }

    /// Waits for `ready` or a cut; `None` if it was cut.
    fn wait(&self, ready: impl Fn(&Flow) -> bool) -> Option<MutexGuard<'_, Flow>> {
        let waits = |f: &mut Flow| f.cut.is_none() && !ready(f);
        let f = self.news.wait_while(lock(&self.flow), waits);
        let f = f.unwrap_or_else(|e| e.into_inner());
        f.cut.is_none().then_some(f)
    }

    /// Whether the client resets the connection within `time`, which this
    /// waits. One that only ended its side may still read the answer.
    fn reset_within(&self, time: Duration) -> bool {
        let mut poll = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events: 0,
            revents: 0,
        };
        // SAFETY: one entry, of a descriptor `stream` holds open.
        unsafe { libc::poll(&mut poll, 1, time.as_millis() as i32) > 0 }
    }

    /// Waits until the cell has room; how much, or `None` once cut.
    fn room(&self) -> Option<usize> {
        let room = |f: &Flow| WINDOW.saturating_sub(f.sent.wrapping_sub(f.read));
        self.wait(|f| room(f) > 0).map(|f| room(&f) as usize)
    }

    /// Waits for what the client gets next: `Some(None)` once that was all,
    /// `None` once cut.
    fn next(&self) -> Option<Option<Vec<u8>>> {
        let mut f = self.wait(|f| f.shut || !f.queue.is_empty())?;
        let n = f.queue.len().min(MAX_PIECE);
        Some((n > 0).then(|| f.queue.drain(..n).collect()))
    }

    /// Writes `data` to the client; returns whether it could. A client that
    /// reads nothing is waited for until the connection is cut.
    fn write(&self, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            match (&self.stream).write(data) {
                Ok(0) => return false,
                Ok(n) => data = &data[n..],
                Err(e) => match e.kind() {
                    ErrorKind::Interrupted => {}
                    ErrorKind::WouldBlock if lock(&self.flow).cut.is_none() => {}
                    _ => return false,
                },
            }
        }
        true
    }

    /// Takes a piece from the kernel, never waiting. One past a bound cuts
    /// the connection: this side holds no more than its window, whoever
    /// sends.
    fn piece(&self, piece: Piece) {
        if piece.end == End::Reset {
            return self.cut(Cut::Lost);
        }
        let kept = {
            let mut f = lock(&self.flow);
            let len = piece.data.len() as u32;
            let read = piece.taken.wrapping_sub(f.read) <= f.sent.wrapping_sub(f.read);
            let fits = f.got.wrapping_sub(f.taken) + len <= WINDOW;
            let kept = read && fits && !(f.shut && len > 0);
            if kept {
                f.read = piece.taken;
                f.got = f.got.wrapping_add(len);
                f.queue.extend(piece.data);
                f.shut |= piece.end == End::Shut;
            }
            kept
        };
        match kept {
            true => self.news.notify_all(),
            false => self.cut(Cut::Ours),
        }
    }
}

#[cfg(test)]
mod tests;
