//! Host tests of the control step.

use super::*;

const AS_PARENT: &str = "RHIZO_TEST_THREADS_COME_AND_GO";

/// One child of a process whose threads come and go, the one that
/// started it among them, is one child at every look; a process that is
/// gone is an error.
#[test]
fn children_are_counted_while_threads_come_and_go() {
    if std::env::var_os(AS_PARENT).is_some() {
        // Until the test, or its end, closes the standard input.
        let sleep = || Command::new("sleep").arg("60").spawn().unwrap();
        let mut child = thread::spawn(sleep).join().unwrap();
        for _ in 0..4 {
            thread::spawn(|| {
                loop {
                    thread::spawn(|| ()).join().unwrap();
                }
            });
        }
        println!("ready");
        let _ = std::io::stdin().read(&mut [0]);
        child.kill().unwrap();
        child.wait().unwrap();
        std::process::exit(0);
    }
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg("control::tests::children_are_counted_while_threads_come_and_go")
        .env(AS_PARENT, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = stdio::BufReader::new(parent.stdout.take().unwrap());
    assert!(stdio::BufRead::lines(out).any(|l| l.unwrap().contains("ready")));
    let proc = Path::new("/proc").join(parent.id().to_string());
    for look in 0..3000 {
        assert_eq!(children(&proc), Ok(1), "look {look}");
    }
    drop(parent.stdin.take());
    parent.wait().unwrap();
    assert!(children(&proc).is_err(), "gone");
}

/// A fake VMM's vsock socket that answers `CONNECT 1024` with `answer`,
/// then sends `hello` and returns the `back` bytes it reads back.
fn fake_vmm(path: &Path, answer: &'static [u8], back: usize) -> thread::JoinHandle<Vec<u8>> {
    let _ = std::fs::remove_file(path);
    let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
    thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut line = [0u8; 13];
        s.read_exact(&mut line).unwrap();
        assert_eq!(&line, b"CONNECT 1024\n");
        s.write_all(answer).unwrap();
        s.write_all(b"hello").unwrap();
        let mut back = vec![0u8; back];
        let _ = s.read_exact(&mut back);
        back
    })
}

/// Firecracker's and Cloud Hypervisor's handshake (design D4 of
/// `control-over-vsock`): the guest's bytes follow the `OK` line, and
/// another answer is a refusal.
#[test]
fn the_vmm_s_socket_connects_to_the_guest_s_port() {
    let path = std::env::temp_dir().join(format!("rhizo-test-{}.sock", std::process::id()));
    let vmm = fake_vmm(&path, b"OK 1073741824\n", 4);
    let (mut from, mut to) = connect_unix(&path).unwrap();
    let mut got = [0u8; 5];
    from.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"hello", "nothing of the guest's bytes is lost");
    to.write_all(b"ping").unwrap();
    assert_eq!(vmm.join().unwrap(), b"ping");
    let vmm = fake_vmm(&path, b"no such port\n", 4);
    let refused = connect_unix(&path).err().map(|e| e.to_string());
    assert_eq!(
        refused.as_deref(),
        Some("the VMM answered \"no such port\"")
    );
    drop(vmm);
    let _ = std::fs::remove_file(&path);
}

/// The secret goes first on the vsock connection, before any frame
/// (change `authenticate-control-channel`).
#[test]
fn a_vsock_connection_presents_the_secret_first() {
    let v = vmm::Vsock::Unix {
        cid: 0x4000_0000 | std::process::id(),
    };
    let vmm = fake_vmm(&v.socket(), b"OK 7\n", SECRET_LEN + 4);
    let secret: Secret = core::array::from_fn(|i| i as u8 ^ 0xa5);
    let (mut from, mut to) = connect(v, &secret).unwrap();
    let mut got = [0u8; 5];
    from.read_exact(&mut got).unwrap();
    to.write_all(b"ping").unwrap();
    assert_eq!(vmm.join().unwrap(), [&secret[..], b"ping"].concat());
    let _ = std::fs::remove_file(v.socket());
}

