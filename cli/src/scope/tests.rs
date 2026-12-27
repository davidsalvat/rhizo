use super::*;
use rhizo_control::PREVIOUS;
use std::fs::File;
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(20);

fn read_frame(from: &mut UnixStream) -> Frame {
    let mut decoder = Decoder::any_version();
    let mut byte = [0];
    loop {
        from.read_exact(&mut byte).expect("a frame");
        if let Some(Item::Frame(f)) = decoder.push(byte[0]) {
            return f;
        }
    }
}

/// A client of a socket scoped to cell 3, and what stands in for the VM's
/// server and its kernel.
struct Rig {
    client: UnixStream,
    server: UnixStream,
    slots: Arc<AtomicUsize>,
}

fn rig() -> Rig {
    logged(None)
}

/// A rig whose scope looks for the records of saves in `log`.
fn logged(log: Option<&Path>) -> Rig {
    with(Scope {
        log: log.map(PathBuf::from),
        ..scope()
    })
}

/// Cell 3's scope in a VM of 4 MiB, whose clients may save.
fn scope() -> Scope {
    Scope {
        root: 3,
        save: true,
        vmm: Vmm::QemuMicrovm,
        log: None,
        dir: std::env::temp_dir(),
        free: |_| Ok(1 << 40),
        memory: 4 << 20,
        slots: Arc::default(),
    }
}

/// Another client of the scope that counts its transfers in `slots`.
fn beside(slots: &Arc<AtomicUsize>) -> Rig {
    with(Scope {
        slots: Arc::clone(slots),
        ..scope()
    })
}

fn with(of: Scope) -> Rig {
    let (client, theirs) = UnixStream::pair().unwrap();
    let (server, vm) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(SOON)).unwrap();
    server.set_read_timeout(Some(SOON)).unwrap();
    let slots = Arc::clone(&of.slots);
    thread::spawn(move || relay(&theirs, &vm, &Arc::new(of)));
    Rig {
        client,
        server,
        slots,
    }
}

impl Rig {
    /// Sends `bytes` to the relay, `fd` passed with them.
    fn pass(&self, bytes: &[u8], fd: &impl AsRawFd) {
        let mut iov = libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        };
        let mut control = [0u64; 4];
        // SAFETY: an all-zero `msghdr` names nothing; the message built in
        // `control` is one descriptor long, which it has room for.
        let sent = unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(4) as _;
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(4) as _;
            libc::CMSG_DATA(c)
                .cast::<i32>()
                .write_unaligned(fd.as_raw_fd());
            libc::sendmsg(self.client.as_raw_fd(), &msg, 0)
        };
        assert_eq!(sent, bytes.len() as isize);
    }

    /// The transfer the kernel is asked for next: its request's identifier
    /// and where it is to connect.
    fn asked(&mut self) -> (u32, rhizo_control::Host) {
        let frame = read_frame(&mut self.server);
        let Ok(Request::Scoped {
            root: 3, request, ..
        }) = Request::decode(&frame)
        else {
            panic!("not a request scoped to cell 3");
        };
        let mut request = *request;
        let (host, _) = transfer::endpoint(&mut request).expect("a transfer");
        (frame.id, *host)
    }

    fn reply(&self, id: u32, message: &Message) {
        (&self.server).write_all(&message.encode(id)).unwrap();
    }

    fn answer(&mut self) -> Message {
        Message::decode(&read_frame(&mut self.client)).unwrap()
    }

    /// Whether every transfer's thread is gone, and with it the listener,
    /// the connection and the descriptor it owns.
    fn ends(&self) {
        let end = Instant::now() + SOON;
        while self.slots.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            assert!(Instant::now() < end, "a transfer goes on");
            thread::sleep(Duration::from_millis(2));
        }
    }
}

/// The kernel's connection to where a request sent it.
fn connect(host: rhizo_control::Host) -> TcpStream {
    let mut kernel = TcpStream::connect(("127.0.0.1", host.port)).expect("the relay listens");
    kernel.set_read_timeout(Some(SOON)).unwrap();
    kernel.write_all(&host.token.to_le_bytes()).unwrap();
    kernel
}

