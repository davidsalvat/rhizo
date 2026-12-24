//! Tests of the calls the broker makes while it answers others (change
//! `broker-provider-calls`): one connection, as the kernel's, to a broker
//! on a fake hosted model that answers when the test lets it.

use super::api::{Api, CALLS_MAX, Lifetime};
use super::llama::{Llama, tests as server};
use super::tests::{KEY as VM_KEY, PEER, kernel};
use super::*;
use std::net::Shutdown;
use std::time::Duration;
use xtask::fake_api::{self, State};

const KEY: &str = "test-key-not-a-real-secret";
const MODEL: &str = "fake-hosted-model";
const SLOW: &str = "think long";

/// The kernel's side of a connection to a broker.
struct Client {
    stream: TcpStream,
    buf: Vec<u8>,
    model: Fingerprint,
    next: u32,
    /// Replies read while waiting for another request's.
    others: Vec<(u32, Reply)>,
    state: Arc<Mutex<State>>,
    broker: Arc<Mutex<Broker<Api>>>,
}

impl Client {
    fn new() -> Self {
        let (url, state) = fake_api::start("127.0.0.1", KEY, MODEL).unwrap();
        let api = Api::new(&url, MODEL, KEY.into(), [5; 32], Lifetime::Short).unwrap();
        let model = api.model();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let limit = Duration::from_secs(10);
        let broker = Arc::new(Mutex::new(Broker::new(api)));
        let served = Arc::clone(&broker);
        std::thread::spawn(move || run_listener(&listener, VM_KEY, limit, &served));
        let stream = kernel(address);
        stream.set_read_timeout(Some(limit)).unwrap();
        Self {
            stream,
            buf: Vec::new(),
            model,
            next: 0,
            others: Vec::new(),
            state,
            broker,
        }
    }

    /// Holds the provider's answers to turns that say [`SLOW`], or lets
    /// them go.
    fn hold(&self, on: bool) {
        self.state.lock().unwrap().hold = on.then(|| SLOW.into());
    }

    /// Sends a request; its identifier.
    fn send(&mut self, domain: u32, request: &Request) -> u32 {
        self.next += 1;
        let id = self.next;
        let mut out = Vec::new();
        request.encode(Header { id, domain }, &mut out);
        self.stream.write_all(&out).unwrap();
        id
    }