/// A server that takes no more requests does not hold up a check for ever.
#[test]
fn a_client_does_not_wait_for_ever_to_write() {
    let path = std::env::temp_dir().join(format!("rhizo-client-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _reads_nothing = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let mut to = client(&path, Duration::from_millis(50)).unwrap();
    let (tx, wrote) = mpsc::channel();
    thread::spawn(move || tx.send(to.write_all(&vec![0; 64 << 20]).map_err(|e| e.kind())));
    let wrote = wrote.recv_timeout(Duration::from_secs(20));
    assert_eq!(wrote, Ok(Err(stdio::ErrorKind::WouldBlock)));
    let _ = std::fs::remove_file(&path);
}

/// Connected again means that the kernel said hello (spec
/// `control-plane`, "The server connects again"): connections it ends
/// before that are not told of, and what it sent before its hello comes
/// after.
#[test]
fn a_connection_counts_once_the_kernel_said_hello() {
    let v = vmm::Vsock::Unix {
        cid: 0x2000_0000 | std::process::id(),
    };
    let _ = std::fs::remove_file(v.socket());
    let listener = std::os::unix::net::UnixListener::bind(v.socket()).unwrap();
    let hello = Message::Hello {
        version: rhizo_control::VERSION,
    }
    .encode(0);
    let done = |id| {
        let (ns, body) = (0, rhizo_control::Body::None);
        Message::Done { ns, body }.encode(id)
    };
    let kernel = thread::spawn(move || {
        for sent in [vec![], done(1), [done(2), hello, done(3)].concat()] {
            let (mut s, _) = listener.accept().unwrap();
            let mut asked = vec![0; format!("CONNECT {VSOCK_PORT}\n").len()];
            s.read_exact(&mut asked).unwrap();
            s.write_all(b"OK 7\n").unwrap();
            s.read_exact(&mut [0; SECRET_LEN]).unwrap();
            s.write_all(&sent).unwrap();
        }
    });
    let (tx, events) = mpsc::sync_channel(EVENTS);
    connect_again(v, &[7; SECRET_LEN], &tx);
    kernel.join().unwrap();
    drop(tx);
    let got: Vec<String> = events
        .iter()
        .map(|e| match e {
            Event::Connected(_) => String::from("connected"),
            Event::Frame(f) => format!("frame {}", f.id),
            Event::Disconnected(_) => String::from("ended"),
            other => format!("{other:?}"),
        })
        .take(4)
        .collect();
    assert_eq!(got, ["connected", "frame 2", "frame 3", "ended"]);
    let _ = std::fs::remove_file(v.socket());
}

const HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

/// The kernel's secret line is taken out of its console text, whatever
/// the reads cut it into, and the secret is kept; lines that only look
/// like it, and every other line, stay as they are.
#[test]
fn the_secret_line_never_reaches_the_console_text() {
    let lookalikes = format!(
        "vsock: secretly\r\nvsock: secret {}\r\nvsock: secret zz\r\n  vsock: secret {HEX}\n",
        &HEX[..62]
    );
    let console = format!(
        "rhizo: boot\r\nvsock: cid 3 port 1024\r\n{SECRET_LINE}{HEX}\r\n{lookalikes}\
         {SECRET_LINE}{}\r\nlast",
        HEX.replace('0', "f")
    );
    let hello = Message::Hello {
        version: rhizo_control::VERSION,
    }
    .encode(0);
    let bytes = [console.as_bytes(), &hello].concat();
    for cut in [1, 7, 4096] {
        let (tx, rx) = mpsc::sync_channel(1 << 10);
        let slot = Mutex::new(None);
        read_frames(Chunks(&bytes, cut), &tx, Some(&slot));
        drop(tx);
        let mut text = Vec::new();
        let mut frames = 0;
        for event in rx {
            match event {
                Event::Text(t) => text.extend(t),
                Event::Frame(_) => frames += 1,
                _ => {}
            }
        }
        let text = String::from_utf8(text).unwrap();
        assert_eq!(
            text,
            format!("rhizo: boot\r\nvsock: cid 3 port 1024\r\n{lookalikes}last"),
            "reads of {cut} bytes"
        );
        assert_eq!(frames, 1, "the hello still comes");
        let expected: Secret = core::array::from_fn(|i| i as u8);
        assert_eq!(*slot.lock().unwrap(), Some(expected), "the first secret");
    }
}

/// A reader that gives at most `.1` bytes at a time.
struct Chunks<'a>(&'a [u8], usize);

impl Read for Chunks<'_> {
    fn read(&mut self, buf: &mut [u8]) -> stdio::Result<usize> {
        let n = self.0.len().min(self.1).min(buf.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

/// The host's end of a transfer takes only the connection that sends
/// the request's token first (design D2 of `snapshots-on-disk`): an
/// impostor that connects first gets nothing of a file being loaded,
/// and its bytes are not taken for a saved cell.
#[test]
fn transfers_take_only_the_token_s_connection() {
    use std::net::TcpStream;
    let connect = |t: &rhizo_control::Host, token: u64, data: &[u8]| {
        let mut s = TcpStream::connect(("127.0.0.1", t.port)).unwrap();
        s.write_all(&token.to_le_bytes()).unwrap();
        s.write_all(data).unwrap();
        s
    };
    // Save: the impostor's bytes are dropped, the guest's kept.
    let t = Transfer::new(Vmm::QemuMicrovm).unwrap();
    let host = t.host;
    let received = t.receive(1 << 20);
    let mut impostor = connect(&host, host.token ^ 1, b"not the cell");
    let mut rest = Vec::new();
    let _ = impostor.read_to_end(&mut rest); // closed, or reset
    assert!(rest.is_empty(), "closed unanswered");
    drop(connect(&host, host.token, b"the cell"));
    assert_eq!(received.join().unwrap().unwrap(), b"the cell");
    // Load: the impostor reads nothing, the guest the whole file.
    let t = Transfer::new(Vmm::QemuMicrovm).unwrap();
    let host = t.host;
    let sent = t.send(b"the file".to_vec());
    let mut impostor = connect(&host, host.token.wrapping_add(1), b"");
    let mut leaked = Vec::new();
    let _ = impostor.read_to_end(&mut leaked);
    assert!(leaked.is_empty(), "nothing for the impostor");
    let mut guest = connect(&host, host.token, b"");
    let mut file = Vec::new();
    guest.read_to_end(&mut file).unwrap();
    assert_eq!(file, b"the file");
    sent.join().unwrap().unwrap();
    // Tokens differ from one transfer to the next.
    assert_ne!(
        host.token,
        Transfer::new(Vmm::QemuMicrovm).unwrap().host.token
    );
}

/// A guest that sends without end, or stops without closing, does not
/// hold the host's memory or its thread.
#[test]
fn a_received_transfer_is_bounded() {
    use std::net::{TcpListener, TcpStream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let pair = || {
        let guest = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (guest, listener.accept().unwrap().0)
    };
    let long = Duration::from_secs(20);
    let (mut guest, host) = pair();
    guest.write_all(b"12345").unwrap();
    assert!(receive(&host, 4, long).is_err());
    let (mut guest, host) = pair();
    guest.write_all(b"1234").unwrap();
    drop(guest);
    assert_eq!(receive(&host, 4, long).unwrap(), b"1234");
    let (_guest, host) = pair();
    let t0 = Instant::now();
    assert!(receive(&host, 4, Duration::from_millis(100)).is_err());
    assert!(t0.elapsed() < long);
    // A byte now and then does not keep it going.
    let (mut guest, host) = pair();
    thread::spawn(move || {
        while guest.write_all(b"1").is_ok() {
            thread::sleep(Duration::from_millis(10));
        }
    });
    let t0 = Instant::now();
    assert!(receive(&host, 1 << 20, Duration::from_millis(300)).is_err());
    assert!(t0.elapsed() < long);
}

#[test]
fn the_kernel_stack_line_is_read() {
    let console = "boot\nkernel stack: 41000 of 65536 bytes used\n";
    assert_eq!(stack_used(console), Some((41000, 65536)));
    assert_eq!(stack_used("kernel stack: 9 of 8 bytes used"), None);
    assert_eq!(stack_used("no line"), None);
}

#[test]
fn the_prefill_line_is_read() {
    let console = "boot\r\naccel: 0 tokens prefilled again\r\nkernel stack: 9 of 9 bytes used\n";
    assert_eq!(prefilled_again(console), Some(0));
    assert_eq!(
        prefilled_again("accel: 4096 tokens prefilled again"),
        Some(4096)
    );
    assert_eq!(prefilled_again("accel: x tokens prefilled again"), None);
    assert_eq!(prefilled_again("no line"), None);
}

#[test]
fn answers_are_checked() {
    let turn = "  [tool] run_python\n      print(sum(i * i for i in range(641)))\n\
                The snippet printed 87586240.\n";
    assert!(answers_right(turn));
    assert!(!answers_right(&turn.replace("87586240", "87586241")));
    assert!(!answers_right("The snippet printed 5."));
}

#[test]
fn the_chat_agent_s_turn_lines_are_read() {
    assert_eq!(
        ChatTurn::parse("\x1eturn model_ns=12 agent_ns=345"),
        Some(ChatTurn {
            model_ns: 12,
            agent_ns: 345
        })
    );
    for other in [
        "turn model_ns=12 agent_ns=345",
        "\x1eturn model_ns=12",
        "\x1eturn model_ns=x agent_ns=1",
        "\x1eturn agent_ns=1 model_ns=2",
        "\x1eturn model_ns=1 agent_ns=2 more",
        CHAT_READY,
    ] {
        assert_eq!(ChatTurn::parse(other), None, "{other:?}");
    }
}

#[test]
fn a_chat_turn_splits_into_channel_and_agent() {
    let turn = ChatTurn {
        model_ns: 100,
        agent_ns: 400,
    };
    // 1,000 timed by the host: 900 outside the model, of which 600
    // outside the agent and 300 inside it.
    assert_eq!(turn.split(1_000), [900, 600, 300]);
    // A host's time below the agent's (clocks apart) is no time.
    assert_eq!(turn.split(50), [0, 0, 300]);
}
