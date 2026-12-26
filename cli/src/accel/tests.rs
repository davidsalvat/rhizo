use super::llama::Llama;
use super::*;
use rhizo_accel::frame::Params;
use std::net::SocketAddr;

const BIG: Budget = Budget {
    mem: 1 << 30,
    kv_host: 0,
    time: 0,
    sessions: 1,
};

/// The kernel of the tests that call a broker without a connection.
pub(super) const PEER: Peer = Peer {
    connection: 1,
    boot: [1; NONCE_LEN],
};

/// Domain `domain` of that kernel.
pub(super) fn owner(domain: u32) -> Owner {
    Owner {
        boot: PEER.boot,
        domain,
    }
}

fn at(domain: u32) -> Header {
    Header { id: 7, domain }
}

fn open<E: Engine>(broker: &mut Broker<E>, domain: u32, rights: Rights, budget: Budget) -> u32 {
    let model = broker.engines[0].model();
    match broker.handle(
        PEER,
        at(domain),
        Request::Open {
            model,
            rights,
            budget,
        },
    )[..]
    {
        [Reply::Opened { session }] => session,
        ref other => panic!("open: {other:?}"),
    }
}

fn greedy(max: u32) -> Params {
    Params {
        max,
        temperature: 0,
        seed: 1,
    }
}

fn append(session: u32, tokens: &[u32]) -> Request {
    Request::Append {
        session,
        tokens: tokens.to_vec(),
    }
}

fn generate(session: u32, max: u32) -> Request {
    turn(session, &[], max)
}

fn turn(session: u32, tokens: &[u32], max: u32) -> Request {
    Request::Generate {
        session,
        tokens: tokens.to_vec(),
        params: greedy(max),
    }
}

fn failed(session: u32, failure: Failure) -> Vec<Reply> {
    vec![Reply::Failed { session, failure }]
}

pub(super) const KEY: Key = Key([9; 32]);

/// A broker listening on a port of its own.
fn listening() -> (SocketAddr, Arc<Mutex<Broker<Fake>>>) {
    listening_for(GREETING_TIME)
}

/// One whose clients have `time` to prove themselves.
fn listening_for(time: Duration) -> (SocketAddr, Arc<Mutex<Broker<Fake>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let broker = Arc::new(Mutex::new(Broker::new(Fake::new(1 << 20))));
    let served = Arc::clone(&broker);
    std::thread::spawn(move || run_listener(&listener, KEY, time, &served));
    (address, broker)
}

fn send(stream: &mut TcpStream, domain: u32, request: &Request) {
    let mut out = Vec::new();
    request.encode(at(domain), &mut out);
    stream.write_all(&out).unwrap();
}

/// The next reply, `None` once the broker hung up.
fn answer(stream: &mut TcpStream) -> Option<Reply> {
    let mut bytes = vec![0; frame::HEADER_LEN];
    stream.read_exact(&mut bytes).ok()?;
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    bytes.resize(frame::HEADER_LEN + len, 0);
    stream.read_exact(&mut bytes[frame::HEADER_LEN..]).unwrap();
    Some(Reply::decode(&bytes).unwrap().1)
}

fn ask(stream: &mut TcpStream, domain: u32, request: &Request) -> Reply {
    send(stream, domain, request);
    answer(stream).expect("an answer")
}

/// Says hello as a kernel: what both sides said, once the broker proved
/// that it holds the key.
fn hello(stream: &mut TcpStream) -> Greeting {
    let (boot, nonce) = (PEER.boot, [2; NONCE_LEN]);
    let Reply::Challenge {
        nonce: broker,
        proof,
    } = ask(stream, 0, &Request::Hello { boot, nonce })
    else {
        panic!("no challenge");
    };
    let said = Greeting {
        boot,
        kernel: nonce,
        broker,
        port: stream.peer_addr().unwrap().port(),
    };
    assert!(
        said.proves(&KEY, Side::Broker, &proof),
        "the broker's proof"
    );
    said
}

/// A connection of a kernel that holds the key.
pub(super) fn kernel(address: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(address).unwrap();
    let proof = hello(&mut stream).proof(&KEY, Side::Kernel);
    send(&mut stream, 0, &Request::Prove { proof });
    stream
}