fn done(bytes: u64) -> Message {
    Message::Done {
        ns: 1,
        body: rhizo_control::Body::Bytes(bytes),
    }
}

fn failed(message: &Message) -> String {
    let Message::Failed { message, .. } = message else {
        panic!("not refused: {message:?}");
    };
    String::from_utf8(message.clone()).unwrap()
}

/// The address a client names: a listener of its own.
fn named(listener: &std::net::TcpListener) -> rhizo_control::Host {
    rhizo_control::Host {
        ip: [127, 0, 0, 1],
        port: listener.local_addr().unwrap().port(),
        token: 7,
    }
}

fn nowhere() -> rhizo_control::Host {
    rhizo_control::Host {
        ip: [203, 0, 113, 1],
        port: 9,
        token: 7,
    }
}

fn save(host: rhizo_control::Host) -> Request {
    Request::Save {
        cell: 4,
        host,
        track: false,
        since: None,
    }
}

fn load(size: u64) -> Request {
    Request::Load {
        size,
        template: false,
        host: nowhere(),
        placement: rhizo_control::Placement::root(),
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    }
}

/// Whether this process runs the test `name` alone; if not, runs it in one
/// that does.
fn alone(name: &str) -> bool {
    const ALONE: &str = "RHIZO_SCOPE_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--test-threads=1"])
        .arg(format!("scope::tests::{name}"))
        .env(ALONE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stdout).into_owned();
    assert!(run.status.success() && said.contains("1 passed"), "{said}");
    false
}

fn temp(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rhizo-scope-{tag}-{}", std::process::id()))
}

/// Every request goes on scoped to the subtree, under the client's
/// identifier and in its version; what is not a request comes back
/// refused; a scoped one goes on nested, for the kernel to refuse.
#[test]
fn requests_go_on_scoped() {
    let mut rig = rig();
    let scoped = |request| Request::Scoped {
        root: 3,
        save: true,
        request: Box::new(request),
    };
    rig.client
        .write_all(&Request::KillTree(9).encode(7))
        .unwrap();
    let on = read_frame(&mut rig.server);
    assert_eq!(on.id, 7);
    assert_eq!(Request::decode(&on), Ok(scoped(Request::KillTree(9))));
    let old = Request::Kill(9).encode_as(PREVIOUS, 8).unwrap();
    rig.client.write_all(&old).unwrap();
    let on = read_frame(&mut rig.server);
    assert_eq!((on.version, on.id), (PREVIOUS, 8));
    assert_eq!(Request::decode(&on), Ok(scoped(Request::Kill(9))));
    // A reply is no request.
    let reply = Message::Hello { version: 4 }.encode(5);
    rig.client.write_all(&reply).unwrap();
    assert!(matches!(
        rig.answer(),
        Message::Failed {
            error: Error::UnknownKind,
            ..
        }
    ));
    // Nested: the kernel refuses it when it reads it.
    let nested = scoped(Request::List).encode(6);
    rig.client.write_all(&nested).unwrap();
    let on = read_frame(&mut rig.server);
    assert_eq!(Request::decode(&on), Err(Error::Malformed));
}

/// When the VM's server goes, its scoped clients read the end of the
/// connection instead of waiting for a reply.
#[test]
fn a_client_ends_with_the_vm() {
    let Rig {
        mut client, server, ..
    } = rig();
    let reply = Message::Hello { version: 4 }.encode(5);
    (&server).write_all(&reply).unwrap();
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got).expect("still waiting");
    assert_eq!(got, reply);
}

