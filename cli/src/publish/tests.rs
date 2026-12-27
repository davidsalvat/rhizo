//! The server's side against a fake kernel: what it is asked, in frames,
//! and what it answers.

use super::*;
use rhizo_control::audit::{Kind, Record};
use rhizo_control::{Body, Decoder, Item};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

const SOON: Duration = Duration::from_secs(20);
const CELL: u32 = 5;
const OPERATOR: Client = 1;

/// Gives what is sent to the kernel, as frames.
struct Link(Sender<Frame>, Decoder);

impl Write for Link {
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

fn link() -> (Writer, Receiver<Frame>) {
    let (tx, sent) = channel();
    (Writer::new(Box::new(Link(tx, Decoder::new()))), sent)
}

/// The server's ports, what they sent the kernel, and the audit log.
struct World {
    ports: Arc<Ports>,
    sent: Receiver<Frame>,
    kernel: Writer,
    watches: Arc<Mutex<Watches>>,
    dir: Dir,
}

impl World {
    /// One operator is connected; its cells reach port 11434 of the host.
    fn new(name: &str) -> Self {
        Self::over(name, true)
    }

    /// [`new`](Self::new), the kernel reached over vsock or a serial line.
    fn over(name: &str, vsock: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("rhizo-publish-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = Dir(dir);
        dir.create().unwrap();
        let (kernel, sent) = link();
        let mut watches = Watches::new();
        watches.client(OPERATOR);
        let watches = Arc::new(Mutex::new(watches));
        let floor = Floor {
            carved: vec![crate::tree::endpoint_rule("10.0.2.2:11434").unwrap()],
            ..Floor::default()
        };
        let own = vec![Ipv4Addr::new(10, 0, 2, 2)];
        let ports = Ports::new(
            kernel.clone(),
            Arc::clone(&watches),
            vsock,
            dir.clone(),
            floor,
            own,
        );
        World {
            ports,
            sent,
            kernel,
            watches,
            dir,
        }
    }

    fn ask(&self, client: Client, bytes: &[u8]) -> Result<(), String> {
        let frame = decoded(bytes);
        let reply = self
            .ports
            .request(client, &frame)
            .expect("a request of its");
        match Message::decode(&decoded(&reply)).unwrap() {
            Message::Done { .. } => Ok(()),
            Message::Failed { message, .. } => Err(String::from_utf8(message).unwrap()),
            other => panic!("{other:?}"),
        }
    }

    fn listen(&self, at: SocketAddrV4) -> Result<(), String> {
        self.ask(
            OPERATOR,
            &listen_request(1, &[Port { host: at, cell: 80 }], false),
        )
    }

    fn name(&self, cell: u32) {
        self.ask(OPERATOR, &name_request(2, cell)).unwrap();
    }

    /// A port of the host published for [`CELL`].
    fn published(&self) -> SocketAddrV4 {
        let at = free_port();
        self.listen(at).unwrap();
        self.name(CELL);
        at
    }

    /// The next request the kernel got, and its identifier.
    fn next(&self) -> (u32, Request) {
        let frame = self.sent.recv_timeout(SOON).expect("a request");
        (frame.id, Request::decode(&frame).unwrap())
    }

    /// What the server does with `message` of the kernel under `id`.
    fn give(&self, id: u32, message: &Message) {
        assert!(
            self.ports.take(&decoded(&message.encode(id))),
            "not a connection's"
        );
    }

    fn bytes(&self, id: u32, taken: u32, end: End, data: Vec<u8>) {
        self.give(id, &Message::Bytes(Piece { taken, end, data }));
    }

    /// A client's connection to `at`, as the kernel opened it.
    fn client(&self, at: SocketAddrV4) -> (TcpStream, u32) {
        let client = TcpStream::connect(at).unwrap();
        client.set_read_timeout(Some(SOON)).unwrap();
        let (number, request) = self.next();
        assert_eq!(
            request,
            Request::Connect {
                cell: CELL,
                port: 80
            }
        );
        self.give(number, &done());
        (client, number)
    }

    /// The next piece for connection `number`.
    fn piece(&self, number: u32) -> Piece {
        match self.next() {
            (id, Request::Bytes { connection, piece }) => {
                assert_eq!((id, connection), (number, number));
                piece
            }
            other => panic!("{other:?}"),
        }
    }

    /// Waits until `n` connections are open.
    fn open(&self, n: usize) {
        let deadline = Instant::now() + SOON;
        while lock(&self.ports.state).open.len() != n {
            assert!(Instant::now() < deadline, "not {n} connections");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The kinds of the server's own records.
    fn records(&self) -> Vec<String> {
        let mut kinds = Vec::new();
        for file in std::fs::read_dir(crate::audit::dir(&self.dir.0))
            .into_iter()
            .flatten()
            .flatten()
        {
            let text = std::fs::read_to_string(file.path()).unwrap_or_default();
            for kind in ["published", "unpublished"] {
                let field = format!("\"kind\":\"{kind}\"");
                kinds.extend(vec![kind.to_string(); text.matches(&field).count()]);
            }
        }
        kinds
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir.0);
    }
}

fn decoded(bytes: &[u8]) -> Frame {
    let mut decoder = Decoder::new();
    let mut items = bytes.iter().filter_map(|&b| decoder.push(b));
    match items.next() {
        Some(Item::Frame(frame)) => frame,
        other => panic!("{other:?}"),
    }
}

fn done() -> Message {
    Message::Done {
        ns: 1,
        body: Body::None,
    }
}

fn failed(error: Error) -> Message {
    Message::Failed {
        ns: 1,
        error,
        message: Vec::new(),
    }
}

/// A port of 127.0.0.2 nobody listens on. It is below those the system hands
/// out, which another program could get before the test takes it, and apart
/// from those of tests that run at once in this process or another.
fn free_port() -> SocketAddrV4 {
    static TAKEN: AtomicU32 = AtomicU32::new(0);
    loop {
        let n = TAKEN.fetch_add(1, Ordering::Relaxed);
        let port = 15_000 + ((std::process::id() * 97 + n) % 16_000) as u16;
        if TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok() {
            return SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 2), port);
        }
    }
}

/// Whether nobody listens on `at` within a while.
fn closes(at: SocketAddrV4) -> bool {
    let deadline = Instant::now() + SOON;
    while TcpListener::bind(at).is_err() {
        if Instant::now() > deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

/// Scenario "A busy port": none of a command's ports stays taken.
#[test]
fn a_busy_port_is_refused_by_name() {
    let w = World::new("busy");
    let (free, busy) = (free_port(), free_port());
    let _held = TcpListener::bind(busy).unwrap();
    let ports = [free, busy].map(|host| Port { host, cell: 80 });
    let why = w
        .ask(OPERATOR, &listen_request(1, &ports, false))
        .unwrap_err();
    assert!(why.contains(&busy.to_string()), "{why}");
    assert!(closes(free));
}

/// Scenarios "Every interface" and "In the model's place".
#[test]
fn addresses_others_reach_are_refused() {
    let w = World::new("addresses");
    let ask = |ip: [u8; 4], port, beyond| {
        let host = SocketAddrV4::new(ip.into(), port);
        let asked = w.ask(
            OPERATOR,
            &listen_request(1, &[Port { host, cell: 80 }], beyond),
        );
        w.ports.gone(OPERATOR);
        asked
    };
    let port = free_port().port();
    let why = ask([0, 0, 0, 0], port, false).unwrap_err();
    assert!(why.contains("--publish-beyond-this-host") && why.contains("other machines"));
    ask([0, 0, 0, 0], port, true).unwrap();
    for ip in [[127, 0, 0, 1], [0, 0, 0, 0]] {
        let why = ask(ip, 11434, true).unwrap_err();
        assert!(why.contains("11434"), "{why}");
    }
    assert!(
        w.ports
            .allowed("127.0.0.2:11434".parse().unwrap(), false)
            .is_ok()
    );
    assert!(ask([127, 0, 0, 2], 0, false).is_err());
}

/// A port nobody named a cell for closes with its client; one whose cell
/// ended before it was named, at once.
#[test]
fn a_port_without_a_cell_closes() {
    let w = World::new("unnamed");
    let at = free_port();
    w.listen(at).unwrap();
    assert!(TcpListener::bind(at).is_err());
    lock(&w.watches).gone(OPERATOR);
    w.ports.gone(OPERATOR);
    assert!(closes(at));
    // Asked for by a client that went meanwhile.
    w.listen(at).unwrap();
    assert!(closes(at));

    lock(&w.watches).client(OPERATOR);
    w.listen(at).unwrap();
    w.ports.ended(CELL);
    assert!(TcpListener::bind(at).is_err(), "it may be another's");
    w.name(CELL);
    assert!(closes(at));
    assert_eq!(w.records(), ["published", "unpublished"]);
}

/// Every byte arrives in order both ways, and each end by itself.
#[test]
fn bytes_go_both_ways_within_the_windows() {
    const N: usize = 1 << 20;
    let w = World::new("both");
    let at = w.published();
    let (client, number) = w.client(at);
    let sends = thread::spawn(move || {
        (&client).write_all(&pattern(N)).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut got = Vec::new();
        (&client).read_to_end(&mut got).unwrap();
        got
    });
    // The cell reads nothing before its queue is full.
    let mut got = Vec::new();
    while got.len() < WINDOW as usize {
        got.extend(w.piece(number).data);
    }
    assert_eq!(got.len(), WINDOW as usize);
    thread::sleep(Duration::from_millis(50));
    assert!(
        w.sent.try_recv().is_err(),
        "more than the cell has room for"
    );
    loop {
        w.bytes(number, got.len() as u32, End::Open, Vec::new());
        let piece = w.piece(number);
        got.extend(piece.data);
        if piece.end == End::Shut {
            break;
        }
    }
    assert!(got == pattern(N));
    // Back, as fast as the client takes it.
    let (mut sent, mut taken) = (0, 0);
    while sent < N {
        if sent - taken < WINDOW as usize {
            let data = got[sent..N.min(sent + MAX_PIECE)].to_vec();
            sent += data.len();
            w.bytes(number, N as u32, End::Open, data);
        } else {
            let now = w.piece(number).taken as usize;
            assert!(now > taken && now <= sent, "{taken}, then {now} of {sent}");
            taken = now;
        }
    }
    w.bytes(number, N as u32, End::Shut, Vec::new());
    assert!(sends.join().unwrap() == pattern(N));
    w.open(0);
    assert_eq!(lock(&w.watches).number(), number + 1);
}

/// Scenario "A client that reads nothing": the server keeps one window for
/// it, and the next client is served. A kernel that sends past the window is
/// not believed.
#[test]
fn a_client_that_reads_nothing_holds_one_window() {
    let w = World::new("stuck");
    let at = w.published();
    let (stuck, number) = w.client(at);
    let conn = Arc::clone(&lock(&w.ports.state).open[&number]);
    let (mut sent, mut taken) = (0u32, 0u32);
    // The host's own buffers take some first.
    loop {
        if sent - taken + MAX_PIECE as u32 <= WINDOW {
            w.bytes(number, 0, End::Open, vec![7; MAX_PIECE]);
            sent += MAX_PIECE as u32;
        } else {
            match w.sent.recv_timeout(Duration::from_millis(500)) {
                Ok(f) => match Request::decode(&f) {
                    Ok(Request::Bytes { piece, .. }) => taken = piece.taken,
                    other => panic!("{other:?}"),
                },
                Err(_) => break,
            }
        }
    }
    assert!(lock(&conn.flow).queue.len() <= WINDOW as usize);
    let (mut other, second) = w.client(at);
    w.bytes(second, 0, End::Shut, b"page".to_vec());
    let mut page = Vec::new();
    other.read_to_end(&mut page).unwrap();
    assert_eq!(page, b"page");
    drop(other);
    assert_eq!(w.piece(second).end, End::Shut);

    w.bytes(number, 0, End::Open, vec![7; 5 * MAX_PIECE]);
    assert_eq!(w.piece(number).end, End::Reset);
    w.open(0);
    drop((stuck, conn));
}

/// The cell chooses how small its pieces are, not what the server holds: a
/// window of them, a byte each, takes a window of memory.
#[test]
fn pieces_of_one_byte_hold_no_more_than_a_window() {
    let (w, listener) = (
        World::new("small"),
        TcpListener::bind("127.0.0.2:0").unwrap(),
    );
    let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    // No thread carries it: nothing leaves its queue.
    let stream = listener.accept().unwrap().0;
    let conn = w.ports.connect(stream, CELL, 80).unwrap();
    let (number, _) = w.next();
    let sent = pattern(WINDOW as usize);
    for &b in &sent {
        w.bytes(number, 0, End::Open, vec![b]);
    }
    let f = lock(&conn.flow);
    assert_eq!((f.queue.len(), f.cut), (WINDOW as usize, None));
    assert!(
        f.queue.capacity() <= WINDOW as usize,
        "{}",
        f.queue.capacity()
    );
    drop(f);
    let mut got = Vec::new();
    while got.len() < sent.len() {
        got.extend(conn.next().unwrap().unwrap());
    }
    assert!(got == sent);
}

/// Scenarios "Nobody listens" and, for a cell whose end was not heard of,
/// its port.
#[test]
fn a_refused_connection_closes_without_a_byte() {
    let w = World::new("refused");
    let at = w.published();
    for error in [Error::Failed, Error::NotRunning, Error::NoCell] {
        let mut client = TcpStream::connect(at).unwrap();
        client.set_read_timeout(Some(SOON)).unwrap();
        let (number, _) = w.next();
        w.give(number, &failed(error));
        assert_eq!(client.read(&mut [0; 8]).unwrap(), 0);
        w.open(0);
    }
    assert!(closes(at));
}

/// Scenario "More clients at once than wait": a listener that lets five wait
/// has twenty clients, each served once.
#[test]
fn clients_a_full_queue_refuses_are_all_served_in_the_end() {
    let w = World::new("burst");
    let at = w.published();
    let clients: Vec<_> = (0..20)
        .map(|_| {
            let client = TcpStream::connect(at).unwrap();
            client.set_read_timeout(Some(SOON)).unwrap();
            client
        })
        .collect();
    let (mut waiting, mut refused, mut served) = (0, 0, HashSet::new());
    while served.len() < clients.len() {
        let (number, request) = w.next();
        assert_eq!(
            request,
            Request::Connect {
                cell: CELL,
                port: 80
            }
        );
        if waiting < 5 {
            waiting += 1;
            w.give(number, &done());
            w.bytes(number, 0, End::Shut, b"page".to_vec());
            assert!(served.insert(number), "{number} opened twice");
        } else {
            refused += 1;
            w.give(number, &failed(Error::Full));
            // The cell accepts five for every ten it refused.
            waiting = if refused % 10 == 0 { 0 } else { 5 };
        }
    }
    assert!(refused >= 10);
    for mut client in clients {
        let mut page = Vec::new();
        client.read_to_end(&mut page).unwrap();
        assert_eq!(page, b"page");
    }
}

/// Scenario "A queue that stays full": the client is held about a second,
/// one of its cell's all along, and then closed with nothing; one that goes,
/// or whose cell stops listening or is suspended, is not asked for again.
#[test]
fn a_held_client_is_let_go() {
    let w = World::new("held");
    let at = w.published();
    let started = Instant::now();
    let mut client = TcpStream::connect(at).unwrap();
    client.set_read_timeout(Some(SOON)).unwrap();
    let mut tries = 0;
    let first = w.next().0;
    let mut number = first;
    loop {
        tries += 1;
        assert_eq!((number, lock(&w.ports.state).open.len()), (first, 1));
        w.give(number, &failed(Error::Full));
        match w.sent.recv_timeout(2 * HOLD) {
            Ok(frame) => number = frame.id,
            Err(_) => break,
        }
    }
    assert!(
        started.elapsed() >= HOLD && (3..=20).contains(&tries),
        "{tries}"
    );
    assert_eq!(client.read(&mut [0; 8]).unwrap(), 0);
    w.open(0);

    for error in [Error::Failed, Error::NotRunning] {
        let mut client = TcpStream::connect(at).unwrap();
        client.set_read_timeout(Some(SOON)).unwrap();
        w.give(w.next().0, &failed(Error::Full));
        w.give(w.next().0, &failed(error));
        assert_eq!(client.read(&mut [0; 8]).unwrap(), 0);
        w.open(0);
    }
    let gone = TcpStream::connect(at).unwrap();
    let number = w.next().0;
    reset_on_close(&gone, true).unwrap();
    drop(gone);
    w.give(number, &failed(Error::Full));
    w.open(0);
    assert!(w.sent.try_recv().is_err(), "asked for a client that went");
}

/// Scenario "A held client that sent all it had".
#[test]
fn a_held_client_that_ended_its_side_is_served() {
    let w = World::new("held-half");
    let at = w.published();
    let mut client = TcpStream::connect(at).unwrap();
    client.set_read_timeout(Some(SOON)).unwrap();
    client.write_all(b"GET /").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let number = w.next().0;
    for _ in 0..3 {
        w.give(number, &failed(Error::Full));
        assert!(matches!(w.next(), (n, Request::Connect { .. }) if n == number));
    }
    w.give(number, &done());
    let mut request = Vec::new();
    loop {
        let piece = w.piece(number);
        request.extend(piece.data);
        if piece.end == End::Shut {
            break;
        }
    }
    assert_eq!(request, b"GET /");
    let taken = request.len() as u32;
    w.bytes(number, taken, End::Open, b"a pa".to_vec());
    w.bytes(number, taken, End::Shut, b"ge".to_vec());
    let mut page = Vec::new();
    client.read_to_end(&mut page).unwrap();
    assert_eq!(page, b"a page");
    w.open(0);
}

/// A link lost while a client is held resets it, and it is not asked for
/// over the next one.
#[test]
fn a_lost_link_resets_a_held_client() {
    let w = World::new("held-lost");
    let at = w.published();
    let mut client = TcpStream::connect(at).unwrap();
    client.set_read_timeout(Some(SOON)).unwrap();
    w.give(w.next().0, &failed(Error::Full));
    w.kernel.close();
    w.ports.lost();
    let (next, sent) = link();
    w.kernel.replace(next);
    let e = client.read(&mut [0; 8]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ConnectionReset);
    w.open(0);
    assert!(sent.try_recv().is_err());
}

/// Scenario "One connection too many".
#[test]
fn the_65th_connection_of_a_cell_closes_at_once() {
    let w = World::new("many");
    let at = w.published();
    let mut clients: Vec<_> = (0..PER_CELL).map(|_| w.client(at)).collect();
    let mut over = TcpStream::connect(at).unwrap();
    over.set_read_timeout(Some(SOON)).unwrap();
    assert!(matches!(over.read(&mut [0; 8]), Ok(0) | Err(_)));
    assert!(w.sent.try_recv().is_err(), "the kernel is not asked");
    let (client, number) = clients.pop().unwrap();
    // It goes without a word: the cell reads an end, and closes.
    drop(client);
    assert_eq!(w.piece(number).end, End::Shut);
    w.bytes(number, 0, End::Shut, Vec::new());
    w.open(PER_CELL - 1);
    clients.push(w.client(at));
}

/// Scenario "Lost in the middle of an upload": the clients are reset, never
/// closed in order, and the port serves over the next connection.
#[test]
fn a_lost_link_resets_every_client() {
    let w = World::new("lost");
    let at = w.published();
    let (mut client, number) = w.client(at);
    client.write_all(b"half").unwrap();
    assert_eq!(w.piece(number).data, b"half");
    let mut waits = TcpStream::connect(at).unwrap();
    waits.set_read_timeout(Some(SOON)).unwrap();
    assert!(matches!(w.next().1, Request::Connect { .. }));
    w.kernel.close();
    w.ports.lost();
    for client in [&mut client, &mut waits] {
        let e = client.read(&mut [0; 8]).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::ConnectionReset);
    }
    w.open(0);
    // None while there is no link.
    let mut early = TcpStream::connect(at).unwrap();
    early.set_read_timeout(Some(SOON)).unwrap();
    assert!(early.read(&mut [0; 8]).is_err());
    w.open(0);

    let (next, sent) = link();
    w.kernel.replace(next);
    let mut again = TcpStream::connect(at).unwrap();
    let frame = sent.recv_timeout(SOON).unwrap();
    assert!(matches!(
        Request::decode(&frame),
        Ok(Request::Connect { .. })
    ));
    w.give(frame.id, &done());
    w.bytes(frame.id, 0, End::Shut, b"served".to_vec());
    let mut got = Vec::new();
    again.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"served");
    // A late frame of a connection that ended is nobody's.
    w.bytes(number, 0, End::Open, b"late".to_vec());
}

/// A reset goes on as one, from the kernel to the client and back.
#[test]
fn resets_go_on_as_resets() {
    let w = World::new("resets");
    let at = w.published();
    let (mut client, number) = w.client(at);
    w.bytes(number, 0, End::Reset, Vec::new());
    let e = client.read(&mut [0; 8]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ConnectionReset);
    w.open(0);
    let (client, number) = w.client(at);
    reset_on_close(&client, true).unwrap();
    drop(client);
    assert_eq!(w.piece(number).end, End::Reset);
    w.open(0);
    assert!(w.sent.try_recv().is_err(), "the kernel is told once");
}

/// A cell's end closes its port, and its connections end as the kernel says.
#[test]
fn a_port_closes_with_its_cell() {
    let w = World::new("ends");
    let at = w.published();
    let (mut client, number) = w.client(at);
    w.ports.ended(CELL + 1);
    assert!(TcpListener::bind(at).is_err());
    let row = shown(&listed(&w.dir), CELL);
    assert_eq!(row, format!("  {at} -> 80"));
    assert_eq!(shown(&listed(&w.dir), CELL + 1), "");
    w.ports.ended(CELL);
    w.bytes(number, 0, End::Shut, b"last words".to_vec());
    let mut got = Vec::new();
    client.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"last words");
    drop(client);
    assert!(TcpStream::connect(at).is_err());
    assert_eq!(listed(&w.dir), []);
    assert_eq!(w.records(), ["published", "unpublished"]);
    crate::audit::verify(&crate::audit::dir(&w.dir.0)).unwrap();
}