fn open_fake() -> Request {
    Request::Open {
        model: fake_model(),
        rights: Rights::INFER,
        budget: BIG,
    }
}

/// Spec `accelerators`, "A client without the key": no request of it is
/// served, sent instead of the proof or right behind a wrong one.
#[test]
fn a_client_without_the_key_gets_nothing() {
    let (address, broker) = listening();
    let nothing = |mut stream: TcpStream, what: &str| {
        assert_eq!(answer(&mut stream), None, "{what}");
        assert!(broker.lock().unwrap().sessions.is_empty(), "{what}");
    };
    let mut plain = TcpStream::connect(address).unwrap();
    send(&mut plain, 1, &open_fake());
    nothing(plain, "no hello");
    for (key, side, what) in [
        (Key([8; 32]), Side::Kernel, "another key"),
        (KEY, Side::Broker, "the broker's own proof"),
    ] {
        let mut stream = TcpStream::connect(address).unwrap();
        let proof = hello(&mut stream).proof(&key, side);
        let mut out = Vec::new();
        Request::Prove { proof }.encode(at(0), &mut out);
        open_fake().encode(at(1), &mut out);
        stream.write_all(&out).unwrap();
        nothing(stream, what);
    }
}

/// Spec `accelerators`, "A replayed proof": all that a kernel sent, sent
/// again.
#[test]
fn a_replayed_proof_fails() {
    let (address, broker) = listening();
    let mut first = TcpStream::connect(address).unwrap();
    let said = hello(&mut first);
    let mut sent = Vec::new();
    Request::Hello {
        boot: said.boot,
        nonce: said.kernel,
    }
    .encode(at(0), &mut sent);
    let proof = said.proof(&KEY, Side::Kernel);
    Request::Prove { proof }.encode(at(0), &mut sent);
    open_fake().encode(at(1), &mut sent);
    first.write_all(&sent[frame::GREETING_LEN..]).unwrap();
    assert_eq!(answer(&mut first), Some(Reply::Opened { session: 1 }));

    let mut second = TcpStream::connect(address).unwrap();
    second.write_all(&sent).unwrap();
    while let Some(reply) = answer(&mut second) {
        assert!(matches!(reply, Reply::Challenge { .. }), "{reply:?}");
    }
    assert_eq!(broker.lock().unwrap().sessions.len(), 1, "the first's");
}

/// One domain asks for more tokens than a reply carries: that turn is
/// refused, and the connection goes on for the others.
#[test]
fn an_answer_no_frame_carries_is_refused() {
    let (address, broker) = listening();
    broker.lock().unwrap().engines[0] = Fake::new(16 << 20);
    let mut stream = kernel(address);
    let [a, b] = [1, 2].map(|domain| match ask(&mut stream, domain, &open_fake()) {
        Reply::Opened { session } => session,
        other => panic!("{other:?}"),
    });
    let past = frame::TOKENS_MAX as u32 + 1;
    send(&mut stream, 1, &generate(a, past));
    let refused = failed(a, Failure::Refused).pop();
    assert_eq!(answer(&mut stream), refused);
    let tokens = |reply: Reply| match reply {
        Reply::Tokens { tokens, .. } => tokens.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!(tokens(ask(&mut stream, 2, &generate(b, 8))), 8);
    assert!(matches!(answer(&mut stream), Some(Reply::Charge { .. })));
    let most = ask(&mut stream, 1, &generate(a, past - 1));
    assert_eq!(tokens(most), frame::TOKENS_MAX);
}

/// Design D1: a client that sends part of a proof only is let go.
#[test]
fn a_client_has_so_long_to_prove_itself() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client.write_all(b"RA").unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    let why = greet(&mut stream, &KEY, Duration::from_millis(50)).unwrap_err();
    assert!(why.contains("in time"), "{why}");
}