/// The kernel is sent to the relay's listener, never to the address the
/// client names, and the file goes to the client's descriptor.
#[test]
fn a_save_goes_to_the_descriptor_not_to_the_address() {
    let mut rig = rig();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let path = temp("save");
    let file = File::create(&path).unwrap();
    rig.pass(&save(named(&listener)).encode(11), &file);
    let (id, at) = rig.asked();
    assert_ne!(at.port, named(&listener).port);
    assert_ne!(at.token, 7);
    let bytes: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    let mut kernel = connect(at);
    kernel.write_all(&bytes).unwrap();
    kernel.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(kernel.read(&mut [0]).unwrap(), 0, "the relay took it all");
    rig.reply(id, &done(bytes.len() as u64));
    assert_eq!(rig.answer(), done(bytes.len() as u64));
    assert!(std::fs::read(&path).unwrap() == bytes, "the file differs");
    assert!(listener.accept().is_err(), "nobody connected to the client");
    rig.ends();
    let _ = std::fs::remove_file(path);
}

/// The kernel's record of a save of cell 4 to `at`.
fn recorded(at: &rhizo_control::Host, seq: u64) -> rhizo_control::audit::Record {
    let [a, b, c, d] = at.ip;
    rhizo_control::audit::Record {
        seq,
        ns: 1,
        kind: rhizo_control::audit::Kind::Saved,
        cell: 4,
        domain: 3,
        count: 1,
        dropped: 0,
        detail: format!(
            "save of cell 4, 5 bytes, crc 00000000, to {a}.{b}.{c}.{d}:{}, scoped to cell 3",
            at.port
        )
        .into_bytes(),
    }
}