#[test]
fn the_record_of_an_end_names_its_cell() {
    let record = |kind, cell, detail: &[u8]| Record {
        seq: 1,
        ns: 1,
        kind,
        cell,
        domain: 0,
        count: 1,
        dropped: 0,
        detail: detail.to_vec(),
    };
    assert_eq!(ended(&record(Kind::Ended, 7, b"Exited(0)")), Some(7));
    let never_resumed = record(Kind::Ended, 0, b"Killed: loaded cell 9");
    assert_eq!(ended(&never_resumed), Some(9));
    assert_eq!(ended(&record(Kind::Created, 7, b"")), None);
}

/// Requests that do not decode are refused, and others are not taken.
#[test]
fn malformed_requests_are_refused() {
    let w = World::new("malformed");
    for payload in [
        &[][..],
        &[0],
        &[2, 127, 0, 0, 2, 1, 1, 1, 1],
        &[0; 8],
        &[0; 10],
    ] {
        assert!(w.ask(OPERATOR, &encode_frame(LISTEN, 1, payload)).is_err());
    }
    assert!(w.ask(OPERATOR, &encode_frame(NAME, 1, &[0; 5])).is_err());
    let list = decoded(&Request::List.encode(1));
    assert!(w.ports.request(OPERATOR, &list).is_none());
}