/// Spec `accelerators`, "Many clients that prove nothing": over the limit a
/// connection is closed, a kernel that proved itself is served meanwhile,
/// and a new one gets in once the others' time is up.
#[test]
fn clients_that_prove_nothing_are_bounded() {
    let (address, _) = listening_for(Duration::from_secs(3));
    let mut first = kernel(address);
    // It is no longer counted once it was served.
    assert_eq!(
        ask(&mut first, 1, &open_fake()),
        Reply::Opened { session: 1 }
    );
    let silent: Vec<TcpStream> = (0..PROVING_MAX)
        .map(|_| TcpStream::connect(address).unwrap())
        .collect();
    let refused = |address| {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        matches!(stream.read(&mut [0; 1]), Ok(0))
    };
    assert!(refused(address), "one more than the limit");
    let charge = ask(&mut first, 1, &append(1, &[1]));
    assert!(matches!(charge, Reply::Charge { .. }), "{charge:?}");
    // Each silent one is let go when its time is up.
    for mut stream in silent {
        assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
    }
    let end = Instant::now() + Duration::from_secs(10);
    while refused(address) {
        assert!(Instant::now() < end, "still full");
    }
    let mut second = kernel(address);
    assert_eq!(
        ask(&mut second, 1, &open_fake()),
        Reply::Opened { session: 2 }
    );
}

/// Spec `accelerators`, "Another connection's session" and "A connection
/// ends".
#[test]
fn sessions_belong_to_their_connection() {
    let (address, broker) = listening();
    let (mut one, mut two) = (kernel(address), kernel(address));
    let Reply::Opened { session } = ask(&mut one, 1, &open_fake()) else {
        panic!("not opened");
    };
    for request in [
        append(session, &[1]),
        generate(session, 1),
        Request::Fork { session },
        Request::Export { session },
        Request::Close { session },
    ] {
        let failure = Failure::NoSession;
        assert_eq!(
            ask(&mut two, 1, &request),
            Reply::Failed { session, failure },
            "{request:?}"
        );
    }
    let kv = FAKE_KV_BYTES as u64;
    let charge = ask(&mut one, 1, &append(session, &[1, 2]));
    assert!(
        matches!(charge, Reply::Charge { mem, .. } if mem == 2 * kv),
        "its own two tokens only: {charge:?}"
    );
    let Reply::Opened { session: other } = ask(&mut two, 1, &open_fake()) else {
        panic!("not opened");
    };
    drop(one);
    let end = Instant::now() + Duration::from_secs(10);
    while broker.lock().unwrap().sessions.contains_key(&session) {
        assert!(Instant::now() < end, "the session outlives its connection");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut b = broker.lock().unwrap();
    assert!(b.sessions.contains_key(&other), "the other's stays");
    assert_eq!(
        b.engines[0].append(1, &[1]).unwrap_err(),
        Failure::NoSession,
        "closed at the engine too, its memory free"
    );
}

#[test]
fn accel_fake_broker_answers_frames_over_tcp() {
    let (address, _) = listening();
    let mut stream = kernel(address);
    let mut out = Vec::new();
    Request::Open {
        model: fake_model(),
        rights: Rights::INFER,
        budget: BIG,
    }
    .encode(at(3), &mut out);
    append(1, &[5, 6, 7]).encode(Header { id: 8, domain: 3 }, &mut out);
    generate(1, 4).encode(Header { id: 9, domain: 3 }, &mut out);
    // Sent in pieces, as a stream may deliver them.
    for piece in out.chunks(5) {
        stream.write_all(piece).unwrap();
    }

    let mut expected = FakeAccelerator::new(vec![fake_model()], 1 << 20);
    let s = expected.open(fake_model()).unwrap();
    expected.append(s, &[5, 6, 7]).unwrap();
    let tokens = expected.generate(s, 4).unwrap();
    let kv = FAKE_KV_BYTES as u64;
    let want = [
        (7, Reply::Opened { session: s }),
        (
            8,
            Reply::Charge {
                session: s,
                mem: 3 * kv,
                time_us: 3,
            },
        ),
        (
            9,
            Reply::Tokens {
                session: s,
                done: true,
                tokens,
            },
        ),
        (
            9,
            Reply::Charge {
                session: s,
                mem: 7 * kv,
                time_us: 4,
            },
        ),
    ];
    let mut buf = Vec::new();
    for (id, reply) in want {
        let got = loop {
            if let Ok((header, got, used)) = Reply::decode(&buf) {
                buf.drain(..used);
                break (header, got);
            }
            let mut chunk = [0; 512];
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "the broker hung up");
            buf.extend_from_slice(&chunk[..n]);
        };
        assert_eq!(got, (Header { id, domain: 3 }, reply));
    }

    // Garbage ends that connection only.
    stream.write_all(b"GARBAGE-GARBAGE-GARBAGE").unwrap();
    assert_eq!(stream.read(&mut [0; 16]).unwrap(), 0, "closed");
    let mut other = kernel(address);
    assert_eq!(
        ask(&mut other, 3, &open_fake()),
        Reply::Opened { session: s + 1 }
    );
}