    /// The first reply to request `id`.
    fn reply(&mut self, id: u32) -> Reply {
        if let Some(i) = self.others.iter().position(|o| o.0 == id) {
            return self.others.remove(i).1;
        }
        loop {
            while let Ok((header, reply, used)) = Reply::decode(&self.buf) {
                self.buf.drain(..used);
                if header.id == id {
                    return reply;
                }
                self.others.push((header.id, reply));
            }
            let mut chunk = [0; 4096];
            let n = (self.stream.read(&mut chunk)).expect("a reply in ten seconds");
            assert!(n > 0, "the broker hung up");
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn open(&mut self, domain: u32) -> u32 {
        let open = Request::Open {
            model: self.model,
            rights: Rights::INFER,
            budget: Budget::ZERO,
        };
        let id = self.send(domain, &open);
        match self.reply(id) {
            Reply::Opened { session } => session,
            other => panic!("{other:?}"),
        }
    }

    fn turn(&mut self, domain: u32, session: u32, text: &str) -> u32 {
        self.send(domain, &turn(session, text))
    }

    /// The text that answers turn `id`.
    fn text(&mut self, id: u32) -> String {
        match self.reply(id) {
            Reply::Tokens { tokens, .. } => tokens.iter().map(|&t| t as u8 as char).collect(),
            other => panic!("{other:?}"),
        }
    }
}

fn bytes(text: &str) -> Vec<u32> {
    text.bytes().map(u32::from).collect()
}

fn turn(session: u32, text: &str) -> Request {
    Request::Generate {
        session,
        tokens: bytes(text),
        params: Params {
            max: 64,
            temperature: 0,
            seed: 1,
        },
    }
}

fn failed(session: u32, failure: Failure) -> Reply {
    Reply::Failed { session, failure }
}

/// Spec `accelerators`, "A provider that takes its time".
#[test]
fn api_gateway_a_slow_answer_holds_no_other_session() {
    let mut c = Client::new();
    let (slow, other) = (c.open(1), c.open(2));
    c.hold(true);
    let late = c.turn(1, slow, SLOW);
    let quick = c.turn(2, other, "quick");
    c.text(quick);
    assert!(c.others.iter().all(|o| o.0 != late), "still held");
    c.hold(false);
    c.text(late);
}

/// Spec `accelerators`, "Closed while its provider thinks".
#[test]
fn api_gateway_a_close_waits_for_no_answer() {
    let mut c = Client::new();
    let (closed, forked, sound) = (c.open(1), c.open(1), c.open(1));
    let said = c.turn(1, sound, SLOW);
    let said = c.text(said);
    c.hold(true);
    // No copy asked for: it all ends, and the kernel is owed nothing.
    let late = c.turn(1, closed, SLOW);
    let queued = c.send(1, &Request::Export { session: closed });
    let close = c.send(1, &Request::Close { session: closed });
    assert_eq!(c.reply(close), Reply::Closed { session: closed });
    for id in [late, queued] {
        assert_eq!(c.reply(id), failed(closed, Failure::NoSession));
    }
    // A copy asked for before the close: it is made after the turn, whose
    // answer its cell waits for too.
    let turn = c.turn(1, forked, SLOW);
    let fork = c.send(1, &Request::Fork { session: forked });
    let after = c.send(1, &Request::Export { session: forked });
    let close = c.send(1, &Request::Close { session: forked });
    assert_eq!(c.reply(close), Reply::Closed { session: forked });
    assert_eq!(c.reply(after), failed(forked, Failure::NoSession));
    let more = c.turn(1, forked, "more");
    assert_eq!(c.reply(more), failed(forked, Failure::NoSession));
    c.hold(false);
    assert_eq!(c.text(turn), said);
    let Reply::Forked { session: copy, .. } = c.reply(fork) else {
        panic!("the copy was not made");
    };
    let (copy, sound) = (c.turn(1, copy, "and?"), c.turn(1, sound, "and?"));
    assert_eq!(c.text(copy), c.text(sound));
    let gone = c.turn(1, forked, "more");
    assert_eq!(c.reply(gone), failed(forked, Failure::NoSession));
    let of_late = c.others.iter().filter(|o| o.0 == late).count();
    assert_eq!(of_late, 0, "the late answer reached nobody");
}

/// Spec `accelerators`, "Too much waiting".
#[test]
fn api_gateway_what_waits_is_bounded() {
    let mut c = Client::new();
    let sessions: Vec<u32> = (0..5).map(|_| c.open(1)).collect();
    let other = c.open(2);
    c.hold(true);
    let turns: Vec<u32> = sessions.iter().map(|&s| c.turn(1, s, SLOW)).collect();
    let others = c.turn(2, other, SLOW);
    // Frames of almost 1 MiB: four are all a session may have waiting, and
    // sixteen all a domain may.
    let big = |session| Request::Append {
        session,
        tokens: vec![b'x'.into(); (1 << 18) - 16],
    };
    for &s in &sessions[..4] {
        for _ in 0..4 {
            c.send(1, &big(s));
        }
        let past = c.send(1, &big(s));
        assert_eq!(c.reply(past), failed(s, Failure::Unavailable));
    }
    let fifth = c.send(1, &big(sessions[4]));
    assert_eq!(c.reply(fifth), failed(sessions[4], Failure::Unavailable));
    let waits = c.send(2, &big(other));
    // Small ones are counted one by one.
    for _ in 1..WAITING_MAX {
        c.send(2, &Request::Fork { session: other });
    }
    let past = c.send(2, &Request::Fork { session: other });
    assert_eq!(c.reply(past), failed(other, Failure::Unavailable));
    c.hold(false);
    for id in turns.into_iter().chain([others]) {
        c.text(id);
    }
    assert!(matches!(c.reply(waits), Reply::Charge { .. }));
    // What was refused may be sent again, and wait: the room is back.
    c.hold(true);
    let turn = c.turn(1, sessions[4], SLOW);
    let again = c.send(1, &big(sessions[4]));
    c.open(3); // answered in order: `again` was taken while the turn held
    c.hold(false);
    c.text(turn);
    assert!(matches!(c.reply(again), Reply::Charge { .. }));
}

/// Design D3: past so many calls in flight, a turn waits for one to end.
#[test]
fn api_gateway_calls_in_flight_are_bounded() {
    let url = "http://127.0.0.1:1";
    let api = Api::new(url, MODEL, KEY.into(), [5; 32], Lifetime::Short).unwrap();
    let mut broker = Broker::new(api);
    let mut calls: Vec<(u32, Vec<Job>)> = (0..=CALLS_MAX)
        .map(|_| {
            let open = Request::Open {
                model: broker.engines[0].model(),
                rights: Rights::INFER,
                budget: Budget::ZERO,
            };
            let [Reply::Opened { session: s }] = broker.handle(PEER, asked(1).header, open)[..]
            else {
                panic!("not opened");
            };
            let step = broker.request(asked(1), turn(s, "x"), 0);
            assert!(step.replies.is_empty());
            (s, step.jobs)
        })
        .collect();
    let (waits, none) = calls.pop().unwrap();
    assert!(none.is_empty(), "one too many");
    assert!(calls.iter().all(|c| c.1.len() == 1));
    let step = broker.finished(calls[0].1[0].number, None, 0);
    let started: Vec<u32> = step.jobs.iter().map(|j| j.session).collect();
    assert_eq!(started, [waits]);
}

/// Spec `accelerators`, "A warm-up that fails".
#[test]
fn api_gateway_a_failed_warm_up_refuses_no_fork() {
    let mut c = Client::new();
    let source = c.open(1);
    let tokens = bytes("A shared prompt. ");
    c.send(
        1,
        &Request::Append {
            session: source,
            tokens,
        },
    );
    c.state.lock().unwrap().failing.push(500);
    let fork = c.send(1, &Request::Fork { session: source });
    let Reply::Forked { session, prefilled } = c.reply(fork) else {
        panic!("the copy was not made");
    };
    assert_eq!(prefilled, 0);
    assert!(c.state.lock().unwrap().failing.is_empty(), "it was tried");
    let turns = [session, source].map(|s| c.turn(1, s, "Go on."));
    let answers = turns.map(|t| c.text(t));
    assert_eq!(answers[0], answers[1]);
}

fn asked(domain: u32) -> Asked {
    Asked {
        from: PEER,
        to: None,
        header: Header { id: 1, domain },
    }
}

/// A call that panics, or that no thread could make, fails its turn only.
#[test]
fn accel_a_call_that_panics_fails_its_turn_only() {
    let api = Api::new(
        "http://127.0.0.1:1",
        MODEL,
        KEY.into(),
        [5; 32],
        Lifetime::Short,
    );
    let mut broker = Broker::new(api.unwrap());
    let open = Request::Open {
        model: broker.engines[0].model(),
        rights: Rights::INFER,
        budget: Budget::ZERO,
    };
    let [Reply::Opened { session: s }] = broker.handle(PEER, asked(1).header, open)[..] else {
        panic!("not opened");
    };
    let step = broker.request(asked(1), turn(s, "Hello"), 0);
    let (answer, _) = run_call(Box::new(|| panic!("a test asked")));
    assert!(answer.is_none());
    let step = broker.finished(step.jobs[0].number, answer, 0);
    assert_eq!(step.replies[0].1, failed(s, Failure::Unavailable));
    let step = broker.request(asked(1), turn(s, "Hello"), 0);
    assert_eq!(step.jobs.len(), 1, "the session goes on");
}

/// Spec `accelerators`, "A local server that does not answer":
/// `llama-server` is one device and gets one call at a time, in order. A
/// turn it does not answer fails alone, and may be sent again.
#[test]
fn accel_llama_a_failed_call_fails_its_turn_only() {
    let server = server::Server::start(3);
    let mut broker = Broker::new(Llama::new(&server.url, server::model()).unwrap());
    let [a, b, c] = [1, 2, 3].map(|domain| {
        let open = Request::Open {
            model: broker.engines[0].model(),
            rights: Rights::INFER,
            budget: Budget {
                mem: 1 << 20,
                ..Budget::ZERO
            },
        };
        match broker.handle(PEER, asked(domain).header, open)[..] {
            [Reply::Opened { session }] => session,
            ref other => panic!("{other:?}"),
        }
    });
    let first = broker.request(asked(1), turn(a, "a"), 0);
    for (domain, session) in [(2, b), (3, c)] {
        let waits = broker.request(asked(domain), turn(session, "b"), 0);
        assert!(waits.jobs.is_empty() && waits.replies.is_empty());
    }
    let run = |broker: &mut Broker<Llama>, mut step: Step, status| {
        let job = step.jobs.pop().expect("a call");
        assert!(step.jobs.is_empty(), "one at a time");
        server.state.lock().unwrap().status = status;
        let (answer, _) = run_call(job.call);
        broker.finished(job.number, answer, 0)
    };
    let second = run(&mut broker, first, 200);
    assert!(matches!(second.replies[0].1, Reply::Tokens { session, .. } if session == a));
    let third = run(&mut broker, second, 503);
    let replies: Vec<&Reply> = third.replies.iter().map(|r| &r.1).collect();
    assert_eq!(replies, [&failed(b, Failure::Unavailable)]);
    let last = run(&mut broker, third, 200);
    assert!(matches!(last.replies[0].1, Reply::Tokens { session, .. } if session == c));
    assert!(last.jobs.is_empty() && broker.busy.is_empty() && broker.places.is_empty());
    for (domain, session) in [(1, a), (2, b)] {
        let replies = broker.handle(PEER, asked(domain).header, turn(session, "b"));
        assert!(matches!(replies[0], Reply::Tokens { .. }), "{replies:?}");
    }
}

/// A connection that ends takes its sessions with it, and the copy a call
/// was made for.
#[test]
fn api_gateway_a_lost_connection_leaves_no_session() {
    let mut c = Client::new();
    let (source, busy) = (c.open(1), c.open(1));
    let tokens = bytes(SLOW);
    c.send(
        1,
        &Request::Append {
            session: source,
            tokens,
        },
    );
    c.hold(true);
    c.send(1, &Request::Fork { session: source });
    c.turn(1, busy, SLOW);
    c.open(1); // answered in order: the calls are in flight
    assert_eq!(c.broker.lock().unwrap().engines[0].sessions(), 4);
    c.stream.shutdown(Shutdown::Both).unwrap();
    let start = Instant::now();
    while c.broker.lock().unwrap().engines[0].sessions() > 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "sessions left");
        std::thread::sleep(Duration::from_millis(1));
    }
    let broker = c.broker.lock().unwrap();
    assert!(broker.sessions.is_empty() && broker.busy.is_empty());
    drop(broker);
    c.hold(false);
}
