//! Tests of the calls the broker makes while it answers others (change
//! `broker-provider-calls`): one connection, as the kernel's, to a broker
//! on a fake hosted model that answers when the test lets it.

use super::api::{Api, Lifetime};
use super::llama::{Llama, tests as server};
use super::tests::{KEY as VM_KEY, PEER, kernel};
use super::*;
use std::net::Shutdown;
use std::time::Duration;
use xtask::fake_api::{self, State};

const KEY: &str = "test-key-not-a-real-secret";
const MODEL: &str = "fake-hosted-model";
const SLOW: &str = "think long";

/// Room for every transcript these tests make.
const ROOM: Budget = Budget {
    mem: 64 << 20,
    ..Budget::ZERO
};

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
            budget: ROOM,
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

/// Spec `accelerators`, "One domain asks for too much": it has so many
/// calls at its provider, and another domain's turn goes there at once.
#[test]
fn api_gateway_a_domain_has_so_many_calls() {
    let mut c = Client::new();
    c.hold(true);
    let mut turns = Vec::new();
    for _ in 0..DOMAIN_CALLS_MAX + 4 {
        let s = c.open(1);
        turns.push(c.turn(1, s, SLOW));
    }
    let other = c.open(2);
    let start = Instant::now();
    while c.state.lock().unwrap().held < DOMAIN_CALLS_MAX {
        assert!(start.elapsed() < Duration::from_secs(10), "too few calls");
        std::thread::sleep(Duration::from_millis(1));
    }
    let quick = c.turn(2, other, "quick");
    c.text(quick);
    assert_eq!(c.state.lock().unwrap().held, DOMAIN_CALLS_MAX);
    c.hold(false);
    for id in turns {
        c.text(id);
    }
}

/// Opens a session of `domain` with a turn: the session, and its call if
/// there was a place.
fn opened<E: Engine>(broker: &mut Broker<E>, domain: u32) -> (u32, Option<u64>) {
    let open = Request::Open {
        model: broker.engines[0].model(),
        rights: Rights::INFER,
        budget: ROOM,
    };
    let [Reply::Opened { session }] = broker.handle(PEER, asked(domain).header, open)[..] else {
        panic!("not opened");
    };
    let step = broker.request(asked(domain), turn(session, "x"), 0);
    assert!(step.replies.is_empty());
    (session, step.jobs.first().map(|j| j.number))
}

/// A broker on a hosted model whose provider is not there.
fn hosted() -> Broker<Api> {
    let url = "http://127.0.0.1:1";
    Broker::new(Api::new(url, MODEL, KEY.into(), [5; 32], Lifetime::Short).unwrap())
}

/// Opens a session of `domain` that may hold `mem` bytes.
fn open_with(broker: &mut Broker<Api>, domain: u32, mem: u64) -> u32 {
    let open = Request::Open {
        model: broker.engines[0].model(),
        rights: Rights::INFER,
        budget: Budget {
            mem,
            ..Budget::ZERO
        },
    };
    match broker.handle(PEER, asked(domain).header, open)[..] {
        [Reply::Opened { session }] => session,
        ref other => panic!("{other:?}"),
    }
}

/// The reply to `request` of `domain`, which needs no call.
fn ask(broker: &mut Broker<Api>, domain: u32, request: Request) -> Reply {
    let mut replies = broker.handle(PEER, asked(domain).header, request);
    assert_eq!(replies.len(), 1, "{replies:?}");
    replies.remove(0)
}

/// `n` bytes more for `session`'s transcript.
fn append(session: u32, n: usize) -> Request {
    let tokens = vec![b'x'.into(); n];
    Request::Append { session, tokens }
}

/// The memory a session holds after `n` bytes, with nothing charged.
fn holds(session: u32, mem: u64) -> Reply {
    Reply::Charge {
        session,
        mem,
        time_us: 0,
    }
}