#[test]
fn accel_sessions_stay_in_their_domain() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(s, &[1, 2]));
    for request in [
        append(s, &[3]),
        generate(s, 2),
        Request::Close { session: s },
    ] {
        assert_eq!(
            broker.handle(PEER, at(2), request),
            failed(s, Failure::NoSession)
        );
    }
    assert_eq!(
        broker.engines[0].0.prefilled(),
        2,
        "nothing ran for domain 2"
    );
    assert_eq!(
        broker.handle(PEER, at(1), Request::Close { session: s }),
        vec![Reply::Closed { session: s }]
    );
    assert_eq!(
        broker.handle(PEER, at(1), generate(s, 1)),
        failed(s, Failure::NoSession)
    );
}

#[test]
fn accel_generating_needs_infer() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let s = open(&mut broker, 1, Rights::STATS, BIG);
    assert_eq!(
        broker.handle(PEER, at(1), append(s, &[1])),
        failed(s, Failure::Refused)
    );
    assert_eq!(
        broker.handle(PEER, at(1), generate(s, 1)),
        failed(s, Failure::Refused)
    );
    assert_eq!(broker.engines[0].0.prefilled(), 0);
    assert_eq!(
        broker.handle(PEER, at(1), Request::Close { session: s }),
        vec![Reply::Closed { session: s }]
    );
}

#[test]
fn accel_sessions_keep_to_their_memory_budget() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let budget = Budget {
        mem: 4 * FAKE_KV_BYTES as u64,
        ..BIG
    };
    let s = open(&mut broker, 1, Rights::INFER, budget);
    broker.handle(PEER, at(1), append(s, &[1, 2, 3]));
    assert_eq!(
        broker.handle(PEER, at(1), append(s, &[4, 5])),
        failed(s, Failure::OverBudget)
    );
    assert_eq!(
        broker.handle(PEER, at(1), generate(s, 2)),
        failed(s, Failure::OverBudget)
    );
    assert_eq!(
        broker.engines[0].0.prefilled(),
        3,
        "refused work is not done"
    );
    match &broker.handle(PEER, at(1), generate(s, 1))[..] {
        [Reply::Tokens { tokens, .. }, Reply::Charge { mem, .. }] => {
            assert_eq!(tokens.len(), 1);
            assert_eq!(*mem, budget.mem);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn accel_broker_refuses_other_models_and_full_devices() {
    let mut broker = Broker::new(Fake::new(2 * FAKE_KV_BYTES as u64));
    let open_other = Request::Open {
        model: [1; 32],
        rights: Rights::INFER,
        budget: BIG,
    };
    assert_eq!(
        broker.handle(PEER, at(1), open_other),
        failed(0, Failure::NoModel)
    );
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    assert_eq!(
        broker.handle(PEER, at(1), append(s, &[1, 2, 3])),
        failed(s, Failure::OutOfMemory)
    );
    assert_eq!(
        broker
            .handle(PEER, at(1), Request::Close { session: s })
            .len(),
        1
    );
}

#[test]
fn accel_a_lost_device_ends_every_session() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let (a, b) = (
        open(&mut broker, 1, Rights::INFER, BIG),
        open(&mut broker, 2, Rights::INFER, BIG),
    );
    broker.handle(PEER, at(1), append(a, &[1, 2]));
    broker.engines[0].0.lose_device();
    assert_eq!(
        broker.handle(PEER, at(1), generate(a, 1)),
        failed(a, Failure::DeviceLost)
    );
    broker.engines[0].0.restart();
    assert_eq!(
        broker.handle(PEER, at(2), generate(b, 1)),
        failed(b, Failure::NoSession)
    );
    // Reopened and prefilled again from its tokens, it goes on.
    let again = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(again, &[1, 2]));
    assert_eq!(broker.handle(PEER, at(1), generate(again, 1)).len(), 2);
    assert_eq!(broker.engines[0].0.prefilled(), 4);
}

