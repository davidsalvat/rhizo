use super::llama::Llama;
use super::*;
use rhizo_accel::frame::Params;

const BIG: Budget = Budget {
    mem: 1 << 30,
    kv_host: 0,
    time: 0,
    sessions: 1,
};

fn at(domain: u32) -> Header {
    Header { id: 7, domain }
}

fn open<E: Engine>(broker: &mut Broker<E>, domain: u32, rights: Rights, budget: Budget) -> u32 {
    let model = broker.engine.model();
    match broker.handle(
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
    Request::Generate {
        session,
        params: greedy(max),
    }
}

fn failed(session: u32, failure: Failure) -> Vec<Reply> {
    vec![Reply::Failed { session, failure }]
}

#[test]
fn accel_fake_broker_answers_frames_over_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let broker = Arc::new(Mutex::new(Broker::new(Fake::new(1 << 20))));
    std::thread::spawn(move || run_listener(&listener, &broker));

    let mut stream = TcpStream::connect(address).unwrap();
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
    let mut other = TcpStream::connect(address).unwrap();
    let mut out = Vec::new();
    Request::Close { session: s }.encode(at(3), &mut out);
    other.write_all(&out).unwrap();
    let mut chunk = [0; 64];
    let n = other.read(&mut chunk).unwrap();
    let (_, reply, _) = Reply::decode(&chunk[..n]).unwrap();
    assert_eq!(reply, Reply::Closed { session: s });
}

#[test]
fn accel_sessions_stay_in_their_domain() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(at(1), append(s, &[1, 2]));
    for request in [
        append(s, &[3]),
        generate(s, 2),
        Request::Close { session: s },
    ] {
        assert_eq!(broker.handle(at(2), request), failed(s, Failure::NoSession));
    }
    assert_eq!(broker.engine.0.prefilled(), 2, "nothing ran for domain 2");
    assert_eq!(
        broker.handle(at(1), Request::Close { session: s }),
        vec![Reply::Closed { session: s }]
    );
    assert_eq!(
        broker.handle(at(1), generate(s, 1)),
        failed(s, Failure::NoSession)
    );
}

#[test]
fn accel_generating_needs_infer() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let s = open(&mut broker, 1, Rights::STATS, BIG);
    assert_eq!(
        broker.handle(at(1), append(s, &[1])),
        failed(s, Failure::Refused)
    );
    assert_eq!(
        broker.handle(at(1), generate(s, 1)),
        failed(s, Failure::Refused)
    );
    assert_eq!(broker.engine.0.prefilled(), 0);
    assert_eq!(
        broker.handle(at(1), Request::Close { session: s }),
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
    broker.handle(at(1), append(s, &[1, 2, 3]));
    assert_eq!(
        broker.handle(at(1), append(s, &[4, 5])),
        failed(s, Failure::OverBudget)
    );
    assert_eq!(
        broker.handle(at(1), generate(s, 2)),
        failed(s, Failure::OverBudget)
    );
    assert_eq!(broker.engine.0.prefilled(), 3, "refused work is not done");
    match &broker.handle(at(1), generate(s, 1))[..] {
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
        broker.handle(at(1), open_other),
        failed(0, Failure::NoModel)
    );
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    assert_eq!(
        broker.handle(at(1), append(s, &[1, 2, 3])),
        failed(s, Failure::OutOfMemory)
    );
    assert_eq!(broker.handle(at(1), Request::Close { session: s }).len(), 1);
}

#[test]
fn accel_a_lost_device_ends_every_session() {
    let mut broker = Broker::new(Fake::new(1 << 20));
    let (a, b) = (
        open(&mut broker, 1, Rights::INFER, BIG),
        open(&mut broker, 2, Rights::INFER, BIG),
    );
    broker.handle(at(1), append(a, &[1, 2]));
    broker.engine.0.lose_device();
    assert_eq!(
        broker.handle(at(1), generate(a, 1)),
        failed(a, Failure::DeviceLost)
    );
    broker.engine.0.restart();
    assert_eq!(
        broker.handle(at(2), generate(b, 1)),
        failed(b, Failure::NoSession)
    );
    // Reopened and prefilled again from its tokens, it goes on.
    let again = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(at(1), append(again, &[1, 2]));
    assert_eq!(broker.handle(at(1), generate(again, 1)).len(), 2);
    assert_eq!(broker.engine.0.prefilled(), 4);
}

/// Against the pinned `llama-server` and tiny model, with `RHIZO_LLAMA`
/// set (CI sets it on its x86_64 job): it downloads both (design D4).
#[test]
fn accel_llama_server_reuses_its_prompt_cache() {
    if std::env::var_os("RHIZO_LLAMA").is_none() {
        eprintln!("RHIZO_LLAMA is not set: llama-server not run");
        return;
    }
    let file = xtask::tools::tiny_model().unwrap();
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
    let server = xtask::tools::LlamaServer::start(&file).unwrap();
    let mut broker = Broker::new(Llama::new(&server.url, model).unwrap());

    // "<s> Once upon a time" in its tokenizer.
    let prompt = [1, 403, 407, 261, 378];
    let s = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(at(1), append(s, &prompt));
    let first = match &broker.handle(at(1), generate(s, 8))[..] {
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
    assert_eq!(broker.engine.prefilled(), prompt.len() as u64);

    // The next turn prefills only what the server's cache lacks.
    broker.handle(at(1), append(s, &[300, 301]));
    assert_eq!(broker.handle(at(1), generate(s, 4)).len(), 2);
    let turn = broker.engine.prefilled() - prompt.len() as u64;
    assert!(turn <= 3, "{turn} tokens prefilled for a 2-token turn");

    // Greedy decoding is the same in another session.
    let t = open(&mut broker, 1, Rights::INFER, BIG);
    broker.handle(at(1), append(t, &prompt));
    match &broker.handle(at(1), generate(t, 8))[..] {
        [Reply::Tokens { tokens, .. }, _] => assert_eq!(tokens, &first),
        other => panic!("{other:?}"),
    }
    assert_eq!(broker.handle(at(1), append(t, &[100_000])).len(), 1);
    assert_eq!(
        broker.handle(at(1), generate(t, 1)),
        failed(t, Failure::Refused)
    );
    drop(server);
    assert_eq!(
        broker.handle(at(1), generate(s, 1)),
        failed(s, Failure::DeviceLost)
    );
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