/// Spec `accelerators`, "A transcript past its handle's memory": a byte
/// counts for a byte, the answer asked for with them, and what is refused
/// leaves the session as it was.
#[test]
fn api_gateway_a_transcript_counts_in_accel_mem() {
    let b = &mut hosted();
    let s = open_with(b, 1, 100);
    assert_eq!(ask(b, 1, append(s, 60)), holds(s, 60));
    let over = || failed(s, Failure::OverBudget);
    assert_eq!(ask(b, 1, append(s, 41)), over());
    let mut long = turn(s, "x");
    let Request::Generate { params, .. } = &mut long else {
        unreachable!()
    };
    params.max = 40;
    assert_eq!(ask(b, 1, long), over());
    assert_eq!(ask(b, 1, append(s, 40)), holds(s, 100));
}

/// Spec `accelerators`, "One domain's transcripts" and "All of them":
/// text, copies and the calls made with them count until they end.
#[test]
fn api_gateway_transcripts_are_bounded() {
    let b = &mut hosted();
    (b.kept.domain_max, b.kept.max) = (10_000, 15_000);
    let full = |s| failed(s, Failure::Unavailable);
    let [first, second] = [0; 2].map(|_| open_with(b, 1, 1 << 20));
    assert_eq!(ask(b, 1, append(first, 6_000)), holds(first, 6_000));
    assert_eq!(ask(b, 1, append(second, 6_000)), full(second));
    assert_eq!(ask(b, 1, Request::Fork { session: first }), full(first));
    assert_eq!(ask(b, 1, append(second, 1_000)), holds(second, 1_000));
    // The turn's call needs a copy of the transcript.
    assert_eq!(ask(b, 1, turn(first, "x")), full(first));

    let other = open_with(b, 2, 1 << 20);
    assert_eq!(ask(b, 2, append(other, 7_000)), holds(other, 7_000));
    let third = open_with(b, 3, 1 << 20);
    assert_eq!(ask(b, 3, append(third, 1_000)), full(third));

    // What ends gives its room back.
    ask(b, 1, Request::Close { session: first });
    assert_eq!(ask(b, 3, append(third, 1_000)), holds(third, 1_000));
    assert_eq!(ask(b, 1, append(second, 1_000)), holds(second, 2_000));
}

/// A call holds its copy of the transcript until it ends, even if its
/// session closed before.
#[test]
fn api_gateway_a_call_counts_until_it_ends() {
    let b = &mut hosted();
    b.kept.domain_max = 10_000;
    let [asks, other] = [0; 2].map(|_| open_with(b, 1, 1 << 20));
    ask(b, 1, append(asks, 4_000));
    let step = b.request(asked(1), turn(asks, "x"), 0);
    let [Job { number, .. }] = step.jobs[..] else {
        panic!("no call");
    };
    b.handle(PEER, asked(1).header, Request::Close { session: asks });
    let full = failed(other, Failure::Unavailable);
    assert_eq!(ask(b, 1, append(other, 6_000)), full);
    b.finished(number, None, 0);
    assert_eq!(ask(b, 1, append(other, 6_000)), holds(other, 6_000));
}

/// A fork with room for the copy, but not for the call that warms the
/// provider's cache, is made without it.
#[test]
fn api_gateway_a_fork_without_room_to_warm_up_is_made() {
    let b = &mut hosted();
    b.kept.domain_max = 10_000;
    let s = open_with(b, 1, 1 << 20);
    ask(b, 1, append(s, 4_000));
    let copy = Reply::Forked {
        session: s + 1,
        prefilled: 0,
    };
    let step = b.request(asked(1), Request::Fork { session: s }, 0);
    assert!(step.jobs.is_empty(), "it warms up");
    assert_eq!(step.replies[0].1, copy);
    // Both are there, and no more fits.
    let full = failed(s, Failure::Unavailable);
    assert_eq!(ask(b, 1, append(s, 4_000)), full);
}

/// The sessions and the numbers of the calls that start as `call` ends.
fn ends<E: Engine>(broker: &mut Broker<E>, call: u64) -> Vec<(u32, u64)> {
    let step = broker.finished(call, None, 0);
    step.jobs.iter().map(|j| (j.session, j.number)).collect()
}