fn tokens(replies: &[Reply]) -> Vec<u32> {
    match replies {
        [
            Reply::Tokens {
                tokens, done: true, ..
            },
            Reply::Charge { .. },
        ] => tokens.clone(),
        other => panic!("{other:?}"),
    }
}

fn fork<E: Engine>(broker: &mut Broker<E>, domain: u32, session: u32) -> (u32, u64) {
    match broker.handle(PEER, at(domain), Request::Fork { session })[..] {
        [Reply::Forked { session, prefilled }] => (session, prefilled),
        ref other => panic!("fork: {other:?}"),
    }
}

/// Spec `accelerators`, "Fork without prefill": a 4,096-token session
/// forked into four copies, through export and import; nothing is
/// prefilled for them, and each copy generates what a fresh session on
/// the same tokens does.
#[test]
fn accel_forked_sessions_continue_without_prefill() {
    let mut broker = Broker::new(Fake::new(1 << 30));
    let context: Vec<u32> = (0..4096).map(|t| t * 7 % 32_000).collect();
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(s, &context));
    let before = broker.engines[0].0.prefilled();
    let copies: Vec<u32> = (0..4)
        .map(|_| {
            let (copy, prefilled) = fork(&mut broker, 1, s);
            assert_eq!(prefilled, 0);
            copy
        })
        .collect();
    assert_eq!(
        broker.engines[0].0.prefilled(),
        before,
        "no prefill for the forks"
    );
    let outputs: Vec<Vec<u32>> = copies
        .iter()
        .map(|&c| tokens(&broker.handle(PEER, at(1), generate(c, 8))))
        .collect();
    assert_eq!(
        broker.engines[0].0.prefilled(),
        before,
        "generation is not prefill"
    );
    let fresh = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(fresh, &context));
    let expected = tokens(&broker.handle(PEER, at(1), generate(fresh, 8)));
    assert!(outputs.iter().all(|o| *o == expected), "{outputs:?}");
    // A copy goes on by itself: its source is unchanged by it.
    assert_eq!(
        tokens(&broker.handle(PEER, at(1), generate(s, 8))),
        expected
    );
}

/// A fork is refused, changing nothing, from another domain, without the
/// infer right, and when the device has no room for the copy.
#[test]
fn accel_forks_keep_to_domains_rights_and_memory() {
    let mut broker = Broker::new(Fake::new(5 * FAKE_KV_BYTES as u64));
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(s, &[1, 2]));
    let refused = |b: &mut Broker<Fake>, domain, f| {
        assert_eq!(
            b.handle(PEER, at(domain), Request::Fork { session: s }),
            failed(s, f)
        );
    };
    refused(&mut broker, 2, Failure::NoSession);
    let (copy, _) = fork(&mut broker, 1, s);
    refused(&mut broker, 1, Failure::OutOfMemory);
    assert_eq!(
        broker
            .handle(PEER, at(1), Request::Close { session: copy })
            .len(),
        1
    );
    let stats = open(&mut broker, 1, Rights::STATS, BIG);
    assert_eq!(
        broker.handle(PEER, at(1), Request::Fork { session: stats }),
        failed(stats, Failure::Refused)
    );
    assert_eq!(broker.engines[0].0.prefilled(), 2);
}

/// A session's KV state, as the `Exported` blocks of one `Export`.
fn export<E: Engine>(broker: &mut Broker<E>, domain: u32, session: u32) -> Vec<Vec<u8>> {
    let replies = broker.handle(PEER, at(domain), Request::Export { session });
    let last = replies.len().saturating_sub(1);
    replies
        .into_iter()
        .enumerate()
        .map(|(i, r)| match r {
            Reply::Exported {
                session: s,
                done,
                block,
            } if s == session && done == (i == last) => block,
            other => panic!("export: {other:?}"),
        })
        .collect()
}

fn import(session: u32, block: &[u8]) -> Request {
    Request::Import {
        session,
        block: block.to_vec(),
    }
}