/// Scenario "QEMU without a socket device".
#[test]
fn a_vm_without_vsock_publishes_nothing() {
    let w = World::over("serial", false);
    let at = free_port();
    let why = w.listen(at).unwrap_err();
    assert!(why.contains("/dev/vhost-vsock"), "{why}");
    assert!(TcpListener::bind(at).is_ok());
}

fn given(words: &str) -> Result<Publish, String> {
    let words: Vec<String> = words.split(' ').map(String::from).collect();
    let mut publish = Publish::default();
    let mut it = words.iter();
    while let Some(word) = it.next() {
        assert!(publish.option(word, &mut it)?, "{word}");
    }
    publish.check().map(|()| publish)
}

#[test]
fn ports_are_given_with_or_without_an_address() {
    let p = given("--publish 8080:80 --publish 127.0.0.3:1:65535").unwrap();
    let port = |host: &str, cell| Port {
        host: host.parse().unwrap(),
        cell,
    };
    let expected = [port("127.0.0.2:8080", 80), port("127.0.0.3:1", 65535)];
    assert_eq!(p.ports, expected);
    assert!(!p.beyond);
    let beyond = given("--publish 0.0.0.0:1:2 --publish-beyond-this-host");
    assert!(beyond.unwrap().beyond);
    for bad in [
        "8080",
        "0:80",
        "80:0",
        "localhost:80:80",
        "65536:1",
        "1:2:3:4",
        "::1:80:80",
        "",
    ] {
        let why = given(&format!("--publish {bad}")).unwrap_err();
        assert!(why.contains("[ADDRESS:]HOST:CELL"), "{bad}: {why}");
    }
    assert!(given("--publish").is_err());
    assert!(given("--publish-beyond-this-host").is_err());
}