/// A save reaches its client only once its record is in the log: refused
/// while the log takes none (its disk full), whatever older records it has
/// of the same cell and port, and nothing is read from the kernel before;
/// the same save goes through once an append works again.
#[test]
fn a_save_waits_for_its_record_in_the_log() {
    let dir = temp("log");
    let _ = std::fs::remove_dir_all(&dir);
    let mut log = crate::audit::Log::open(&dir, 1).unwrap();
    let mut rig = logged(Some(&dir));
    // A log that takes no line: its next head cannot be written.
    let full = dir.join("head.new");
    let mut save_once = |log: &mut crate::audit::Log, seq: u64| {
        let (mut from, into) = std::io::pipe().unwrap();
        rig.pass(&save(nowhere()).encode(1), &into);
        drop(into);
        let (id, at) = rig.asked();
        let _ = log.append(&recorded(&at, seq));
        let mut kernel = connect(at);
        kernel.write_all(b"bytes").unwrap();
        kernel.shutdown(std::net::Shutdown::Write).unwrap();
        // Until the relay closes: an end, or a reset if it left bytes.
        let whole = kernel.read(&mut [0]).is_ok();
        rig.reply(id, &done(5));
        let answer = rig.answer();
        rig.ends();
        let mut got = Vec::new();
        from.read_to_end(&mut got).unwrap();
        (whole, answer, got)
    };
    // One recorded, so the log holds records of saves.
    let (_, answer, got) = save_once(&mut log, 1);
    assert_eq!((answer, got), (done(5), b"bytes".to_vec()));
    std::fs::create_dir(&full).unwrap();
    let (whole, answer, got) = save_once(&mut log, 2);
    assert!(!whole, "the relay read the kernel's bytes");
    assert_eq!(failed(&answer), "the audit log did not take the record");
    assert_eq!(got, b"", "the client got bytes");
    std::fs::remove_dir(&full).unwrap();
    let (_, answer, got) = save_once(&mut log, 2);
    assert_eq!((answer, got), (done(5), b"bytes".to_vec()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Only what the log takes after the save was asked for counts: a listener
/// may get the port another one had.
#[test]
fn an_older_record_of_the_same_port_does_not_count() {
    let dir = temp("older");
    let _ = std::fs::remove_dir_all(&dir);
    let mut log = crate::audit::Log::open(&dir, 1).unwrap();
    let at = named(&std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    log.append(&recorded(&at, 1)).unwrap();
    assert!(!transfer::Record::new(&dir, 3, 4, &at).written(), "older");
    let record = transfer::Record::new(&dir, 3, 4, &at);
    log.append(&recorded(&at, 2)).unwrap();
    assert!(record.written());
    // Of another cell of the scope, or another scope's.
    for (root, cell) in [(3, 5), (2, 4)] {
        let record = transfer::Record::new(&dir, root, cell, &at);
        log.append(&recorded(&at, 3)).unwrap();
        assert!(!record.written());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scope says to the kernel whether its clients may save.
#[test]
fn a_scope_holds_its_clients_to_the_save_right() {
    for save in [false, true] {
        let mut rig = with(Scope { save, ..scope() });
        rig.client.write_all(&Request::List.encode(1)).unwrap();
        let on = Request::decode(&read_frame(&mut rig.server));
        assert!(matches!(on, Ok(Request::Scoped { save: s, .. }) if s == save));
    }
}

/// A scope does not start on a kernel of a protocol before the save right:
/// it could not refuse a save.
#[test]
fn a_scope_needs_a_kernel_that_refuses_saves() {
    let dir = Dir(temp("old-kernel"));
    std::fs::create_dir_all(&dir.0).unwrap();
    let info = format!(
        "pid={}\nvmm_pid=1\nvmm=qemu-microvm\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n\
         protocol=13\n",
        std::process::id()
    );
    crate::state::Info::decode(&info)
        .unwrap()
        .write(&dir)
        .unwrap();
    let socket = dir.0.join("scope.sock");
    for save in [false, true] {
        let why = serve(&dir, 3, save, &socket).unwrap_err();
        assert!(why.contains("speaks control protocol 13"), "{why}");
        assert!(!socket.exists());
    }
    let _ = std::fs::remove_dir_all(&dir.0);
}

/// A load takes its announced bytes from the descriptor, whether a file
/// or a pipe, and no byte past them.
#[test]
fn a_load_comes_from_the_descriptor() {
    let mut rig = rig();
    let (from, mut into) = std::io::pipe().unwrap();
    rig.pass(&load(5).encode(1), &from);
    into.write_all(b"cells and more").unwrap();
    let (id, at) = rig.asked();
    let mut kernel = connect(at);
    let mut got = Vec::new();
    kernel.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"cells");
    rig.reply(id, &done(5));
    assert_eq!(rig.answer(), done(5));
    rig.ends();
}

/// Without a descriptor nothing is asked of the kernel.
#[test]
fn a_transfer_without_a_descriptor_is_refused() {
    let mut rig = rig();
    rig.client.write_all(&save(nowhere()).encode(1)).unwrap();
    assert!(failed(&rig.answer()).contains("SCM_RIGHTS"));
    rig.client.write_all(&Request::List.encode(2)).unwrap();
    assert_eq!(read_frame(&mut rig.server).id, 2, "the list came first");
}

/// A pipe that never gives a byte holds nothing once the client left, and
/// neither does a transfer whose client left, or that the kernel closed or
/// refused, once it was asked.
#[test]
fn a_silent_pipe_holds_no_transfer() {
    let (from, _into) = std::io::pipe().unwrap();
    let left = rig();
    left.pass(&load(5).encode(1), &from);
    left.client.shutdown(std::net::Shutdown::Both).unwrap();
    left.ends();

    let asked = || {
        let mut rig = rig();
        let (from, mut into) = std::io::pipe().unwrap();
        rig.pass(&load(5).encode(1), &from);
        into.write_all(b"cells").unwrap();
        let (id, at) = rig.asked();
        (rig, id, at)
    };
    let (left, _, at) = asked();
    let _kernel = connect(at);
    left.client.shutdown(std::net::Shutdown::Both).unwrap();
    left.ends();

    let no = refusal(Error::NoMemory, "no room");
    let (mut closed, id, at) = asked();
    drop(connect(at));
    closed.reply(id, &no);
    assert_eq!(closed.answer(), no);
    closed.ends();

    let (mut refused, id, _) = asked();
    refused.reply(id, &no);
    assert_eq!(refused.answer(), no);
    refused.ends();
}

/// The kernel is asked for a load once the relay has its bytes: a pipe that
/// gives them slowly keeps no other request waiting, and then the kernel
/// gets all without a pause.
#[test]
fn a_slow_descriptor_holds_no_kernel_in_a_load() {
    let mut rig = rig();
    let (from, mut into) = std::io::pipe().unwrap();
    rig.pass(&load(1 << 20).encode(1), &from);
    into.write_all(&[7; 1000]).unwrap();
    rig.client.write_all(&Request::List.encode(2)).unwrap();
    assert_eq!(read_frame(&mut rig.server).id, 2, "the load is not asked");
    into.write_all(&vec![7; (1 << 20) - 1000]).unwrap();
    let (id, at) = rig.asked();
    let mut got = Vec::new();
    connect(at).read_to_end(&mut got).unwrap();
    assert!(got == [7; 1 << 20], "{} bytes", got.len());
    rig.reply(id, &done(1));
    assert_eq!(rig.answer(), done(1));
    rig.ends();
}

/// The relay takes a save whole though its client reads nothing, so the
/// kernel is done with it. The client's reply comes after the last byte.
#[test]
fn a_slow_descriptor_holds_no_kernel_in_a_save() {
    let mut rig = rig();
    let (mut from, into) = std::io::pipe().unwrap();
    rig.pass(&save(nowhere()).encode(1), &into);
    drop(into);
    let (id, at) = rig.asked();
    let mut kernel = connect(at);
    let bytes: Vec<u8> = (0..4 << 20u32).map(|i| (i % 251) as u8).collect();
    kernel.set_write_timeout(Some(SOON)).unwrap();
    kernel.write_all(&bytes).expect("the relay reads on");
    kernel.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(kernel.read(&mut [0]).unwrap(), 0, "the relay took it all");
    rig.reply(id, &done(4 << 20));
    // Its next requests are answered, and only the save's reply waits.
    rig.client.write_all(&Request::List.encode(2)).unwrap();
    assert_eq!(read_frame(&mut rig.server).id, 2);
    rig.reply(2, &done(0));
    assert_eq!(read_frame(&mut rig.client).id, 2);
    let mut got = Vec::new();
    from.read_to_end(&mut got).unwrap();
    assert!(got == bytes, "{} bytes", got.len());
    assert_eq!(rig.answer(), done(4 << 20));
    rig.ends();
}

/// A save the kernel gives up gives its client nothing.
#[test]
fn a_failed_save_gives_no_bytes() {
    let mut rig = rig();
    let (mut from, into) = std::io::pipe().unwrap();
    rig.pass(&save(nowhere()).encode(1), &into);
    drop(into);
    let (id, at) = rig.asked();
    let mut kernel = connect(at);
    kernel.write_all(b"half").unwrap();
    drop(kernel);
    rig.reply(id, &refusal(Error::Failed, "the network"));
    assert_eq!(failed(&rig.answer()), "the network");
    let mut got = Vec::new();
    from.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"");
    rig.ends();
}

/// No transfer is larger than the VM's memory: a load that announces more
/// is refused before a byte of it is read, and a save that brings more ends.
#[test]
fn a_transfer_larger_than_the_vm_is_refused() {
    let mut rig = rig();
    let (mut from, mut into) = std::io::pipe().unwrap();
    into.write_all(b"kept").unwrap();
    rig.pass(&load((4 << 20) + 1).encode(1), &from);
    assert!(failed(&rig.answer()).contains("the VM has 4194304"));
    from.read_exact(&mut [0; 4]).expect("nothing was read");
    rig.pass(&save(nowhere()).encode(2), &into);
    drop(into);
    let (id, at) = rig.asked();
    let mut kernel = connect(at);
    let _ = kernel.write_all(&vec![0; (4 << 20) + 1]);
    assert!(!matches!(kernel.read(&mut [0]), Ok(1..)), "it is closed");
    rig.reply(id, &refusal(Error::Failed, "the network"));
    assert!(failed(&rig.answer()).contains("larger than the VM's memory"));
    assert_eq!(from.read(&mut [0]).unwrap(), 0, "the client got bytes");
    rig.ends();
}

/// Transfers leave room for the audit log beside their files: one that
/// finds too little is refused before a byte, and one that comes to it ends
/// there.
#[test]
fn transfers_leave_room_for_the_audit_log() {
    let mut full = with(Scope {
        free: |_| Ok(transfer::MARGIN),
        ..scope()
    });
    let (mut from, mut into) = std::io::pipe().unwrap();
    into.write_all(b"kept").unwrap();
    full.pass(&load(4).encode(1), &from);
    let why = failed(&full.answer());
    assert!(why.contains("256 MiB would be left free"), "{why}");
    from.read_exact(&mut [0; 4]).expect("nothing was read");
    full.pass(&save(nowhere()).encode(2), &into);
    let why = failed(&full.answer());
    assert!(why.contains("no room on the host"), "{why}");

    // Room for 2 MiB, which its own file uses.
    let mut fills = with(Scope {
        free: |own| Ok(transfer::MARGIN + (2 << 20) - own.metadata()?.len()),
        ..scope()
    });
    fills.pass(&load(3 << 20).encode(1), &from);
    drop(from);
    let sent = into.write_all(&vec![0; 3 << 20]);
    assert!(sent.is_err(), "the relay took it all");
    let why = failed(&fills.answer());
    assert!(why.contains("256 MiB would be left free"), "{why}");
    fills.ends();

    let here = std::fs::File::open(std::env::temp_dir()).unwrap();
    assert!(transfer::free(&here).unwrap() > 0);
}

/// A host's disk that takes no more fails the transfer that needed it, and
/// no other. In a process of its own, whose files are 1 MiB at most.
#[test]
fn a_full_disk_fails_its_transfer_only() {
    if !alone("a_full_disk_fails_its_transfer_only") {
        return;
    }
    let most = libc::rlimit {
        rlim_cur: 1 << 20,
        rlim_max: 1 << 20,
    };
    // SAFETY: the limit is a valid one, read by the call only, and an
    // ignored signal runs no code.
    unsafe {
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &most), 0);
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
    }
    let mut rig = rig();
    let (from, mut into) = std::io::pipe().unwrap();
    rig.pass(&load(2 << 20).encode(1), &from);
    drop(from);
    let _ = into.write_all(&vec![0; 2 << 20]);
    let why = failed(&rig.answer());
    assert!(why.contains("no room on the host"), "{why}");
    let (mut from, into) = std::io::pipe().unwrap();
    rig.pass(&save(nowhere()).encode(2), &into);
    drop(into);
    let (id, at) = rig.asked();
    let mut kernel = connect(at);
    let _ = kernel.write_all(&vec![0; 2 << 20]);
    assert!(!matches!(kernel.read(&mut [0]), Ok(1..)), "it is closed");
    rig.reply(id, &refusal(Error::Failed, "the network"));
    let why = failed(&rig.answer());
    assert!(why.contains("no room on the host"), "{why}");
    assert_eq!(from.read(&mut [0]).unwrap(), 0, "the client got bytes");
    let (from, mut into) = std::io::pipe().unwrap();
    into.write_all(b"cells").unwrap();
    rig.pass(&load(5).encode(3), &from);
    assert_eq!(rig.asked().0, 3);
}

/// A pipe nobody reads holds no transfer once the kernel gave up on it, or
/// once its client left, the kernel being done.
#[test]
fn a_full_pipe_holds_no_transfer() {
    // More than the pipe holds.
    let bytes = [0; 1 << 20];
    let (_from, into) = std::io::pipe().unwrap();
    let mut gave_up = rig();
    gave_up.pass(&save(nowhere()).encode(1), &into);
    let (id, at) = gave_up.asked();
    connect(at).write_all(&bytes).unwrap();
    gave_up.reply(id, &refusal(Error::Failed, "the transfer stalled"));
    assert_eq!(failed(&gave_up.answer()), "the transfer stalled");
    gave_up.ends();

    let mut left = rig();
    left.pass(&save(nowhere()).encode(1), &into);
    let (id, at) = left.asked();
    let mut kernel = connect(at);
    kernel.write_all(&bytes).unwrap();
    kernel.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(kernel.read(&mut [0]).unwrap(), 0, "the relay took it all");
    left.reply(id, &done(1 << 20));
    left.client.shutdown(std::net::Shutdown::Both).unwrap();
    left.ends();
}

/// A load whose descriptor ends early says so, and asks the kernel nothing.
#[test]
fn a_descriptor_that_ends_early_is_an_error_of_its_own() {
    let mut rig = rig();
    let (from, mut into) = std::io::pipe().unwrap();
    rig.pass(&load(1 << 20).encode(1), &from);
    into.write_all(&[1; 1000]).unwrap();
    drop(into);
    assert_eq!(
        failed(&rig.answer()),
        "the descriptor ended after 1000 of 1048576 bytes"
    );
    rig.client.write_all(&Request::List.encode(2)).unwrap();
    assert_eq!(read_frame(&mut rig.server).id, 2, "the load was asked");
    rig.ends();
}

/// A descriptor gives the relay no right its client did not have, and one
/// that is no file or pipe is refused.
#[test]
fn a_descriptor_of_the_wrong_kind_is_refused() {
    let mut rig = rig();
    let (from, into) = std::io::pipe().unwrap();
    rig.pass(&save(nowhere()).encode(1), &from);
    assert!(failed(&rig.answer()).contains("cannot be written"));
    rig.pass(&load(1).encode(2), &into);
    assert!(failed(&rig.answer()).contains("cannot be read"));
    let (socket, _other) = UnixStream::pair().unwrap();
    rig.pass(&load(1).encode(3), &socket);
    assert!(failed(&rig.answer()).contains("no file or pipe"));
    rig.ends();
}

/// The bound holds over all the clients of a scope, and ends with the
/// transfers.
#[test]
fn a_fifth_transfer_at_once_is_refused() {
    let mut first = rig();
    let mut second = beside(&first.slots);
    let (from, mut into) = std::io::pipe().unwrap();
    for id in 0..transfer::MOST as u32 {
        first.pass(&load(5).encode(id), &from);
    }
    // Answered once the four before it were taken.
    first.pass(&load(5).encode(8), &from);
    assert!(failed(&first.answer()).contains("too many"));
    second.pass(&load(5).encode(9), &from);
    assert!(failed(&second.answer()).contains("too many"));
    first.client.shutdown(std::net::Shutdown::Both).unwrap();
    first.ends();
    into.write_all(b"cells").unwrap();
    second.pass(&load(5).encode(10), &from);
    assert_eq!(second.asked().0, 10);
}

/// Whatever ended a transfer, the process then has the threads and the
/// descriptors it had before: counted in a process of its own, where no
/// other test runs.
#[test]
fn a_transfer_leaves_no_thread_or_descriptor() {
    if !alone("a_transfer_leaves_no_thread_or_descriptor") {
        return;
    }
    let held =
        || ["/proc/self/task", "/proc/self/fd"].map(|d| std::fs::read_dir(d).unwrap().count());
    let before = held();
    for (name, case) in [
        (
            "save",
            a_save_goes_to_the_descriptor_not_to_the_address as fn(),
        ),
        ("load", a_load_comes_from_the_descriptor),
        ("silent pipe", a_silent_pipe_holds_no_transfer),
        ("full pipe", a_full_pipe_holds_no_transfer),
        ("slow save", a_slow_descriptor_holds_no_kernel_in_a_save),
        ("too large", a_transfer_larger_than_the_vm_is_refused),
        ("no room", transfers_leave_room_for_the_audit_log),
        ("short", a_descriptor_that_ends_early_is_an_error_of_its_own),
        ("wrong kind", a_descriptor_of_the_wrong_kind_is_refused),
        ("too many", a_fifth_transfer_at_once_is_refused),
    ] {
        case();
        let end = Instant::now() + SOON;
        while held() != before {
            let now = held();
            assert!(Instant::now() < end, "{name}: {before:?} became {now:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Listening replaces a socket nobody listens on, for its user alone, and
/// nothing else: what `--socket` names by mistake stays, and so does the
/// socket of a server that runs.
#[test]
fn listening_deletes_nothing_but_a_socket() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("rhizo-listen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (notes, socket, link) = (dir.join("notes"), dir.join("socket"), dir.join("link"));
    std::fs::write(&notes, "mine").unwrap();
    let refused = |at: &Path| listen(at).unwrap_err();
    assert!(refused(&notes).contains("no socket of yours"));
    assert_eq!(std::fs::read(&notes).unwrap(), b"mine");
    std::os::unix::fs::symlink(&notes, &link).unwrap();
    assert!(refused(&link).contains("no socket of yours"));
    assert_eq!(std::fs::read(&link).unwrap(), b"mine");
    drop(listen(&socket).unwrap());
    let _runs = listen(&socket).unwrap();
    assert!(refused(&socket).contains("another server"));
    assert!(UnixStream::connect(&socket).is_ok());
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Requirement "The host alone opens connections" of `published-ports`: a
/// scoped client opens no port of the host. The two requests that do are
/// refused here, and the VM's server, which would take them, sees neither.
#[test]
fn a_scoped_client_publishes_no_port() {
    use crate::publish::{Port, listen_request, name_request};
    let mut rig = rig();
    let port = Port {
        host: "127.0.0.2:8080".parse().unwrap(),
        cell: 80,
    };
    for bytes in [listen_request(1, &[port], true), name_request(2, 3)] {
        rig.client.write_all(&bytes).unwrap();
        let refused = Message::Failed {
            ns: 0,
            error: Error::UnknownKind,
            message: Vec::new(),
        };
        assert_eq!(rig.answer(), refused);
    }
    rig.client.write_all(&Request::List.encode(9)).unwrap();
    let first = read_frame(&mut rig.server);
    assert_eq!(first.id, 9, "something went on before it");
    let scoped = Request::decode(&first);
    assert!(matches!(scoped, Ok(Request::Scoped { root: 3, .. })));
}

/// A scope serves 64 clients at once, tells one more so, and serves new
/// ones once another left (spec `control-plane`, "Connections of a scope
/// are bounded").
#[test]
fn a_scope_bounds_its_clients() {
    let dir = temp("clients");
    std::fs::create_dir_all(&dir).unwrap();
    let (vm, socket) = (dir.join("vm"), dir.join("scope"));
    let server = UnixListener::bind(&vm).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    thread::spawn(move || clients(&listener, &vm, &Arc::new(scope())));
    let connect = || {
        let client = UnixStream::connect(&socket).unwrap();
        client.set_read_timeout(Some(SOON)).unwrap();
        client
    };
    // One that is served gets a connection to the server, over which its
    // requests go.
    let goes_on = |client: &mut UnixStream, vm: &mut UnixStream| {
        client.write_all(&Request::List.encode(9)).unwrap();
        assert_eq!(read_frame(vm).id, 9);
    };
    let mut served: Vec<_> = (0..CLIENTS)
        .map(|_| (connect(), server.accept().unwrap().0))
        .collect();
    let mut refused = connect();
    // What it asked meanwhile, unread, does not take the reply from it.
    let _ = refused.write_all(&Request::List.encode(9));
    let reply = Message::decode(&read_frame(&mut refused)).unwrap();
    assert!(failed(&reply).contains("64 clients"), "{reply:?}");
    let end = refused.read(&mut [0]);
    let reset = |e: &std::io::Error| e.kind() == std::io::ErrorKind::ConnectionReset;
    assert!(
        end.as_ref().is_ok_and(|&n| n == 0) || end.as_ref().is_err_and(reset),
        "it was not closed: {end:?}"
    );
    for (client, vm) in &mut served {
        goes_on(client, vm);
    }
    drop(served.pop());
    // Its place may come back a moment later: until then it is refused.
    let deadline = Instant::now() + SOON;
    server.set_nonblocking(true).unwrap();
    let mut client = connect();
    let mut vm = loop {
        assert!(Instant::now() < deadline, "no new client is served");
        if let Ok((vm, _)) = server.accept() {
            vm.set_nonblocking(false).unwrap();
            break vm;
        }
        client.set_nonblocking(true).unwrap();
        if client.read(&mut [0]).is_ok() {
            client = connect();
        }
        thread::sleep(Duration::from_millis(1));
    };
    client.set_nonblocking(false).unwrap();
    goes_on(&mut client, &mut vm);
    let _ = std::fs::remove_dir_all(&dir);
}