/// Spec `accelerators`, "Saved and loaded across a restart", the broker's
/// part (task 2.5): a session's KV state exported from one broker and
/// imported into a session of the same model on another, as after `rhizo
/// down` and `rhizo up`, continues with the same tokens and nothing
/// prefilled again; a session longer than one frame holds leaves in
/// several blocks.
#[test]
fn accel_sessions_move_between_brokers_without_prefill() {
    let context: Vec<u32> = (0..60_000).map(|t| t * 7 % 32_000).collect();
    let mut first = Broker::new(Fake::new(1 << 30));
    let s = open(&mut first, 1, Rights::INFER, BIG);
    first.handle(PEER, at(1), append(s, &context));
    let blocks = export(&mut first, 1, s);
    assert_eq!(blocks.len(), 2, "60,000 tokens take two frames");
    for b in &blocks {
        let mut frame = Vec::new();
        Reply::Exported {
            session: s,
            done: false,
            block: b.clone(),
        }
        .encode(at(1), &mut frame);
        assert!(frame.len() <= frame::HEADER_LEN + frame::MAX_PAYLOAD);
    }
    let expected = tokens(&first.handle(PEER, at(1), generate(s, 8)));

    let mut second = Broker::new(Fake::new(1 << 30));
    let back = open(&mut second, 5, Rights::INFER, BIG);
    for (i, b) in blocks.iter().enumerate() {
        let kv = KvBlock::decode(b).unwrap();
        let charged = (u64::from(kv.first) + kv.tokens.len() as u64) * FAKE_KV_BYTES as u64;
        assert_eq!(
            second.handle(PEER, at(5), import(back, b)),
            vec![Reply::Charge {
                session: back,
                mem: charged,
                time_us: 0
            }],
            "block {i}"
        );
    }
    assert_eq!(second.engines[0].0.prefilled(), 0, "nothing prefilled");
    assert_eq!(
        tokens(&second.handle(PEER, at(5), generate(back, 8))),
        expected
    );

    // An empty session leaves as one empty block, which an empty session
    // takes.
    let empty = open(&mut first, 1, Rights::INFER, BIG);
    let blocks = export(&mut first, 1, empty);
    assert_eq!(blocks.len(), 1);
    assert!(KvBlock::decode(&blocks[0]).unwrap().tokens.is_empty());
    let other = open(&mut second, 5, Rights::INFER, BIG);
    assert_eq!(
        second.handle(PEER, at(5), import(other, &blocks[0])).len(),
        1
    );
}

/// An import is refused, changing nothing, for bytes that are no block,
/// a block of another model or that does not follow the session's
/// context, from another domain, without the infer right, past the
/// session's memory budget or the device's memory; an export from
/// another domain or without the right is refused too.
#[test]
fn accel_imports_keep_to_their_session() {
    let mut first = Broker::new(Fake::new(1 << 30));
    let s = open(&mut first, 1, Rights::INFER, BIG);
    first.handle(PEER, at(1), append(s, &[1, 2, 3, 4]));
    let block = KvBlock::decode(&export(&mut first, 1, s)[0]).unwrap();
    let encoded = |b: &KvBlock| {
        let mut out = Vec::new();
        b.encode(&mut out);
        out
    };
    let halves = block.split(2).unwrap();

    let mut broker = Broker::new(Fake::new(3 * FAKE_KV_BYTES as u64));
    let t = open(&mut broker, 1, Rights::INFER, BIG);
    let refused = |b: &mut Broker<Fake>, domain, bytes: &[u8], f| {
        assert_eq!(b.handle(PEER, at(domain), import(t, bytes)), failed(t, f));
    };
    refused(&mut broker, 1, b"not a block", Failure::Refused);
    let mut other = block.clone();
    other.model[0] ^= 1;
    refused(&mut broker, 1, &encoded(&other), Failure::Refused);
    refused(&mut broker, 1, &encoded(&halves[1]), Failure::Refused);
    let mut damaged = halves[0].clone();
    damaged.data[3] ^= 1;
    refused(&mut broker, 1, &encoded(&damaged), Failure::Refused);
    refused(&mut broker, 2, &encoded(&halves[0]), Failure::NoSession);
    refused(&mut broker, 1, &encoded(&block), Failure::OutOfMemory);
    assert_eq!(
        broker
            .handle(PEER, at(1), import(t, &encoded(&halves[0])))
            .len(),
        1
    );
    refused(&mut broker, 1, &encoded(&halves[0]), Failure::Refused);
    let tight = Budget {
        mem: 3 * FAKE_KV_BYTES as u64,
        ..BIG
    };
    let u = open(&mut broker, 1, Rights::INFER, tight);
    assert_eq!(
        broker.handle(PEER, at(1), import(u, &encoded(&block))),
        failed(u, Failure::OverBudget)
    );
    let stats = open(&mut broker, 1, Rights::STATS, BIG);
    assert_eq!(
        broker.handle(PEER, at(1), import(stats, &encoded(&halves[0]))),
        failed(stats, Failure::Refused)
    );
    assert_eq!(
        broker.handle(PEER, at(1), Request::Export { session: stats }),
        failed(stats, Failure::Refused)
    );
    assert_eq!(
        broker.handle(PEER, at(2), Request::Export { session: t }),
        failed(t, Failure::NoSession)
    );
    assert_eq!(broker.engines[0].0.prefilled(), 0);
    // The session holds the first half alone, and goes on from it.
    assert_eq!(
        KvBlock::decode(&export(&mut broker, 1, t)[0]).unwrap(),
        halves[0]
    );
}