/// Requirement "A browser outside WSL".
#[test]
fn only_wsl_is_told_of_a_browser_on_windows() {
    let wsl = "6.6.87.2-microsoft-standard-WSL2";
    let p = given("--publish 8080:80").unwrap();
    let said = p.windows_hint(wsl).unwrap();
    assert!(said.contains("--publish 127.0.0.1:8080:80") && said.contains("cookies"));
    assert_eq!(p.windows_hint("6.8.0-45-generic"), None);
    let there = given("--publish 127.0.0.1:8080:80").unwrap();
    assert_eq!(there.windows_hint(wsl), None);
}

/// Lets a frame through each time it is told to.
struct Slow(Link, Receiver<()>);

impl Write for Slow {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _ = self.1.recv();
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Scenario "A request behind uploads": it waits for the one connection
/// that sends, not for all that have something to.
#[test]
fn a_request_does_not_wait_for_every_upload() {
    const UPLOADS: usize = 32;
    let w = World::new("turn");
    let at = w.published();
    let clients: Vec<_> = (0..UPLOADS).map(|_| w.client(at)).collect();
    let (go, slow) = channel();
    let (tx, sent) = channel();
    let link = Slow(Link(tx, Decoder::new()), slow);
    w.kernel.replace(Writer::new(Box::new(link)));
    for (client, _) in &clients {
        (&*client).write_all(&[1; 100]).unwrap();
    }
    // Each has read its client's bytes and waits to send them.
    thread::sleep(Duration::from_millis(200));
    let kernel = w.kernel.clone();
    let asks = thread::spawn(move || kernel.send(&Request::List.encode(7)));
    thread::sleep(Duration::from_millis(200));
    let mut before = 0;
    loop {
        go.send(()).unwrap();
        let frame = sent.recv_timeout(SOON).unwrap();
        if frame.id == 7 && Request::decode(&frame) == Ok(Request::List) {
            break;
        }
        before += 1;
    }
    assert!(before < UPLOADS / 2, "{before} uploads went first");
    drop(go);
    asks.join().unwrap().unwrap();
}