/// Design D3: so many calls in all, and a free place goes to the waiting
/// domains in turn, each one's calls in order. A session's own next turn
/// does not go before them.
#[test]
fn api_gateway_places_go_to_domains_in_turn() {
    let url = "http://127.0.0.1:1";
    let api = Api::new(url, MODEL, KEY.into(), [5; 32], Lifetime::Short).unwrap();
    let mut broker = Broker::new(api);
    let mut calls: Vec<Vec<(u32, u64)>> = (1..=4)
        .map(|domain| {
            let place = |(session, call): (u32, Option<u64>)| (session, call.expect("a place"));
            let calls = (0..DOMAIN_CALLS_MAX).map(|_| place(opened(&mut broker, domain)));
            calls.collect()
        })
        .collect();
    assert_eq!(broker.calls.len(), CALLS_MAX);
    let [a, b, e, f, g] = [1, 1, 5, 5, 6].map(|domain| {
        let (session, call) = opened(&mut broker, domain);
        assert_eq!(call, None, "all places are taken");
        session
    });
    // The session of the first call to end has a turn more.
    let more = calls[1][0].0;
    broker.request(asked(2), turn(more, "x"), 0);
    // Domain 1 has all it may have until one of its own calls ends.
    for (domain, starts) in [(2, e), (1, a), (2, g), (2, more), (2, f), (1, b)] {
        let (_, call) = calls[domain - 1].remove(0);
        let started: Vec<u32> = ends(&mut broker, call).iter().map(|c| c.0).collect();
        assert_eq!(started, [starts], "after a call of domain {domain}");
    }
    assert!(broker.places.is_empty());
}

/// The one place of `llama-server` goes to the domains in turn too: one
/// with many sessions has no more of it than one with one.
#[test]
fn accel_llama_goes_to_domains_in_turn() {
    let server = server::Server::start(1);
    let mut broker = Broker::new(Llama::new(&server.url, server::model()).unwrap());
    let (first, call) = opened(&mut broker, 1);
    broker.request(asked(1), turn(first, "x"), 0);
    let [a, b, c, d] = [1, 1, 2, 3].map(|domain| opened(&mut broker, domain).0);
    let (mut call, mut order) = (call.expect("a place"), Vec::new());
    while let [(session, next)] = ends(&mut broker, call)[..] {
        order.push(session);
        call = next;
    }
    // The next turn of `first` came first, and waits behind its domain's.
    assert_eq!(order, [a, c, d, b, first]);
}

/// Two ends of a connection.
fn connected() -> (TcpStream, Arc<Mutex<TcpStream>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    near.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    (near, Arc::new(Mutex::new(listener.accept().unwrap().0)))
}

/// A connection that takes no replies holds up no other one's, before or
/// after its own.
#[test]
fn accel_replies_wait_for_their_connection_only() {
    let broker = Arc::new(Mutex::new(Broker::new(Fake::new(1 << 20))));
    let [mut one, stuck, mut two] = [(); 3].map(|()| connected());
    let reply = |to: &Arc<Mutex<TcpStream>>, tokens: usize| {
        let asked = Asked {
            to: Some(Arc::clone(to)),
            ..asked(1)
        };
        let reply = Reply::Tokens {
            session: 1,
            done: true,
            tokens: vec![0; tokens],
        };
        (asked, reply)
    };
    let mut replies = vec![reply(&one.1, 1)];
    // More than the socket's buffers hold.
    replies.extend((0..13).map(|_| reply(&stuck.1, 200_000)));
    replies.push(reply(&two.1, 1));
    let step = Step {
        replies,
        ..Step::default()
    };
    std::thread::spawn(move || carry_out(&broker, step));
    for near in [&mut one.0, &mut two.0] {
        near.read_exact(&mut [0]).expect("its reply in time");
    }
}

/// And it is ended, so that no more wait for it.
#[test]
fn accel_a_connection_that_takes_no_replies_ends() {
    let (mut stuck, to) = connected();
    write(&to, &vec![0; 64 << 20], Duration::from_millis(200));
    let mut got = Vec::new();
    stuck.read_to_end(&mut got).expect("ended");
    assert!(got.len() < 64 << 20, "it did not fit");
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
        budget: ROOM,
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