/// Against the pinned `llama-server`, which it downloads, and the tiny model
/// in `cli/testdata`, with `RHIZO_LLAMA` set (CI's quick checks set it;
/// design D4).
#[test]
fn accel_llama_server_reuses_its_prompt_cache() {
    if std::env::var_os("RHIZO_LLAMA").is_none() {
        eprintln!("RHIZO_LLAMA is not set: llama-server not run");
        return;
    }
    let file = xtask::tools::tiny_model();
    let model = gguf::read(&file).unwrap();
    assert_eq!(
        (
            model.layout.layers,
            model.layout.kv_heads,
            model.layout.head_dim
        ),
        (5, 4, 8),
        "stories260K's layout"
    );
    // Fixed: a change to what is hashed changes every broker's models.
    assert_eq!(
        hex(&model.fingerprint),
        "1f56043a653f49752d8107ff20b5b74b909a367e5adab3e72d45affc1ad1da38"
    );
    let server = xtask::tools::LlamaServer::start(&file, 1, &["--cache-ram", "0"]).unwrap();
    let mut broker = Broker::new(Llama::new(&server.url, model).unwrap());

    // "<s> Once upon a time" in its tokenizer.
    let prompt = [1, 403, 407, 261, 378];
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(s, &prompt));
    let first = match &broker.handle(PEER, at(1), generate(s, 8))[..] {
        [
            Reply::Tokens {
                tokens, done: true, ..
            },
            Reply::Charge { mem, .. },
        ] => {
            assert_eq!(*mem, 13 * model.kv_bytes());
            tokens.clone()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(first.len(), 8);
    assert_eq!(broker.engines[0].prefilled(), prompt.len() as u64);

    // The next turn prefills only what the server's cache lacks.
    broker.handle(PEER, at(1), append(s, &[300, 301]));
    assert_eq!(broker.handle(PEER, at(1), generate(s, 4)).len(), 2);
    let turn = broker.engines[0].prefilled() - prompt.len() as u64;
    assert!(turn <= 3, "{turn} tokens prefilled for a 2-token turn");

    // A fork of `s` prefills only its own turn: the server's cache holds
    // the shared context; and it answers as its source would.
    let (copy, prefilled) = fork(&mut broker, 1, s);
    assert_eq!(prefilled, 0);
    let before = broker.engines[0].prefilled();
    broker.handle(PEER, at(1), append(copy, &[302]));
    let forked = tokens(&broker.handle(PEER, at(1), generate(copy, 4)));
    let turn = broker.engines[0].prefilled() - before;
    assert!(
        turn <= 2,
        "{turn} tokens prefilled for a 1-token turn of a fork"
    );
    broker.handle(PEER, at(1), append(s, &[302]));
    assert_eq!(tokens(&broker.handle(PEER, at(1), generate(s, 4))), forked);

    // Greedy decoding is the same in another session.
    let t = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(PEER, at(1), append(t, &prompt));
    match &broker.handle(PEER, at(1), generate(t, 8))[..] {
        [Reply::Tokens { tokens, .. }, _] => assert_eq!(tokens, &first),
        other => panic!("{other:?}"),
    }
    assert_eq!(broker.handle(PEER, at(1), append(t, &[100_000])).len(), 1);
    assert_eq!(
        broker.handle(PEER, at(1), generate(t, 1)),
        failed(t, Failure::Refused)
    );

    // Spec `accelerators`, "A slot changes hands": another domain computes
    // the whole of a prompt this one sent.
    for (domain, computed) in [(1, 5), (1, 1), (2, 5), (2, 1), (1, 5)] {
        let before = broker.engines[0].prefilled();
        let s = open(&mut broker, domain, Rights::INFER, BIG);
        broker.handle(PEER, at(domain), append(s, &prompt));
        broker.handle(PEER, at(domain), generate(s, 1));
        let prefilled = broker.engines[0].prefilled() - before;
        assert_eq!(prefilled, computed, "domain {domain}");
    }

    drop(server);
    assert_eq!(
        broker.handle(PEER, at(1), generate(s, 1)),
        failed(s, Failure::Unavailable)
    );
}

/// Spec `accelerators`, "A server that shares prompts": the pinned server
/// is refused as it starts by default, with one slot or two.
#[test]
fn accel_llama_server_that_shares_prompts_is_refused() {
    if std::env::var_os("RHIZO_LLAMA").is_none() {
        eprintln!("RHIZO_LLAMA is not set: llama-server not run");
        return;
    }
    let file = xtask::tools::tiny_model();
    let ngram: &[&str] = &["--cache-ram", "0", "--spec-type", "ngram-mod"];
    for (slots, more, why) in [
        (1, &[][..], "--cache-ram 0"),
        (2, &[], "--cache-ram 0"),
        (1, ngram, "--spec-type none"),
    ] {
        let server = xtask::tools::LlamaServer::start(&file, slots, more).unwrap();
        let refused = Llama::new(&server.url, gguf::read(&file).unwrap());
        let refused = refused.expect_err("refused");
        assert!(refused.contains(why), "{refused}");
    }
    let server = xtask::tools::LlamaServer::start(&file, 2, &["--cache-ram", "0"]).unwrap();
    assert!(Llama::new(&server.url, gguf::read(&file).unwrap()).is_ok());
}

/// Design D5 of `broker-provider-calls`: a turn past the session's budget
/// or the device's memory leaves nothing, its tokens among it, and the
/// next turn goes on from the context before it.
#[test]
fn accel_a_failed_turn_leaves_nothing() {
    let kv = FAKE_KV_BYTES as u64;
    let mut expected = FakeAccelerator::new(vec![fake_model()], 1 << 20);
    let e = expected.open(fake_model()).unwrap();
    expected.append(e, &[1, 2]).unwrap();
    let want = expected.turn(e, &[3], 4).unwrap();
    // 16 tokens of budget on a large device, then of device memory.
    let budget = Budget {
        mem: 16 * kv,
        ..BIG
    };
    for (device, budget, failure) in [
        (1 << 20, budget, Failure::OverBudget),
        (16 * kv, BIG, Failure::OutOfMemory),
    ] {
        let mut broker = Broker::new(Fake::new(device));
        let s = open(&mut broker, 1, Rights::INFER, budget);
        broker.handle(PEER, at(1), append(s, &[1, 2]));
        assert_eq!(
            broker.handle(PEER, at(1), turn(s, &[3], 14)),
            failed(s, failure)
        );
        assert_eq!(broker.engines[0].0.prefilled(), 2, "nothing computed");
        assert_eq!(tokens(&broker.handle(PEER, at(1), turn(s, &[3], 4))), want);
    }
}

/// The kernel's accelerator tests register the fake engine's model by its
/// fingerprint (`kernel/src/tests/accel.rs`, `FAKE_MODEL`): it stays this.
#[test]
fn the_fake_model_keeps_its_fingerprint() {
    assert_eq!(
        hex(&fake_model()),
        "04a2e1c511cabe5d5cf5cb91725388ff3293c368894369fcf0d969b5256508c3"
    );
}
